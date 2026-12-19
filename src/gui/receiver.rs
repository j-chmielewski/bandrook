//! A receiver session owns its worker until the archive and final selection are complete.
use super::{MainWindow, Mode, Request, Settings, Snapshot, simulation};
use crate::{Output, Radio, live, session, sigmf::Replay};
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

#[derive(Clone)]
pub(super) struct Capture {
    path: PathBuf,
    pub gains: [Option<u16>; 2],
    center: u64,
    rate: u32,
    format: crate::iq::Iq,
    samples: u64,
}

pub(super) struct Source {
    pub receiver: crate::Receiver,
    pub capture: Option<Capture>,
    pub failed: bool,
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
    pub fn new(path: Option<PathBuf>, receiver: crate::Receiver) -> Result<Self> {
        let capture = if let Some(path) = path {
            let input = Replay::open(&path)?;

            Some(Capture {
                path,
                gains: input.gains,
                rate: input.rate,
                center: input.center,
                format: input.format,
                samples: input.samples(),
            })
        } else {
            None
        };
        let message = if capture.is_some() {
            "Press Scan to replay from the beginning."
        } else {
            "Press Inspect to read receiver capabilities without streaming."
        };
        let message = message.to_owned();
        let message = if capture.is_none() {
            format!("{} · {message}", receiver.key())
        } else {
            message
        };
        Ok(Self {
            receiver,
            capture,
            failed: false,
            message,
            job: None,
        })
    }

    pub fn settings(&self) -> Settings {
        let Some(input) = &self.capture else {
            return Settings::default();
        };
        Settings {
            rate: input.rate,
            center: input.center as f64 / 1e6,
            lna: input.gains[0].unwrap_or_default(),
            vga: input.gains[1].unwrap_or_default(),
            ..Settings::default()
        }
    }

    pub fn duration(&self) -> Option<u64> {
        self.capture.as_ref().map(|c| c.samples / u64::from(c.rate))
    }

    fn start(&mut self, request: Request, manual_gain: bool, root: &std::path::Path) -> Result<()> {
        let receiver = self.receiver.clone();
        let capture = self.capture.clone();
        let kind = if capture.is_some() { "replay" } else { "live" };
        self.failed = false;
        log::debug!(
            "Starting GUI session: kind={kind} session={} threshold_db={} max_channels={}",
            request.session,
            request.config.threshold,
            request.config.channels
        );
        let settings = request.config;
        let frames = Arc::new(Mutex::new(None));
        let send = frames.clone();
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();

        let dir = root.join(format!(
            "{kind}/gui-{}",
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
            .name("receiver".into())
            .spawn(move || {
                let input = if let Some(c) = capture {
                    let input = Replay::open(&c.path)?;
                    ensure!(
                        input.rate == c.rate
                            && input.format == c.format
                            && input.samples() == c.samples
                            && input.gains == c.gains
                            && input.center == c.center,
                        "Capture changed. Reopen the replay."
                    );
                    Some(input)
                } else {
                    None
                };
                let mut processed = 0;
                session::archive(output, None, |out| {
                    let (tx, rx) = sync_channel(1);
                    let display = thread::Builder::new()
                        .name("spectrum".into())
                        .spawn(move || simulation::display(rx, send, request))?;
                    let result = if let Some(input) = input {
                        input.play(out, &flag, Some(tx))
                    } else {
                        let radio = Radio {
                            gain: if receiver.generic() {
                                crate::soapy::Gain {
                                    gain: (manual_gain && !settings.agc).then_some(settings.gain),
                                    agc: settings.agc,
                                }
                            } else {
                                Default::default()
                            },
                            amp: settings.amp,
                            receiver,
                            center_hz: (settings.center * 1e6).round() as u64,
                            sample_rate: settings.rate,
                            lna_gain: settings.lna,
                            vga_gain: settings.vga,
                        };
                        live::scan(radio, out, &flag, Some(tx))
                    };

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
            log::debug!("Requesting receiver stop");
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

impl MainWindow {
    pub(super) fn toggle_receiver(&mut self, cx: &mut Context<Self>) {
        match self.mode {
            Mode::Idle => {
                if self.needs_inspection() {
                    self.inspect(cx);
                    return;
                }
                if self.devices.busy() || !self.commit_input() {
                    cx.notify();
                    return;
                }
                self.save_preferences();
                self.devices.expanded = false;
                self.session += 1;
                self.elapsed = 0;
                self.activity = Default::default();
                self.player.stop();
                self.clips.clear();
                self.selected = None;
                if let Some(old) = self.snapshot.take() {
                    cx.drop_image(old.waterfall, None);
                }
                let Some(source) = &mut self.source else {
                    return;
                };
                match source.start(
                    Request {
                        session: self.session,
                        millis: 0,
                        config: self.settings,
                    },
                    self.devices
                        .limits
                        .as_ref()
                        .is_some_and(|l| l.manual_gain()),
                    &self.preferences.recordings_dir,
                ) {
                    Ok(()) => self.mode = Mode::Starting,
                    Err(e) => {
                        log::error!("Starting receiver worker: {e:#}");
                        source.failed = true;
                        source.message = format!("Session failed: {e:#}");
                    }
                }
            }
            Mode::Scanning | Mode::Starting => {
                let Some(source) = &self.source else {
                    return;
                };
                source.stop();
                self.mode = Mode::Stopping;
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn tick_receiver(&mut self, cx: &mut Context<Self>) {
        let Some(source) = &mut self.source else {
            return;
        };
        let Some(job) = source.job.as_ref() else {
            return;
        };
        let newest = job.frames.try_lock().ok().and_then(|mut slot| slot.take());
        if let Some(frame) = newest {
            if self.mode == Mode::Starting {
                self.mode = Mode::Scanning;
            }
            self.elapsed = frame.request.millis;
            let id = frame.waterfall.id;
            if let Some(old) = self.snapshot.replace(frame)
                && old.waterfall.id != id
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
            if source.capture.is_some() {
                for clip in &self.clips {
                    let Some(path) = &clip.path else {
                        continue;
                    };
                    log::debug!("Replay row: path={} class={:?}", path.display(), clip.class);
                }
            }
            let Some(job) = source.job.take() else {
                return;
            };
            let result = job
                .task
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Receiver worker panicked")));
            match result {
                Ok(samples) => {
                    self.elapsed = samples * 1000 / u64::from(self.settings.rate);
                    let outcome = if source
                        .capture
                        .as_ref()
                        .is_some_and(|c| samples == c.samples)
                    {
                        "Replay complete"
                    } else {
                        "Stopped"
                    };
                    log::info!(
                        "Finished GUI session: session={} samples={samples} outcome={outcome}",
                        self.session
                    );
                    source.message = format!("{outcome}  ·  {}", source.message);
                }
                Err(e) => {
                    log::error!("Session failed: {e:#}");
                    self.devices.limits = None;
                    source.failed = true;
                    source.message = format!("Session failed: {e:#}");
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
