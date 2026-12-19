use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Field {
    Center,
    Rate,
    Gain,
    Agc,
    Lna,
    Vga,
    Threshold,
    Channels,
}

impl Field {
    fn name(self) -> &'static str {
        match self {
            Self::Center => "Center frequency",
            Self::Rate => "Sample rate",
            Self::Gain => "RX gain",
            Self::Agc => "AGC",
            Self::Lna => "LNA gain",
            Self::Vga => "VGA gain",
            Self::Threshold => "Threshold",
            Self::Channels => "Channels",
        }
    }
    pub(super) fn value(self, s: Settings) -> f64 {
        match self {
            Self::Center => s.center,
            Self::Gain => s.gain,
            Self::Agc => {
                if s.agc {
                    1.
                } else {
                    0.
                }
            }
            Self::Rate => s.rate as f64 / 1e6,
            Self::Lna => s.lna as f64,
            Self::Vga => s.vga as f64,
            Self::Threshold => s.threshold,
            Self::Channels => s.channels as f64,
        }
    }
    fn display(self, s: Settings) -> String {
        match self {
            Self::Center => format!("{:.3} MHz", s.center),
            Self::Channels => s.channels.to_string(),
            Self::Agc => if s.agc { "On" } else { "Off" }.to_string(),
            Self::Rate => format!("{} MS/s", self.value(s)),
            _ => format!("{} dB", self.value(s)),
        }
    }
    fn step(self) -> f64 {
        match self {
            Self::Center => 0.025,
            Self::Lna => 8.,
            Self::Vga => 2.,
            _ => 1.,
        }
    }
    pub(super) fn apply(self, s: &mut Settings, n: f64) -> Result<(), &'static str> {
        match self {
            Self::Gain if n.is_finite() => s.gain = n,
            Self::Gain => return Err("Enter a gain in dB"),
            Self::Agc if n == 0. || n == 1. => s.agc = n == 1.,
            Self::Agc => return Err("AGC: 0 or 1"),
            Self::Rate if (2.0..=20.).contains(&n) => s.rate = (n * 1e6).round() as u32,
            Self::Rate => return Err("Rate: 2 to 20 MS/s"),
            Self::Center if (1.0..=6000.).contains(&n) => s.center = (n * 1000.).round() / 1000.,
            Self::Lna if (0.0..=40.).contains(&n) && n % 8. == 0. => s.lna = n as u16,
            Self::Vga if (0.0..=62.).contains(&n) && n % 2. == 0. => s.vga = n as u16,
            Self::Threshold if n > 0. && (n as f32).is_finite() => s.threshold = n,
            Self::Channels if (1.0..=32.).contains(&n) && n.fract() == 0. => {
                s.channels = n as usize
            }
            Self::Center => return Err("Center: 1 to 6000 MHz"),
            Self::Lna => return Err("LNA: 0 to 40 in steps of 8 dB"),
            Self::Vga => return Err("VGA: 0 to 62 in steps of 2 dB"),
            Self::Channels => return Err("Channels: 1 to 32"),
            Self::Threshold => return Err("Threshold must be positive"),
        }
        Ok(())
    }
}

