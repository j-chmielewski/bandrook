//! GPUI presentation for live reception, SigMF replay and synthetic previews.
mod audio;
mod controls;
mod devices;
mod limits;
mod preferences;
pub(crate) use devices::query;
use preferences::Preferences;
mod receiver;
mod simulation;
mod spectrum;
mod transmissions;

use controls::Field;
use gpui::{prelude::*, *};
use simulation::{Request, Settings, Snapshot};
use std::time::{Duration, Instant};
use transmissions::Clip;

const BG: u32 = 0x1e1f22;
const PANEL: u32 = 0x2b2d31;
const HOVER: u32 = 0x383a40;
const EDGE: u32 = 0x414349;
const TEXT: u32 = 0xf2f3f5;
const MUTED: u32 = 0xb5bac1;
const ACCENT: u32 = 0x5865f2;
const CYAN: u32 = 0x65d1ff;
const GREEN: u32 = 0x42d392;
const RED: u32 = 0xf23f43;
const AMBER: u32 = 0xf0b232;
const MONO: &str = "DejaVu Sans Mono";
const PAD: f32 = 18.;

static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn run(
    path: Option<std::path::PathBuf>,
    synthetic: bool,
    receiver: crate::Receiver,
    recordings_dir: Option<std::path::PathBuf>,
) -> std::process::ExitCode {
    log::debug!("Opening GPUI window: replay={}", path.is_some());
    if let Err(e) =
        ctrlc::set_handler(|| INTERRUPTED.store(true, std::sync::atomic::Ordering::Relaxed))
    {
        log::error!("Cannot install shutdown handler: {e}");
        return std::process::ExitCode::FAILURE;
    }
    let mut preferences = if synthetic {
        Preferences::default()
    } else {
        Preferences::load()
    };
    if let Some(dir) = recordings_dir {
        preferences.recordings_dir = dir;
    }
    let receiver = if path.is_none() {
        preferences.resolve(receiver)
    } else {
        receiver
    };
    let source = match (!synthetic)
        .then(|| receiver::Source::new(path, receiver))
        .transpose()
    {
        Ok(source) => source,
        Err(e) => {
            log::error!("Cannot open SigMF replay: {e:#}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let preview = match synthetic.then(simulation::worker).transpose() {
        Ok(worker) => worker,
        Err(e) => {
            log::error!("Starting synthetic spectrum worker: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let failed = std::rc::Rc::new(std::cell::Cell::new(false));
    let startup_error = failed.clone();
    gpui_platform::application().run(move |cx| {
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let [w, h] = preferences.window;
        let bounds = Bounds::centered(None, size(px(w as f32), px(h as f32)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(740.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(
                        if source.as_ref().is_some_and(|s| s.capture.is_none()) {
                            "Bandrook · Receiver"
                        } else if source.is_some() {
                            "Bandrook · SigMF replay"
                        } else {
                            "Bandrook · Synthetic preview"
                        }
                        .into(),
                    ),
                    ..Default::default()
                }),
                app_id: Some("bandrook".into()),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| MainWindow::new(window, cx, source, preferences, preview))
            },
        );
        cx.spawn(async move |cx| {
            if let Err(error) = window.await {
                startup_error.set(true);
                log::error!("Opening Bandrook: {error:#}");
                cx.update(|cx| cx.quit());
            } else {
                log::info!("Opened GPUI window, receiver idle");
            }
        })
        .detach();
        cx.activate(true);
    });
    if failed.get() {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn row() -> Div {
    div().flex().items_center()
}

fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(MUTED))
        .child(text.into())
}

fn dot(color: u32) -> Div {
    div().size(px(8.)).rounded_full().bg(rgb(color))
}

fn clock(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Idle,
    Starting,
    Scanning,
    Stopping,
}

struct MainWindow {
    preferences: Preferences,
    devices: devices::Picker,
    source: Option<receiver::Source>,
    player: audio::Player,
    closing: bool,
    focus: FocusHandle,
    mode: Mode,
    since: Instant,
    elapsed: u64,
    session: usize,
    settings: Settings,
    editing: Option<(Field, String)>,
    error: Option<&'static str>,
    synthetic: Option<simulation::Worker>,
    snapshot: Option<Snapshot>,
    cursor: Option<f32>,
    activity: transmissions::Activity,
    clips: Vec<Clip>,
    speech_only: bool,
    selected: Option<u64>,
    active: Vec<(f32, u64)>,
    classifying_until: u64,
}

impl MainWindow {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        source: Option<receiver::Source>,
        preferences: Preferences,
        synthetic: Option<simulation::Worker>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |view, cx| view.close(cx)).unwrap_or(true)
        });
        let mut view = Self {
            devices: Default::default(),
            focus,
            mode: Mode::Idle,
            since: Instant::now(),
            elapsed: 0,
            session: 0,
            settings: source
                .as_ref()
                .map(|s| {
                    if s.capture.is_none() {
                        preferences.settings(&s.receiver)
                    } else {
                        s.settings()
                    }
                })
                .unwrap_or_default(),
            preferences,
            editing: None,
            error: None,
            synthetic,
            source,
            player: Default::default(),
            closing: false,
            snapshot: None,
            cursor: None,
            activity: Default::default(),
            clips: vec![],
            speech_only: true,
            selected: None,
            active: Vec::new(),
            classifying_until: 0,
        };
        if view.source.is_none() {
            view.preview_clips();
        }
        view.request();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                if this.update(cx, |view, cx| view.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        view
    }

    fn live(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.capture.is_none())
    }

    fn replay(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.capture.is_some())
    }

    fn close(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_preferences();
        self.player.stop();
        if self.source.is_none() || self.mode == Mode::Idle {
            return true;
        }
        self.closing = true;
        self.toggle_receiver(cx);
        false
    }

    fn request(&self) {
        let Some((requests, _)) = &self.synthetic else {
            return;
        };
        let _ = requests.try_send(Request {
            session: self.session,
            millis: self.elapsed,
            config: self.settings,
        });
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.source.is_some() {
            return self.toggle_receiver(cx);
        }
        match self.mode {
            Mode::Idle => {
                if !self.commit_input() {
                    cx.notify();
                    return;
                }
                log::debug!(
                    "Starting simulation: center_mhz={} threshold_db={}",
                    self.settings.center,
                    self.settings.threshold
                );
                self.mode = Mode::Starting;
                self.elapsed = 0;
                self.session += 1;
                self.clips.clear();
                self.selected = None;
                self.classifying_until = 0;
                self.request();
            }
            Mode::Scanning => {
                log::debug!("Stopping simulation: session={}", self.session);
                self.track_clips(&[], self.elapsed);
                self.mode = Mode::Stopping;
            }
            _ => return,
        }
        self.since = Instant::now();
        cx.notify();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if INTERRUPTED.swap(false, std::sync::atomic::Ordering::Relaxed) && self.close(cx) {
            cx.quit();
            return;
        }
        self.poll_devices(cx);
        if self.player.poll() {
            cx.notify();
        }
        if self.source.is_some() {
            return self.tick_receiver(cx);
        }
        let age = self.since.elapsed().as_millis() as u64;
        match self.mode {
            Mode::Starting if age >= 350 => {
                self.mode = Mode::Scanning;
                log::info!("Started simulation: session={}", self.session);
                self.since = Instant::now();
                cx.notify();
            }
            Mode::Scanning => {
                self.elapsed = age;
                self.request();
            }
            Mode::Stopping if age >= 350 => {
                self.mode = Mode::Idle;
                log::info!(
                    "Stopped simulation: session={} elapsed_ms={}",
                    self.session,
                    self.elapsed
                );
                cx.notify();
            }
            _ => {}
        }
        if let Some((_, frames)) = &self.synthetic
            && let Ok(frame) = frames.try_recv()
        {
            if frame.request.session != self.session || frame.request.config != self.settings {
                self.request();
                return;
            }
            if self.mode == Mode::Scanning {
                self.track_clips(&frame.markers, frame.request.millis);
            }

            // Release old GPU atlas entries when a waterfall frame is replaced.
            if let Some(old) = self.snapshot.take()
                && old.waterfall.id != frame.waterfall.id
            {
                cx.drop_image(old.waterfall, None);
            }
            self.snapshot = Some(frame);
            cx.notify();
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        row()
            .h(px(48.))
            .flex_shrink_0()
            .gap_3()
            .px(px(PAD))
            .child(
                row()
                    .justify_center()
                    .gap(px(2.))
                    .rounded(px(7.))
                    .size(px(28.))
                    .bg(rgb(ACCENT))
                    .children(
                        [6., 13., 19., 10., 5.]
                            .map(|h| div().w(px(2.)).h(px(h)).rounded_full().bg(rgb(0xffffff))),
                    ),
            )
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::BOLD)
                    .child("Bandrook"),
            )
            .when(self.live(), |d| d.child(self.device_buttons(cx)))
            .when(!self.live(), |d| {
                d.child(label(if self.replay() { "REPLAY" } else { "SYNTHETIC" }))
            })
            .child(div().flex_1())
            .child(label(if self.live() {
                if self.devices.busy() {
                    "Querying devices…"
                } else if self.mode == Mode::Idle {
                    "Receiver idle"
                } else {
                    "Receiver  /  RX only"
                }
            } else if self.replay() {
                "SigMF   /   1× · No radio"
            } else {
                "Synthetic   /   No radio · No files"
            }))
    }

    fn status(&self) -> Div {
        let running = self.mode == Mode::Scanning;
        let count = if self.source.is_some() {
            self.activity.recording
        } else if running {
            self.snapshot.as_ref().map_or(0, |f| f.markers.len())
        } else {
            0
        };
        let classifying = if self.source.is_some() {
            self.activity.classifying
        } else {
            running && self.elapsed < self.classifying_until
        };
        let state = match self.mode {
            Mode::Idle => "Idle",
            Mode::Starting => "Starting",
            Mode::Scanning if self.replay() => "Replaying",
            Mode::Scanning => "Receiving",
            Mode::Stopping => "Stopping",
        };
        let indicator = |title: String, color| row().gap_2().child(dot(color)).child(title);
        row()
            .px(px(PAD))
            .h(px(42.))
            .flex_shrink_0()
            .gap_5()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(EDGE))
            .child(indicator(state.into(), if running { GREEN } else { MUTED }))
            .child(indicator(
                format!("Recording  {count}"),
                if count > 0 { RED } else { 0x666970 },
            ))
            .child(if self.activity.failed {
                indicator("Ranking failed".into(), RED)
            } else {
                indicator(
                    format!("Classifying  {}", u8::from(classifying)),
                    if classifying { AMBER } else { 0x666970 },
                )
            })
            .child(div().flex_1())
            .child(
                label(
                    if let Some(duration) =
                        self.source.as_ref().and_then(receiver::Source::duration)
                    {
                        format!("Duration  {}", clock(duration))
                    } else {
                        format!("IQ drops  {}", self.activity.lost)
                    },
                )
                .when(self.activity.lost > 0, |s| s.text_color(rgb(RED))),
            )
            .child(div().font_family(MONO).child(clock(self.elapsed / 1000)))
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width);
        if self.live() && !window.is_maximized() && !window.is_fullscreen() {
            self.preferences
                .resize(width as u32, f32::from(viewport.height) as u32);
        }
        let compact = width < 1100.;

        // Reserve room for status, tabs and three rows before growing the plots.
        let available = f32::from(viewport.height);
        let reserve = if compact { 434. } else { 367. };
        let height = (available * 0.48).min(available - reserve).max(225.);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(BG))
            .font_family("DejaVu Sans")
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .on_key_down(cx.listener(Self::key))
            .child(self.header(cx))
            .when(self.live() && self.devices.expanded, |d| {
                d.child(self.device_list(cx))
            })
            .child(self.controls(compact, cx))
            .child(self.spectrum(width, height, cx))
            .child(self.status())
            .child(self.transmissions(cx))
    }
}

#[cfg(test)]
mod tests;
