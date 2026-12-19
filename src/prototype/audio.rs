//! One output worker serializes WAV playback independently of the receiver and GPUI.
use alsa::{
    Direction, ValueOr,
    pcm::{Access, Format, HwParams, PCM},
};
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};

const RATE: u64 = 48_000;
const LEAD: u64 = RATE * 3 / 10;
const TAIL: u64 = RATE / 2;

// Keep an integer phase across blocks so neither short clips nor long carriers drift.
fn render(path: &Path, mut output: impl FnMut(&[i16], u64, u64) -> Result<bool>) -> Result<()> {
    let mut wav = hound::WavReader::open(path)?;
    let spec = wav.spec();
    ensure!(
        spec.channels == 1
            && spec.sample_rate == 19_531
            && spec.bits_per_sample == 16
            && spec.sample_format == hound::SampleFormat::Int,
        "Expected 19531 Hz mono PCM16"
    );
    let rate = u64::from(spec.sample_rate);
    let frames = (u64::from(wav.duration()) * RATE).div_ceil(rate);
    ensure!(frames > 0, "Empty recording");
    let mut samples = wav.samples::<i16>();
    let mut a = samples.next().context("Missing first sample")??;
    let mut b = samples.next().transpose()?.unwrap_or(a);
    let mut phase = 0;
    let mut block = [0i16; 960];
    let end = LEAD + frames + TAIL;
    let mut pos = 0;
    while pos < end {
        let count = (end - pos).min(480) as usize;
        for pair in block[..count * 2].as_chunks_mut::<2>().0 {
            let sample = if (LEAD..LEAD + frames).contains(&pos) {
                let value = a as f32 + (b as f32 - a as f32) * phase as f32 / RATE as f32;
                phase += rate;
                if phase >= RATE {
                    phase -= RATE;
                    a = b;
                    b = samples.next().transpose()?.unwrap_or(a);
                }
                value.round() as i16
            } else {
                0
            };
            *pair = [sample; 2];
            pos += 1;
        }
        if !output(&block[..count * 2], pos, frames)? {
            break;
        }
    }
    Ok(())
}

struct Track {
    path: PathBuf,
    cancelled: AtomicBool,
    millis: AtomicU64,
}
impl Track {
    fn play(&self) -> Result<()> {
        log::debug!("Playing recording: {}", self.path.display());
        let pcm = PCM::new("default", Direction::Playback, true)
            .context("Cannot open default audio output")?;
        let hw = HwParams::any(&pcm)?;
        hw.set_access(Access::RWInterleaved)?;
        hw.set_format(Format::s16())?;
        hw.set_channels(2)?;
        hw.set_rate(RATE as u32, ValueOr::Nearest)?;
        hw.set_period_time_near(10_000, ValueOr::Nearest)?;
        hw.set_buffer_time_near(80_000, ValueOr::Nearest)?;
        pcm.hw_params(&hw)?;
        let io = pcm.io_i16()?;
        let cancelled = || self.cancelled.load(Ordering::Relaxed);
        let again = |e: &alsa::Error| e.errno() == rustix::io::Errno::AGAIN.raw_os_error();
        let start = std::time::Instant::now();
        render(&self.path, |mut block, pos, frames| {
            // Some software outputs accept unlimited writes. Bound queued audio to keep Stop responsive.
            let due = Duration::from_secs_f64(pos as f64 / RATE as f64)
                .saturating_sub(Duration::from_millis(60));
            if let Some(wait) = due.checked_sub(start.elapsed()) {
                thread::sleep(wait);
            }
            // ALSA may accept only part of a stereo block. Keep the remaining frames.
            while !block.is_empty() {
                if cancelled() {
                    return Ok(false);
                }
                match io.writei(block) {
                    Ok(0) => thread::sleep(Duration::from_millis(2)),
                    Ok(n) => block = &block[n * 2..],
                    Err(e) if again(&e) => {
                        pcm.wait(Some(10))?;
                    }
                    Err(e) => pcm.try_recover(e, true)?,
                }
            }
            let pending = pcm.delay().unwrap_or_default().max(0) as u64;
            let played = pos.saturating_sub(LEAD + pending).min(frames);
            self.millis.store(played * 1000 / RATE, Ordering::Relaxed);
            Ok(true)
        })?;
        // Stop discards queued samples. Natural completion drains even a subsecond clip.
        while !cancelled() {
            match pcm.drain() {
                Ok(()) => {
                    log::info!("Finished playback: {}", self.path.display());
                    return Ok(());
                }
                Err(e) if again(&e) => thread::sleep(Duration::from_millis(5)),
                Err(e) => return Err(e.into()),
            }
        }
        pcm.drop()?;
        log::debug!("Stopped playback: {}", self.path.display());
        Ok(())
    }
}

struct Request {
    track: Arc<Track>,
    done: Sender<Result<()>>,
}
struct Active {
    id: u64,
    track: Arc<Track>,
    done: Receiver<Result<()>>,
}
#[derive(Default)]
pub(super) struct Player {
    worker: Option<Sender<Request>>,
    active: Option<Active>,
    pub error: Option<String>,
}
impl Player {
    pub fn id(&self) -> Option<u64> {
        self.active.as_ref().map(|a| a.id)
    }
    pub fn seconds(&self) -> f32 {
        self.active.as_ref().map_or(0., |a| {
            a.track.millis.load(Ordering::Relaxed) as f32 / 1000.
        })
    }
    pub fn stop(&mut self) {
        if let Some(active) = self.active.take() {
            active.track.cancelled.store(true, Ordering::Relaxed);
        }
        self.error = None;
    }
    pub fn toggle(&mut self, id: u64, path: &Path) {
        let same = self.id() == Some(id);
        self.stop();
        if !same && let Err(e) = self.start(id, path) {
            self.fail(e);
        }
    }
    fn start(&mut self, id: u64, path: &Path) -> Result<()> {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel::<Request>();
            thread::Builder::new()
                .name("wav-player".into())
                .spawn(move || {
                    for request in rx {
                        if !request.track.cancelled.load(Ordering::Relaxed) {
                            let _ = request.done.send(request.track.play());
                        }
                    }
                })?;
            self.worker = Some(tx);
        }
        let track = Arc::new(Track {
            path: path.to_owned(),
            cancelled: AtomicBool::new(false),
            millis: AtomicU64::new(0),
        });
        // Each request has its own reply so a cancelled track cannot clear a newer one.
        let (tx, done) = mpsc::channel();
        self.worker
            .as_ref()
            .unwrap()
            .send(Request {
                track: track.clone(),
                done: tx,
            })
            .map_err(|_| anyhow::anyhow!("Audio worker unavailable"))?;
        self.active = Some(Active { id, track, done });
        Ok(())
    }
    fn fail(&mut self, e: anyhow::Error) {
        log::error!("Playback failed: {e:#}");
        self.error = Some(format!("Playback failed: {e}"));
        self.worker = None;
    }
    pub fn poll(&mut self) -> bool {
        let Some(active) = &self.active else {
            return false;
        };
        match active.done.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return true,
            Err(_) => self.fail(anyhow::anyhow!("Audio worker stopped")),
            Ok(Err(e)) => self.fail(e),
            Ok(Ok(())) => {}
        }
        self.active = None;
        true
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}
#[cfg(test)]
mod tests;
