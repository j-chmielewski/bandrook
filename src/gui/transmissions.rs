use super::*;
use crate::session::Event;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Class {
    Pending,
    Speech,
    Other,
    Withdrawn,
    Unranked,
}

#[derive(Default)]
pub(super) struct Activity {
    pub lost: u64,
    pub recording: usize,
    pub classifying: bool,
    pub failed: bool,
}

impl Activity {
    pub fn apply(&mut self, clips: &mut Vec<Clip>, event: Event) {
        match event {
            Event::LostSamples(total) => self.lost = total,
            Event::Opened => self.recording += 1,
            Event::Saved {
                path,
                id,
                hz,
                start_ms,
                seconds,
            } => {
                self.recording = self.recording.saturating_sub(1);

                // Channels can close out of order. Keep the latest start at the top.
                let index = clips.partition_point(|c| c.id > id);
                clips.insert(
                    index,
                    Clip {
                        id,
                        start: start_ms / 1000,
                        center: hz as f64 / 1e6,
                        duration: seconds,
                        class: if self.failed {
                            Class::Unranked
                        } else {
                            Class::Pending
                        },
                        path: Some(path),
                        level: 0,
                    },
                );
            }
            Event::Classifying => self.classifying = true,
            Event::Ranked {
                path,
                selected,
                withdrawn,
            } => {
                self.classifying = false;
                for clip in clips {
                    let Some(original) = &clip.path else { continue };
                    if original == &path {
                        clip.class = if selected {
                            Class::Speech
                        } else {
                            Class::Other
                        };
                    } else if !withdrawn.is_empty()
                        && original
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|name| withdrawn.iter().any(|old| old == name))
                    {
                        clip.class = Class::Withdrawn;
                    }
                }
            }
            Event::RankingFailed => {
                self.failed = true;
                self.classifying = false;
                for clip in clips.iter_mut().filter(|c| c.class == Class::Pending) {
                    clip.class = Class::Unranked;
                }
            }
        }
    }
}

pub(super) struct Clip {
    id: u64,
    start: u64,
    center: f64,
    duration: f32,
    pub class: Class,
    pub path: Option<PathBuf>,
    level: usize,
}

fn columns() -> Div {
    row().px(px(PAD)).gap_4().flex_shrink_0()
}

impl MainWindow {
    pub(super) fn preview_clips(&mut self) {
        let offsets = [-3.30, 2.025, 2.1, -1.15, 2.725, -3.175, 1.55];
        for id in 0..14 {
            self.clips.insert(
                0,
                Clip {
                    id,
                    start: id * 4,
                    center: self.settings.center + offsets[id as usize % offsets.len()],
                    duration: 0.6 + (id * 19 % 86) as f32 / 10.,
                    path: None,
                    class: if !id.is_multiple_of(3) {
                        Class::Speech
                    } else {
                        Class::Other
                    },
                    level: 2 + id as usize % 4,
                },
            );
        }
    }

    // Close simulated entries when the corresponding red marker disappears.
    // These are illustrative labels, never results from the speech classifier.
    pub(super) fn track_clips(&mut self, markers: &[f32], now: u64) {
        for (position, start) in self
            .active
            .extract_if(.., |(position, _)| !markers.contains(position))
        {
            self.classifying_until = now + 650;
            let offset = (position as f64 * 10000.).round() as u64;
            let id = start * 10000 + offset;
            self.clips.insert(
                0,
                Clip {
                    id,
                    start: start / 1000,
                    center: self.settings.center + offset as f64 / 1000. - 5.,
                    duration: (now - start) as f32 / 1000.,
                    path: None,
                    class: if matches!(offset, 1700 | 1825 | 3850 | 7100 | 7725) {
                        Class::Speech
                    } else {
                        Class::Other
                    },
                    level: 2 + offset as usize % 4,
                },
            );
        }
        self.clips.truncate(100);
        for &position in markers {
            if !self.active.iter().any(|(pos, _)| *pos == position) {
                self.active.push((position, now));
            }
        }
    }