impl Prototype {
    pub(super) fn commit_input(&mut self) -> bool {
        let Some((field, text)) = &self.editing else {
            return true;
        };
        if !text.is_empty() {
            if let Err(message) = field.apply(&mut self.settings, text.parse().unwrap_or(f64::NAN))
            {
                self.error = Some(message);
                return false;
            }
            self.request();
        }
        self.error = None;
        self.editing = None;
        true
    }

    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.control && event.keystroke.key == "q" {
            if self.close(cx) {
                window.remove_window();
            }
            return;
        }
        let Some((field, text)) = &mut self.editing else {
            return;
        };
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" => {
                self.editing = None;
                self.error = None;
            }
            "enter" | "tab" => {
                self.commit_input();
            }
            "backspace" => {
                text.pop();
                self.error = None;
            }
            _ => {
                let c = key.key_char.as_deref().unwrap_or(&key.key);
                if text.len() < 9
                    && c.len() == 1
                    && (c.as_bytes()[0].is_ascii_digit()
                        || (*field == Field::Gain && c == "-" && text.is_empty())
                        || c == "."
                        || c == ",")
                {
                    text.push_str(if c == "," { "." } else { c });
                    self.error = None;
                }
            }
        }
        cx.notify();
    }

    fn stepper(&self, field: Field, direction: i8, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.mode == Mode::Idle
            && (field != Field::Rate || self.live())
            && (field != Field::Gain || !self.settings.agc)
            && (!self.replay() || matches!(field, Field::Threshold | Field::Channels));
        div()
            .id((if direction < 0 { "less" } else { "more" }, field as usize))
            .text_center()
            .w(px(23.))
            .line_height(px(30.))
            .rounded(px(4.))
            .text_size(px(16.))
            .text_color(rgb(MUTED))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(EDGE)).text_color(rgb(TEXT)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.editing = None;
                        let n = field.value(view.settings) + field.step() * f64::from(direction);
                        if field.apply(&mut view.settings, n).is_ok() {
                            view.request();
                        }
                        view.error = None;
                        cx.notify();
                    }))
            })
            .child(if direction < 0 { "−" } else { "+" })
    }

    fn field(&self, field: Field, cx: &mut Context<Self>) -> Div {
        let enabled = self.mode == Mode::Idle
            && (field != Field::Rate || self.live())
            && (field != Field::Gain || !self.settings.agc)
            && (!self.replay() || matches!(field, Field::Threshold | Field::Channels));
        let edit = self.editing.as_ref().filter(|(f, _)| *f == field);
        let value = match edit {
            Some((_, s)) if !s.is_empty() => format!("{s}│"),
            _ if self
                .source
                .as_ref()
                .and_then(|s| s.capture.as_ref())
                .is_some_and(|s| {
                    matches!(field, Field::Lna) && s.gains[0].is_none()
                        || matches!(field, Field::Vga) && s.gains[1].is_none()
                }) =>
            {
                "Unknown".into()
            }
            _ => field.display(self.settings),
        };
        let focus = edit.is_some();
        div()
            .flex_1()
            .min_w(px(if field == Field::Center { 190. } else { 120. }))
            .flex()
            .flex_col()
            .gap_1()
            .child(label(field.name()))
            .child(
                row()
                    .w_full()
                    .h(px(36.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(if focus {
                        if self.error.is_some() { RED } else { ACCENT }
                    } else {
                        EDGE
                    }))
                    .px(px(2.))
                    .rounded_md()
                    .when(!enabled, |s| s.opacity(0.65))
                    .child(self.stepper(field, -1, cx))
                    .child(
                        div()
                            .id(("value", field as usize))
                            .flex_1()
                            .text_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_family(MONO)
                            .line_height(px(30.))
                            .when(focus && edit.is_some_and(|(_, s)| s.is_empty()), |s| {
                                s.bg(rgb(0x424980))
                            })
                            .when(enabled, |d| {
                                d.cursor_text()
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if view.commit_input() {
                                            view.editing = Some((field, String::new()));
                                            view.focus.focus(window, cx);
                                        }
                                        cx.notify();
                                    }))
                            })
                            .child(value),
                    )
                    .child(self.stepper(field, 1, cx)),
            )
    }

    fn scan_button(&self, cx: &mut Context<Self>) -> Div {
        let (name, color) = match self.mode {
            Mode::Idle => ("Scan", ACCENT),
            Mode::Scanning => ("Stop", 0xc83e4a),
            Mode::Starting if self.source.is_some() => ("Stop", 0xc83e4a),
            Mode::Starting => ("Starting…", EDGE),
            Mode::Stopping => ("Stopping…", EDGE),
        };
        div().w(px(126.)).child(
            row()
                .id("scan")
                .justify_center()
                .gap_2()
                .h(px(36.))
                .rounded_md()
                .bg(rgb(color))
                .text_color(rgb(0xffffff))
                .font_weight(FontWeight::SEMIBOLD)
                .when(
                    matches!(self.mode, Mode::Idle | Mode::Scanning)
                        || (self.mode == Mode::Starting && self.source.is_some()),
                    |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(rgb(if color == ACCENT { 0x6976fa } else { 0xe74854 })))
                            .on_click(cx.listener(|view, _, _, cx| view.toggle(cx)))
                    },
                )
                .when(self.mode == Mode::Idle, |d| d.child("▶"))
                .when(self.mode == Mode::Scanning, |d| {
                    d.child(div().size(px(10.)).rounded(px(2.)).bg(rgb(TEXT)))
                })
                .child(name),
        )
    }

    pub(super) fn controls(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let fields = |cx: &mut Context<Self>| {
            let [a, b] = if self.source.as_ref().is_some_and(|s| s.receiver.generic()) {
                [Field::Gain, Field::Agc]
            } else {
                [Field::Lna, Field::Vga]
            };
            [a, b, Field::Threshold, Field::Channels].map(|f| self.field(f, cx))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .bg(rgb(PANEL))
            .px(px(PAD))
            .py_3()
            .child(
                row()
                    .items_end()
                    .gap_3()
                    .child(self.field(Field::Center, cx))
                    .child(self.field(Field::Rate, cx))
                    .when(!compact, |d| d.children(fields(cx)))
                    .child(self.scan_button(cx)),
            )
            .when(compact, |d| d.child(row().gap_3().children(fields(cx))))
            .when_some(self.error, |d, e| {
                d.child(label(e).text_color(rgb(0xff9198)))
            })
    }
}
