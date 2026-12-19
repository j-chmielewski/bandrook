//! Explicit device queries run in a short-lived copy of the binary. A stalled
//! vendor plugin can be terminated without blocking GPUI or the RX worker.
use super::*;
use crate::soapy::Selector;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Seek},
    process::{Child, Command, Stdio},
};

#[derive(Serialize, Deserialize)]
enum Query {
    Discover,

    Inspect(Selector),
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Devices(Vec<Selector>),

    Limits(limits::Limits),

    Failure(String),
}

pub(crate) fn query(request: &str) -> Result<()> {
    let reply = match serde_json::from_str(request)? {
        Query::Inspect(device) => match limits::Limits::inspect(&device) {
            Ok(c) => Reply::Limits(c),
            Err(e) => Reply::Failure(format!("{e:#}")),
        },
        Query::Discover => {
            let devices = soapysdr::enumerate(())?.into_iter().filter_map(|args| {
                let driver = args.get("driver")?.to_string();
                let serial = args
                    .get("serial")
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                Some(Selector {
                    driver: Some(driver),
                    serial,
                })
            });
            Reply::Devices(unique(devices))
        }
    };
    serde_json::to_writer(std::io::stdout(), &reply)?;
    Ok(())
}

fn unique(devices: impl IntoIterator<Item = Selector>) -> Vec<Selector> {
    let mut list = Vec::new();
    for device in devices {
        if device.validate().is_ok() && !list.contains(&device) {
            list.push(device);
        }
    }
    list
}

fn title(device: &Selector) -> String {
    match &device.serial {
        Some(serial) => format!("{} · {serial}", device.key()),
        None => format!("{} · default", device.key()),
    }
}

struct Pending {
    child: Child,
    output: std::fs::File,
    since: Instant,
}

impl Drop for Pending {
    fn drop(&mut self) {
        // Never leave a query holding USB after timeout or window close.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Pending {
    fn launch(query: Query) -> Result<Self> {
        log::debug!("Starting receiver query");

        // A file avoids deadlocking on a full pipe before the parent sees exit.
        let output = tempfile::tempfile()?;
        let child = Command::new(std::env::current_exe()?)
            .arg("receiver-query")
            .arg(serde_json::to_string(&query)?)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .spawn()?;
        Ok(Self {
            child,
            output,
            since: Instant::now(),
        })
    }

    fn poll(&mut self) -> Result<Option<Reply>> {
        let Some(status) = self.child.try_wait()? else {
            ensure!(
                self.since.elapsed() < Duration::from_secs(10),
                "Receiver query timed out"
            );
            return Ok(None);
        };
        ensure!(
            status.success(),
            "Receiver query failed. Check device and permissions"
        );
        self.output.rewind()?;
        Ok(Some(
            serde_json::from_reader((&mut self.output).take(1024 * 1024))
                .context("Invalid receiver reply")?,
        ))
    }
}

#[derive(Default)]
pub(super) struct Picker {
    pub expanded: bool,
    pub limits: Option<limits::Limits>,
    devices: Vec<Selector>,
    pending: Option<Pending>,
}

impl Picker {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

impl MainWindow {
    pub(super) fn needs_inspection(&self) -> bool {
        self.live() && self.devices.limits.is_none()
    }

    pub(super) fn inspect(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = &self.source {
            self.begin_query(Query::Inspect(source.receiver.clone()), cx);
        }
    }

    fn begin_query(&mut self, query: Query, cx: &mut Context<Self>) {
        if !self.live() || self.mode != Mode::Idle || self.devices.busy() {
            return;
        }
        self.devices.limits = None;
        self.editing = None;
        self.error = None;
        self.devices.expanded = false;
        match Pending::launch(query) {
            Ok(job) => self.devices.pending = Some(job),
            Err(e) => self.query_error(e),
        }
        cx.notify();
    }