    fn tab(&self, speech: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.speech_only == speech;
        let count = self
            .clips
            .iter()
            .filter(|clip| !speech || clip.class == Class::Speech)
            .count();
        row()
            .id(if speech { "speech" } else { "all" })
            .gap_2()
            .h_full()
            .cursor_pointer()
            .border_b_2()
            .border_color(rgb(if active { 0x858fff } else { BG }))
            .text_color(rgb(if active { TEXT } else { MUTED }))
            .hover(|s| s.text_color(rgb(TEXT)))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.speech_only = speech;
                cx.notify();
            }))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(if speech {
                "Speech"
            } else {
                "All"
            }))
            .child(
                div()
                    .px_2()
                    .rounded_full()
                    .bg(rgb(if active { 0x414986 } else { HOVER }))
                    .text_size(px(11.))
                    .child(count.to_string()),
            )
    }

    fn clip_row(&self, clip: &Clip, cx: &mut Context<Self>) -> impl IntoElement {
        let id = clip.id;
        let playing = self.player.id() == Some(id);
        let selected = if clip.path.is_some() {
            playing
        } else {
            self.selected == Some(id)
        };
        let path = clip.path.clone();
        let (color, text) = match clip.class {
            Class::Speech => (GREEN, "Speech"),
            Class::Pending => (AMBER, "Pending"),
            Class::Withdrawn => (MUTED, "Withdrawn"),
            Class::Other => (0x777d8a, "Other"),
            Class::Unranked => (RED, "Unranked"),
        };
        columns()
            .w_full()
            .id(("clip", id))
            .h(px(40.))
            .border_b_1()
            .border_color(rgb(0x303238))
            .cursor_pointer()
            .bg(rgb(if selected { 0x333757 } else { BG }))
            .hover(|d| d.bg(rgb(HOVER)))
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(path) = &path {
                    view.player.toggle(id, path);
                } else {
                    view.selected = Some(id);
                }
                cx.notify();
            }))
            .child(
                div()
                    .w(px(90.))
                    .font_family(MONO)
                    .text_color(rgb(MUTED))
                    .text_size(px(12.))
                    .child(if clip.path.is_some() {
                        format!("{} {}", if playing { "■" } else { "▶" }, clock(clip.start))
                    } else {
                        clock(clip.start)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .font_family(MONO)
                    .child(format!("{:.6} MHz", clip.center)),
            )
            .child(
                div()
                    .w(px(110.))
                    .font_family(MONO)
                    .child(format!("{:.2} s", clip.duration)),
            )
            .when(self.source.is_some(), |d| {
                d.child(
                    div()
                        .w(px(100.))
                        .font_family(MONO)
                        .text_color(rgb(MUTED))
                        .child(format!("#{id}")),
                )
            })
            .when(self.source.is_none(), |d| {
                d.child(
                    row()
                        .w(px(100.))
                        .gap(px(3.))
                        .items_end()
                        .children((0..5).map(|i| {
                            div()
                                .w(px(4.))
                                .h(px(5. + 3. * i as f32))
                                .rounded(px(1.))
                                .bg(rgb(if i < clip.level { CYAN } else { EDGE }))
                        })),
                )
            })
            .child(row().w(px(112.)).gap_2().child(dot(color)).child(text))
    }

    pub(super) fn transmissions(&self, cx: &mut Context<Self>) -> Div {
        let count = self
            .clips
            .iter()
            .filter(|c| !self.speech_only || c.class == Class::Speech)
            .count();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                columns()
                    .gap_5()
                    .h(px(46.))
                    .child(self.tab(true, cx))
                    .child(self.tab(false, cx))
                    .child(div().flex_1())
                    .when_some(self.player.id(), |d, id| {
                        let duration = self
                            .clips
                            .iter()
                            .find(|c| c.id == id)
                            .map_or(0., |c| c.duration);
                        let pos = self.player.seconds();
                        d.child(
                            row()
                                .gap_2()
                                .id("audio-stop")
                                .cursor_pointer()
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.player.stop();
                                    cx.notify();
                                }))
                                .child("■ Stop")
                                .child(label(format!("#{id}  {pos:.1} / {duration:.1} s")))
                                .child(
                                    div().w(px(100.)).h(px(4.)).bg(rgb(EDGE)).child(
                                        div()
                                            .h_full()
                                            .bg(rgb(CYAN))
                                            .w(relative((pos / duration.max(0.001)).min(1.))),
                                    ),
                                ),
                        )
                    })
                    .when(self.player.id().is_none(), |d| {
                        d.child(
                            label(if let Some(error) = &self.player.error {
                                error.clone()
                            } else if let Some(source) = &self.source {
                                source.message.clone()
                            } else if self.session == 0 {
                                "Sample list  ·  No playback".into()
                            } else {
                                "Simulated clips  ·  No playback".into()
                            })
                            .min_w_0()
                            .when(
                                self.player.error.is_some()
                                    || self.source.as_ref().is_some_and(|s| s.failed),
                                |s| s.text_color(rgb(RED)),
                            )
                            .truncate(),
                        )
                    }),
            )
            .child(
                columns().h(px(28.)).bg(rgb(PANEL)).children(
                    [
                        ("TIME", 90.),
                        ("FREQUENCY", 0.),
                        ("DURATION", 110.),
                        (
                            if self.source.is_some() {
                                "FILE"
                            } else {
                                "SIGNAL"
                            },
                            100.,
                        ),
                        ("CLASS", 112.),
                    ]
                    .map(|(title, width)| {
                        label(title)
                            .text_size(px(11.))
                            .when(width == 0., |s| s.flex_1())
                            .when(width > 0., |s| s.w(px(width)))
                    }),
                ),
            )
            .when(count == 0, |d| {
                d.child(
                    label(if self.source.is_none() {
                        "Waiting for a simulated transmission…"
                    } else if self.speech_only {
                        "No speech candidates yet. Check All for completed recordings."
                    } else {
                        "No completed recordings yet."
                    })
                    .p_4(),
                )
            })
            .when(count > 0, |d| {
                d.child(
                    uniform_list(
                        (
                            if self.speech_only {
                                "speech-list"
                            } else {
                                "all-list"
                            },
                            self.session,
                        ),
                        count,
                        cx.processor(|view, range: std::ops::Range<usize>, _, cx| {
                            view.clips
                                .iter()
                                .filter(|clip| !view.speech_only || clip.class == Class::Speech)
                                .skip(range.start)
                                .take(range.len())
                                .map(|clip| view.clip_row(clip, cx).into_any_element())
                                .collect()
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
            })
    }
}
