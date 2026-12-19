use super::*;

pub(super) struct Clip {
    id: u64,
    start: u64,
    center: f64,
    duration: f32,
    speech: bool,
    level: usize,
}

fn columns() -> Div {
    row().px(px(PAD)).gap_4().flex_shrink_0()
}

impl Prototype {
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
                    speech: !id.is_multiple_of(3),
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
                    speech: matches!(offset, 1700 | 1825 | 3850 | 7100 | 7725),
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
            .filter(|clip| !speech || clip.speech)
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
        let selected = self.selected == Some(id);
        columns()
            .id(("clip", id))
            .h(px(40.))
            .border_b_1()
            .border_color(rgb(0x303238))
            .cursor_pointer()
            .bg(rgb(if selected { 0x333757 } else { BG }))
            .hover(|d| d.bg(rgb(HOVER)))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.selected = Some(id);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(90.))
                    .font_family(MONO)
                    .text_color(rgb(MUTED))
                    .child(clock(clip.start)),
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
                    .child(format!("{:.1} s", clip.duration)),
            )
            .child(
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
            .child(
                row()
                    .w(px(112.))
                    .gap_2()
                    .child(dot(if clip.speech { GREEN } else { 0x777d8a }))
                    .child(if clip.speech { "Speech" } else { "Other" }),
            )
    }

    pub(super) fn transmissions(&self, cx: &mut Context<Self>) -> Div {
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
                    .child(label(if self.session == 0 {
                        "Sample list  ·  No playback"
                    } else {
                        "Simulated clips  ·  No playback"
                    })),
            )
            .child(
                columns().h(px(28.)).bg(rgb(PANEL)).children(
                    [
                        ("TIME", 90.),
                        ("FREQUENCY", 0.),
                        ("DURATION", 110.),
                        ("SIGNAL", 100.),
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
            .child(
                div()
                    .id("list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(
                        !self
                            .clips
                            .iter()
                            .any(|clip| !self.speech_only || clip.speech),
                        |d| d.child(label("Waiting for a simulated transmission…").p_4()),
                    )
                    .children(
                        self.clips
                            .iter()
                            .filter(|clip| !self.speech_only || clip.speech)
                            .map(|clip| self.clip_row(clip, cx).into_any_element()),
                    ),
            )
    }
}
