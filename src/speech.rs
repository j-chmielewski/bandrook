//! Offline v2 speech candidates for completed Omniband 10 MS/s sessions.
use anyhow::{Context, Result, ensure};
use rustfft::{Fft, FftPlanner, num_complex::Complex64};
use std::{f64::consts::TAU, fs, io::Write, os::unix::fs::symlink, path::Path};

const RATE: u32 = 19_531;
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

fn repeated(c: &Candidate, candidates: &[Candidate]) -> bool {
    // Count three other matches without allocating a quadratic similarity matrix.
    candidates
        .iter()
        .filter(|other| {
            !std::ptr::eq(c, *other)
                && c.active.min(other.active) * 10 >= c.active.max(other.active) * 9
                && c.spectrum
                    .iter()
                    .zip(&other.spectrum)
                    .map(|(x, y)| x * y)
                    .sum::<f64>()
                    >= 0.98
        })
        .nth(2)
        .is_some()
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
    let fft = FftPlanner::new().plan_fft_forward(FRAME);
    let window = std::array::from_fn(|i| 0.5 - 0.5 * (TAU * i as f64 / (FRAME - 1) as f64).cos());
    let mut total = 0;
    let mut candidates = Vec::new();
    for entry in fs::read_dir(dir.join(archive))? {
        let path = entry?.path();
        if path.extension().is_none_or(|s| s != "wav")
            || !path.file_name().unwrap().to_string_lossy().contains("Hz-")
        {
            continue;
        }
        total += 1;
        if let Some(c) = analyze(&path, &*fft, &window)
            .with_context(|| format!("analyzing {}", path.display()))?
        {
            candidates.push(c);
        }
    }
    candidates.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    // Stage both outputs before publishing. Relative links survive moving the session.
    let links = tempfile::tempdir_in(dir)?;
    let mut list = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(list, "#EXTM3U")?;
    let mut selected = Vec::new();
    for c in &candidates {
        if repeated(c, &candidates) {
            continue;
        }
        symlink(
            Path::new("..").join(archive).join(&c.name),
            links.path().join(&c.name),
        )?;
        writeln!(list, "speech/{}", c.name)?;
        selected.push(&c.name);
    }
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
            if link.is_symlink() {
                fs::remove_file(link)?;
            }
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