    fn query_error(&mut self, e: anyhow::Error) {
        log::warn!("Receiver query failed: {e:#}");
        let Some(s) = &mut self.source else {
            return;
        };
        s.failed = true;
        s.message = e.to_string();
    }

    pub(super) fn poll_devices(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.devices.pending.as_mut() else {
            return;
        };
        let result = job.poll();
        if matches!(result, Ok(None)) {
            return;
        }
        self.devices.pending = None;
        match result {
            Ok(Some(Reply::Failure(e))) => self.query_error(anyhow::Error::msg(e)),
            Ok(Some(Reply::Limits(caps))) => {
                let mut settings = self.settings;
                match caps.adapt(&mut settings) {
                    Err(e) => self.query_error(e),
                    Ok(()) => {
                        self.settings = settings;
                        self.devices.limits = Some(caps);
                        let Some(s) = &mut self.source else {
                            return;
                        };
                        s.failed = false;
                        s.message = "Receiver ready. Check settings before Scan.".into();
                        log::info!("Read receiver limits: driver={}", s.receiver.key());
                    }
                }
            }
            Ok(Some(Reply::Devices(list))) => {
                log::info!("Receiver search completed: count={}", list.len());
                let Some(s) = &mut self.source else {
                    return;
                };
                s.failed = list.is_empty();
                s.message = if list.is_empty() {
                    "No receivers found. Check USB and plugins."
                } else {
                    "Choose a receiver. No stream has started."
                }
                .into();
                self.devices.devices = list;
                self.devices.expanded = !self.devices.devices.is_empty();
            }
            Err(e) => self.query_error(e),
            Ok(None) => unreachable!(),
        }
        cx.notify();
    }

    pub(super) fn device_buttons(&self, cx: &mut Context<Self>) -> Div {
        let Some(source) = &self.source else {
            return row();
        };
        let device = &source.receiver;
        let enabled = self.mode == Mode::Idle && !self.devices.busy();
        row()
            .gap_2()
            .child(
                row()
                    .id("devices")
                    .w(px(208.))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(EDGE))
                    .child(div().flex_1().truncate().child(title(device)))
                    .child(" ▾")
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(rgb(HOVER)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.devices.expanded = !v.devices.expanded;
                                cx.notify();
                            }))
                    }),
            )
            .child(
                div()
                    .id("refresh")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(EDGE))
                    .child("Refresh")
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(rgb(HOVER)))
                            .on_click(cx.listener(|v, _, _, cx| v.begin_query(Query::Discover, cx)))
                    }),
            )
    }

    pub(super) fn device_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("receiver-list")
            .bg(rgb(BG))
            .px(px(PAD))
            .max_h(px(124.))
            .overflow_y_scroll()
            .flex_shrink_0()
            .when(self.devices.devices.is_empty(), |d| {
                d.child(label("Click Refresh to search for connected receivers."))
            })
            .children(self.devices.devices.iter().enumerate().map(|(i, device)| {
                let device = device.clone();
                div()
                    .id(("device", i))
                    .py_1()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(title(&device))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.mode != Mode::Idle || v.devices.busy() {
                            return;
                        }
                        v.devices.expanded = false;
                        v.devices.limits = None;
                        v.editing = None;
                        v.error = None;
                        let Some(source) = &mut v.source else {
                            return;
                        };
                        log::debug!("Selecting receiver: driver={}", device.key());
                        v.preferences.remember(&source.receiver, v.settings);
                        source.receiver = device.clone();
                        v.settings = v.preferences.settings(&device);
                        if let Some(frame) = v.snapshot.take() {
                            cx.drop_image(frame.waterfall, None);
                        }
                        source.failed = false;
                        log::info!("Selected receiver: driver={}", source.receiver.key());
                        source.message = "Press Inspect to read receiver capabilities.".into();
                        cx.notify();
                    }))
            }))
    }
}

#[cfg(test)]
mod tests;
