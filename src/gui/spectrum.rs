use super::*;

const LEFT: f32 = 57.;
const RIGHT: f32 = 22.;
const GRID: u32 = 0x29303b;

fn scale(text: String, x: f32, y: f32) -> Div {
    label(text)
        .absolute()
        .left(px(x))
        .top(px(y))
        .font_family(MONO)
        .text_size(px(11.))
        .line_height(px(14.))
}

// Keep the strongest bin in each display column, including on narrow screens.
pub(super) fn peaks(levels: &[f32], columns: usize) -> Vec<f32> {
    let mut result = vec![0f32; columns];
    for (i, p) in levels.iter().enumerate() {
        let col = i * columns / levels.len();
        result[col] = result[col].max(*p);
    }
    result
}

fn trace(values: Vec<f32>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut line = PathBuilder::stroke(px(1.35));
            let mut area = PathBuilder::fill();
            area.move_to(bounds.bottom_left());
            for (i, value) in values.iter().enumerate() {
                let x = bounds.left() + bounds.size.width * (i as f32 / (values.len() - 1) as f32);
                let y = bounds.bottom() - bounds.size.height * value.clamp(0., 1.);
                let p = point(x, y);
                if i == 0 {
                    line.move_to(p);
                } else {
                    line.line_to(p);
                }
                area.line_to(p);
            }
            area.line_to(bounds.bottom_right());
            area.line_to(bounds.bottom_left());
            if let Ok(path) = area.build() {
                window.paint_path(path, rgba(0x439fee30));
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, rgb(CYAN));
            }
        },
    )
    .size_full()
}

impl MainWindow {
    pub(super) fn spectrum(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let plot = (width - LEFT - RIGHT).max(10.);
        let fft = (height - 52.) * 0.47;
        let top = 28.;
        let split = top + fft;
        let waterfall = split + 24.;
        let center = self.settings.center;
        let span = f64::from(self.settings.rate) / 1e6;
        let mut body = div()
            .id("spectrum")
            .relative()
            .h(px(height))
            .flex_shrink_0()
            .bg(rgb(0x111214))
            .overflow_hidden()
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                let x = (f32::from(event.position.x) - LEFT) / plot;
                view.cursor = (0.0..=1.0).contains(&x).then_some(x);
                cx.notify();
            }))
            .on_hover(cx.listener(|view, hover: &bool, _, cx| {
                if !hover {
                    view.cursor = None;
                    cx.notify();
                }
            }))
            .child(scale("dB".into(), 19., 6.))
            .child(scale("MHz".into(), 6., split + 5.))
            .child(scale("0 s".into(), 16., waterfall + 2.))
            .child(scale("−25 s".into(), 8., height - 18.));
        for i in 0..=4 {
            let y = top + fft * (i as f32 / 4.);
            body = body
                .child(scale(format!("−{}", 20 + 20 * i), 15., y - 7.))
                .child(
                    div()
                        .absolute()
                        .left(px(LEFT))
                        .top(px(y))
                        .w(px(plot))
                        .h(px(1.))
                        .bg(rgb(GRID)),
                );
        }
        for i in 0..=10 {
            let x = LEFT + plot * i as f32 / 10.;
            body = body.child(
                div()
                    .absolute()
                    .top(px(top))
                    .left(px(x))
                    .w(px(1.))
                    .h(px(fft))
                    .bg(rgb(if i == 5 { 0x4d5576 } else { GRID })),
            );
            let text = format!("{:.3}", center + span * (f64::from(i) / 10. - 0.5));
            body = body.child(
                scale(
                    text.clone(),
                    (x - text.len() as f32 * 3.35).clamp(39., width.max(120.) - 56.),
                    split + 5.,
                )
                .when(i == 5, |d| d.text_color(rgb(CYAN))),
            );
        }
        if let Some(frame) = &self.snapshot
            && frame.request.config.center == center
        {
            let columns = (plot as usize).clamp(2, simulation::WIDTH);
            let mut spikes = div()
                .absolute()
                .left(px(LEFT))
                .top(px(top))
                .w(px(plot))
                .h(px(fft));
            if self.mode == Mode::Scanning {
                for &offset in &frame.markers {
                    spikes = spikes
                        .child(
                            div()
                                .absolute()
                                .left(px(plot * offset - 5.))
                                .top_0()
                                .h_full()
                                .w(px(10.))
                                .bg(rgba(0xf23f4322)),
                        )
                        .child(
                            dot(RED)
                                .absolute()
                                .left(px(plot * offset - 4.))
                                .top(px(-13.)),
                        );
                }
            }
            body = body
                .child(spikes.child(trace(peaks(&frame.levels, columns))))
                .child(
                    div()
                        .absolute()
                        .top(px(waterfall))
                        .left(px(LEFT))
                        .w(px(plot))
                        .h(px(height - waterfall))
                        .child(
                            img(frame.waterfall.clone())
                                .size_full()
                                .object_fit(ObjectFit::Fill),
                        ),
                );
        }
        if let Some(fraction) = self.cursor {
            let x = LEFT + plot * fraction;
            body = body
                .child(
                    div()
                        .absolute()
                        .top(px(top))
                        .left(px(x))
                        .w(px(1.))
                        .h(px(height - top))
                        .bg(rgba(0xffffff99)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .left(px((x - 55.).clamp(0., (width - 122.).max(0.))))
                        .rounded(px(4.))
                        .bg(rgb(ACCENT))
                        .px_2()
                        .py(px(2.))
                        .font_family(MONO)
                        .text_size(px(12.))
                        .child(format!(
                            "{:.4} MHz",
                            center + span * (f64::from(fraction) - 0.5)
                        )),
                );
        }
        body
    }
}
