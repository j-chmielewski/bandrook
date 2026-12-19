//! One output worker serializes WAV playback independently of the receiver and GPUI.
use anyhow::{Context, Result, ensure};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use crossbeam_queue::ArrayQueue;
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

// Keep an integer phase across blocks so neither short clips nor long carriers drift.
fn render(
    path: &Path,
    output_rate: u64,
    mut output: impl FnMut(&[i16], u64, u64) -> Result<bool>,
) -> Result<()> {
    let lead = output_rate * 3 / 10;
    let tail = output_rate / 2;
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
    let frames = (u64::from(wav.duration()) * output_rate).div_ceil(rate);
    ensure!(frames > 0, "Empty recording");
    let mut samples = wav.samples::<i16>();
    let mut a = samples.next().context("Missing first sample")??;
    let mut b = samples.next().transpose()?.unwrap_or(a);
    let mut phase = 0;
    let mut block = [0i16; 960];
    let end = lead + frames + tail;
    let mut pos = 0;
    while pos < end {
        let count = (end - pos).min(480) as usize;
        for pair in block[..count * 2].as_chunks_mut::<2>().0 {
            let sample = if (lead..lead + frames).contains(&pos) {
                let value = a as f32 + (b as f32 - a as f32) * phase as f32 / output_rate as f32;
                phase += rate;
                while phase >= output_rate {
                    phase -= output_rate;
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
        let device = cpal::default_host()
            .default_output_device()
            .context("No default audio device")?;
        let supported = device.default_output_config()?;
        let config = supported.config();
        match supported.sample_format() {
            SampleFormat::I16 => self.stream::<i16>(&device, &config),
            SampleFormat::U16 => self.stream::<u16>(&device, &config),
            SampleFormat::F32 => self.stream::<f32>(&device, &config),
            SampleFormat::I32 => self.stream::<i32>(&device, &config),
            SampleFormat::F64 => self.stream::<f64>(&device, &config),
            format => anyhow::bail!("Unsupported output format: {format}"),
        }
    }

    fn stream<T: SizedSample + FromSample<i16>>(
        &self,
        device: &cpal::Device,
        config: &cpal::StreamConfig,
    ) -> Result<()> {
        let rate = u64::from(config.sample_rate.0);
        let channels = usize::from(config.channels);
        ensure!(
            rate >= 8000 && channels > 0,
            "Invalid audio device configuration"
        );
        let queue = Arc::new(ArrayQueue::new((rate / 10) as usize));
        let input = queue.clone();
        let (errors, failed) = mpsc::channel();

        // The device callback never waits on the filesystem or the decoder.
        let stream = device.build_output_stream(
            config,
            move |output: &mut [T], _| {
                for frame in output.chunks_mut(channels) {
                    frame.fill(T::from_sample(input.pop().unwrap_or(0i16)));
                }
            },
            move |e| {
                let _ = errors.send(e);
            },
            None,
        )?;
        stream.play()?;
        let cancelled = || self.cancelled.load(Ordering::Relaxed);
        let wait = |until: std::time::Instant| -> Result<()> {
            if let Ok(e) = failed.try_recv() {
                return Err(e.into());
            }
            ensure!(std::time::Instant::now() < until, "Audio output stalled");
            thread::sleep(Duration::from_millis(2));
            Ok(())
        };
        let start = std::time::Instant::now();
        render(&self.path, rate, |block, pos, frames| {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let due = Duration::from_secs_f64(pos as f64 / rate as f64)
                .saturating_sub(Duration::from_millis(80));
            while queue.capacity() - queue.len() < block.len() / 2 || start.elapsed() < due {
                if cancelled() {
                    return Ok(false);
                }
                wait(deadline)?;
            }
            if cancelled() {
                return Ok(false);
            }
            for pair in block.as_chunks::<2>().0 {
                let _ = queue.push(pair[0]);
            }
            let played = pos
                .saturating_sub(rate * 3 / 10 + queue.len() as u64)
                .min(frames);
            self.millis.store(played * 1000 / rate, Ordering::Relaxed);
            Ok(true)
        })?;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !cancelled() && !queue.is_empty() {
            wait(deadline)?;
        }
        if let Ok(e) = failed.try_recv() {
            return Err(e.into());
        }
        log::info!(
            "{} playback: {}",
            if cancelled() { "Stopped" } else { "Finished" },
            self.path.display()
        );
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
            .context("Audio worker unavailable")?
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
