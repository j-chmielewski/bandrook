//! A replay owns its worker until the archive and final selection are complete.
use super::{Mode, Prototype, Request, Settings, Snapshot, simulation};
use crate::{Output, session, sigmf::Replay};
use anyhow::{Result, ensure};
use gpui::Context;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    thread::{self, JoinHandle},
};

pub(super) struct Source {
    path: PathBuf,
    pub gains: [Option<u16>; 2],
    center: u64,
    samples: u64,
    pub message: String,
    job: Option<Job>,
}
struct Job {
    events: std::sync::mpsc::Receiver<session::Event>,
    running: Arc<AtomicBool>,
    frames: Arc<Mutex<Option<Snapshot>>>,
    task: JoinHandle<Result<u64>>,
}
impl Source {
    pub fn open(path: PathBuf) -> Result<Self> {
        let input = Replay::open(&path)?;
        ensure!(input.rate == 10_000_000, "GUI replay requires 10 MS/s");
        Ok(Self {
            path,
            gains: input.gains,
            center: input.center,
            samples: input.bytes / 2,
            message: "Press Scan to replay from the beginning.".into(),
            job: None,
        })
    }
    pub fn settings(&self) -> Settings {
        Settings {
            center: self.center as f64 / 1e6,
            lna: self.gains[0].unwrap_or_default(),
            vga: self.gains[1].unwrap_or_default(),
            ..Settings::default()
        }
    }
    pub fn duration(&self) -> u64 {
        self.samples / 10_000_000
    }
    fn start(&mut self, request: Request) -> Result<()> {
        log::debug!(
            "Starting GUI replay: path={} session={} threshold_db={} max_channels={}",
            self.path.display(),
            request.session,
            request.config.threshold,
            request.config.channels
        );
        let path = self.path.clone();
        let settings = request.config;
        let frames = Arc::new(Mutex::new(None));
        let send = frames.clone();
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        let samples = self.samples;
        let gains = self.gains;
        let dir = PathBuf::from(format!(
            "recordings/replay/gui-{}",
            jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M%S-%f")
        ));
        let (tx, events) = std::sync::mpsc::channel();
        let output = Output {
            events: Some(tx),
            completed: None,
            speech: true,
            output_dir: Some(dir.clone()),
            threshold_db: settings.threshold as f32,
            max_channels: settings.channels as u32,
        };
        let task = thread::Builder::new()
            .name("sigmf-replay".into())
            .spawn(move || {
                let input = Replay::open(&path)?;
                ensure!(
                    input.rate == 10_000_000
                        && input.bytes / 2 == samples
                        && input.gains == gains
                        && input.center == (settings.center * 1e6).round() as u64,
                    "Capture changed. Reopen the replay."
                );
                let mut processed = 0;
                session::archive(output, None, |out| {
                    let (tx, rx) = sync_channel(1);
                    let display = thread::Builder::new()
                        .name("replay-spectrum".into())
                        .spawn(move || simulation::display(rx, send, request))?;
                    let result = input.play(out, &flag, Some(tx));
                    // The scanner drops the only sender before we join the display worker.
                    display
                        .join()
                        .map_err(|_| anyhow::anyhow!("Display worker panicked"))?;
                    processed = result?;
                    Ok(())
                })?;
                Ok(processed)
            })?;
        self.message = dir.display().to_string();
        self.job = Some(Job {
            events,
            running,
            frames,
            task,
        });
        Ok(())
    }
    fn stop(&self) {
        if let Some(job) = &self.job {
            log::debug!("Requesting replay stop: path={}", self.path.display());
            job.running.store(false, Ordering::Relaxed);
        }
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        self.stop();
        if let Some(job) = self.job.take() {
            let _ = job.task.join();
        }
    }
}
impl Prototype {
    pub(super) fn toggle_replay(&mut self, cx: &mut Context<Self>) {
        match self.mode {
            Mode::Idle => {
                if !self.commit_input() {
                    cx.notify();
                    return;
                }
                self.session += 1;
                self.elapsed = 0;
                self.activity = Default::default();
                self.player.stop();
                self.clips.clear();
                self.selected = None;
                if let Some(old) = self.snapshot.take() {
                    cx.drop_image(old.waterfall, None);
                }
                let source = self.source.as_mut().unwrap();
                match source.start(Request {
                    session: self.session,
                    millis: 0,
                    config: self.settings,
                }) {
                    Ok(()) => self.mode = Mode::Starting,
                    Err(e) => {
                        log::error!("Starting replay worker: {e:#}");
                        source.message = format!("Replay failed: {e:#}");
                    }
                }
            }
            Mode::Scanning | Mode::Starting => {
                self.source.as_ref().unwrap().stop();
                self.mode = Mode::Stopping;
            }
            _ => {}
        }
        cx.notify();
    }
    pub(super) fn tick_replay(&mut self, cx: &mut Context<Self>) {
        let source = self.source.as_mut().unwrap();
        let Some(job) = source.job.as_ref() else {
            return;
        };
        let newest = job.frames.try_lock().ok().and_then(|mut slot| slot.take());
        if let Some(frame) = newest {
            if self.mode == Mode::Starting {
                self.mode = Mode::Scanning;
            }
            self.elapsed = frame.request.millis;
            if let Some(old) = self.snapshot.replace(frame)
                && old.waterfall.id != self.snapshot.as_ref().unwrap().waterfall.id
            {
                cx.drop_image(old.waterfall, None);
            }
            cx.notify();
        }
        // Observe completion first. Once true both event producers have stopped,
        // so the drain includes the last WAVs and any shutdown recovery results.
        let finished = job.task.is_finished();
        for event in job.events.try_iter() {
            self.activity.apply(&mut self.clips, event);
            cx.notify();
        }
        if finished {
            self.activity.recording = 0;
            self.activity.classifying = false;
            for clip in &self.clips {
                log::debug!(
                    "Replay row: path={} class={:?}",
                    clip.path.as_ref().unwrap().display(),
                    clip.class
                );
            }
            let result = source
                .job
                .take()
                .unwrap()
                .task
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Replay worker panicked")));
            match result {
                Ok(samples) => {
                    self.elapsed = samples / 10_000;
                    let outcome = if samples == source.samples {
                        "Replay complete"
                    } else {
                        "Stopped"
                    };
                    source.message = format!("{outcome}  ·  {}", source.message);
                }
                Err(e) => {
                    log::error!("Replay failed: {e:#}");
                    source.message = format!("Replay failed: {e:#}");
                }
            }
            self.mode = Mode::Idle;
            cx.notify();
            if self.closing {
                cx.quit();
            }
        }
    }
}
