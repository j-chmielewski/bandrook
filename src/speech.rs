//! Incremental v2 ranking for live and archived 19531 Hz sessions.
use crate::session::{Event, Events};
use anyhow::{Context, Result, ensure};
use rustfft::{Fft, FftPlanner, num_complex::Complex64};
use std::{
    collections::{BTreeSet, HashSet},
    f64::consts::TAU,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, mpsc::Receiver},
    thread,
};

use crate::resample::RATE;
const FRAME: usize = 512;
const HOP: usize = 16;
const BINS: usize = FRAME / 2 + 1;

struct Candidate {
    name: String,
    active: usize,
    spectrum: [f64; BINS],
}

fn norm(v: &[f64]) -> f64 {
    v.iter().map(|x| x * x).sum::<f64>().sqrt()
}

fn analyze(path: &Path, fft: &dyn Fft<f64>, window: &[f64; FRAME]) -> Result<Option<Candidate>> {
    let mut wav = hound::WavReader::open(path)?;
    let spec = wav.spec();
    ensure!(
        spec.channels == 1
            && spec.sample_rate == RATE
            && spec.bits_per_sample == 16
            && spec.sample_format == hound::SampleFormat::Int,
        "expected mono PCM16 at {RATE} Hz"
    );
    let len = wav.len() as usize;
    ensure!(len.is_multiple_of(HOP), "incomplete audio hop");
    let mut samples = wav.samples::<i16>();
    let mut active = 0;
    let mut used = 0;
    let mut spectrum = [0.; BINS];
    let mut frame = [Complex64::default(); FRAME];
    let mut scratch = vec![Complex64::default(); fft.get_inplace_scratch_len()];

    // Count non-muted hops across the whole file, including the final partial FFT
    // frame. Only the first 1000 complete frames contribute to v2's spectrum.
    for start in (0..len).step_by(FRAME) {
        let count = FRAME.min(len - start);
        let mut nonzero = 0;
        for hop in frame[..count].as_chunks_mut::<HOP>().0 {
            let before = nonzero;
            for z in hop {
                let x = samples.next().context("truncated WAV")??;
                nonzero += usize::from(x != 0);
                *z = Complex64::from(f64::from(x));
            }
            active += usize::from(nonzero > before);
        }
        if count != FRAME || start >= 1000 * FRAME || nonzero * 100 <= 65 * FRAME {
            continue;
        }
        for (z, w) in frame.iter_mut().zip(window) {
            *z *= *w;
        }
        fft.process_with_scratch(&mut frame, &mut scratch);
        let scale = frame[..BINS]
            .iter()
            .map(|z| z.norm_sqr())
            .sum::<f64>()
            .sqrt();
        for (sum, z) in spectrum.iter_mut().zip(&frame) {
            *sum += z.norm() / scale;
        }
        used += 1;
    }
    if used == 0 || active * HOP * 10 < RATE as usize {
        return Ok(None);
    }

    // The norm of the mean unit spectrum rises toward one for stationary tones.
    let length = norm(&spectrum);
    let stability = (100. * length / f64::from(used)).round_ties_even();
    if !(1.0..=85.0).contains(&stability) {
        return Ok(None);
    }
    for x in &mut spectrum {
        *x /= length;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid recording name")?;
    ensure!(!name.contains(['\n', '\r']), "invalid playlist entry");
    Ok(Some(Candidate {
        name: name.into(),
        active,
        spectrum,
    }))
}

fn similar(a: &Candidate, b: &Candidate) -> bool {
    a.active.min(b.active) * 10 >= a.active.max(b.active) * 9
        && a.spectrum
            .iter()
            .zip(&b.spectrum)
            .map(|(x, y)| x * y)
            .sum::<f64>()
            >= 0.98
}

struct Ranking {
    fft: Arc<dyn Fft<f64>>,
    window: [f64; FRAME],
    seen: Vec<(Candidate, usize)>,
    selected: BTreeSet<String>,
}

impl Ranking {
    fn new() -> Self {
        Self {
            fft: FftPlanner::new().plan_fft_forward(FRAME),
            window: std::array::from_fn(|i| {
                0.5 - 0.5 * (TAU * i as f64 / (FRAME - 1) as f64).cos()
            }),
            seen: Vec::new(),
            selected: BTreeSet::new(),
        }
    }

    fn add(&mut self, path: &Path) -> Result<Vec<String>> {
        let mut removed = Vec::new();
        let Some(c) = analyze(path, &*self.fft, &self.window)
            .with_context(|| format!("analyzing {}", path.display()))?
        else {
            return Ok(removed);
        };
        let mut matches = 0;

        // Each pair contributes once to both counts. Even rejected candidates
        // remain evidence of repetition for later arrivals.
        for (old, count) in &mut self.seen {
            if similar(old, &c) {
                matches += 1;
                *count += 1;
                if *count == 3 {
                    self.selected.remove(&old.name);
                    removed.push(old.name.clone());
                }
            }
        }
        if matches < 3 {
            self.selected.insert(c.name.clone());
        }
        self.seen.push((c, matches));
        Ok(removed)
    }

    fn write_list(&self, out: &mut impl Write) -> Result<()> {
        writeln!(out, "#EXTM3U")?;
        for name in &self.selected {
            writeln!(out, "speech/{name}")?;
        }
        Ok(())
    }
}

fn publish(dir: &Path, rank: &Ranking) -> Result<()> {
    // Replace the playlist atomically so concurrent readers never see half a list.
    let mut list = tempfile::NamedTempFile::new_in(dir)?;
    rank.write_list(&mut list)?;
    list.persist(dir.join("speech.m3u"))?;
    Ok(())
}

// Windows hard links work without the privilege required for symbolic links.
fn link_recording(relative: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(relative, link)?;
    #[cfg(windows)]
    fs::hard_link(
        link.parent().context("missing link parent")?.join(relative),
        link,
    )?;
    Ok(())
}

fn unlink_recording(relative: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    let owned = link.is_symlink() && fs::read_link(link)? == relative;
    #[cfg(windows)]
    let owned = !link.is_symlink()
        && same_file::is_same_file(
            link,
            link.parent().context("missing link parent")?.join(relative),
        )?;
    if owned {
        fs::remove_file(link)?;
    }
    Ok(())
}

fn update(dir: &Path, rank: &mut Ranking, path: &Path) -> Result<(bool, Vec<String>)> {
    log::debug!("Ranking finalized WAV: {}", path.display());
    let removed = rank.add(path)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid recording name")?;
    let added = rank.selected.contains(name);
    if !added && removed.is_empty() {
        log::info!("Ranked WAV: file={name} selected=false");
        return Ok((added, removed));
    }
    let links = dir.join("speech");
    if added {
        link_recording(&Path::new("../all").join(name), &links.join(name))?;
    }

    // Add new links before publication, and retire only our old links afterwards.
    publish(dir, rank)?;
    for old in &removed {
        let link = links.join(old);
        unlink_recording(&Path::new("../all").join(old), &link)?;
    }
    log::info!(
        "Updated speech candidates: file={name} added={added} withdrawn={} selected={}",
        removed.len(),
        rank.selected.len()
    );
    Ok((added, removed))
}

fn classify(dir: &Path, rank: &mut Ranking, path: &Path, events: &Events) -> Result<()> {
    let Some(tx) = events else {
        return update(dir, rank, path).map(|_| ());
    };
    let _ = tx.send(Event::Classifying);

    // Publish the delta only after the playlist and its links have been updated.
    match update(dir, rank, path) {
        Ok((selected, withdrawn)) => {
            let _ = tx.send(Event::Ranked {
                path: path.to_owned(),
                selected,
                withdrawn,
            });
            Ok(())
        }
        Err(error) => {
            let _ = tx.send(Event::RankingFailed);
            Err(error)
        }
    }
}

pub fn start(
    dir: &Path,
    rx: Receiver<PathBuf>,
    events: Events,
) -> Result<thread::JoinHandle<Result<()>>> {
    let dir = dir.to_owned();
    let mut rank = Ranking::new();
    fs::create_dir(dir.join("speech"))?;
    publish(&dir, &rank)?;
    Ok(thread::Builder::new()
        .name("speech-v2".into())
        .spawn(move || {
            let mut done = HashSet::new();
            for path in rx {
                classify(&dir, &mut rank, &path, &events)?;
                done.insert(path);
            }

            // The archive is stable only after the sender closes. Recover notifications
            // skipped when the bounded queue filled, without re-reading processed audio.
            for entry in fs::read_dir(dir.join("all"))? {
                let path = entry?.path();
                if recording(&path) && !done.contains(&path) {
                    classify(&dir, &mut rank, &path, &events)?;
                    done.insert(path);
                }
            }
            log::info!(
                "Ranked speech candidates: selected={} total={} playlist={}",
                rank.selected.len(),
                done.len(),
                dir.join("speech.m3u").display()
            );
            Ok(())
        })?)
}

fn recording(path: &Path) -> bool {
    path.extension().is_some_and(|s| s == "wav")
        && path
            .file_name()
            .is_some_and(|s| s.to_string_lossy().contains("Hz-"))
}

pub fn review(dir: &Path) -> Result<()> {
    log::debug!("Ranking speech candidates: session={}", dir.display());
    let target = dir.join("speech");
    let playlist = dir.join("speech.m3u");
    ensure!(
        !target.try_exists()? && !playlist.try_exists()?,
        "listening view already exists"
    );
    let archive = if dir.join("all").is_dir() {
        Path::new("all")
    } else {
        Path::new("")
    };
    let mut rank = Ranking::new();
    let mut total = 0;
    for entry in fs::read_dir(dir.join(archive))? {
        let path = entry?.path();
        if recording(&path) {
            rank.add(&path)?;
            total += 1;
        }
    }

    // Stage both outputs before publishing. Relative links survive moving the session.
    let links = tempfile::tempdir_in(dir)?;
    let mut list = tempfile::NamedTempFile::new_in(dir)?;
    rank.write_list(&mut list)?;
    let selected = &rank.selected;
    for name in selected {
        link_recording(
            &Path::new("..").join(archive).join(name),
            &links.path().join(name),
        )?;
    }
    #[cfg(windows)]
    fs::rename(links.path(), &target)?;
    #[cfg(unix)]
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        links.path(),
        rustix::fs::CWD,
        &target,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    if let Err(e) = list.persist_noclobber(&playlist) {
        // Roll back only our links. Never recursively delete a published directory.
        for name in selected {
            let link = target.join(name);
            unlink_recording(&Path::new("..").join(archive).join(name), &link)?;
        }
        fs::remove_dir(&target)?;
        return Err(e.into());
    }
    log::info!(
        "Ranked speech candidates: selected={} total={total} playlist={}",
        selected.len(),
        playlist.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests;
