//! Display images for synthetic previews and recorded IQ.
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use std::{
    sync::{
        Arc,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
    time::Instant,
};

pub const WIDTH: usize = 2048;
const ROWS: usize = 512;
const COLORS: [u32; 8] = [
    0x111214, 0x1b2545, 0x2849a0, 0x397ae8, 0x35c9da, 0x75e6aa, 0xf3df73, 0xffffff,
];

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub gain: f64,
    pub agc: bool,
    // The operator must explicitly enable the RF amplifier after inspection.
    #[serde(skip)]
    pub amp: bool,
    pub rate: u32,
    pub center: f64,
    pub lna: u16,
    pub vga: u16,
    pub threshold: f64,
    pub channels: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            gain: 20.,
            agc: false,
            amp: false,
            rate: 10_000_000,
            center: 145.00,
            lna: 24,
            vga: 24,
            threshold: 12.,
            channels: 16,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Request {
    pub session: usize,
    pub millis: u64,
    pub config: Settings,
}

pub struct Snapshot {
    pub request: Request,
    pub levels: Vec<f32>,
    pub markers: Vec<f32>,
    pub waterfall: Arc<RenderImage>,
}

// A single request in flight keeps a slow renderer from queuing stale frames.
pub type Worker = (SyncSender<Request>, Receiver<Snapshot>);

pub fn worker() -> std::io::Result<Worker> {
    let (send, requests) = sync_channel::<Request>(1);
    let (results, receive) = sync_channel(1);
    thread::Builder::new()
        .name("synthetic-spectrum".into())
        .spawn(move || {
            let mut history = History::new();
            let mut work = std::time::Duration::ZERO;
            let mut frames = 0;
            for request in requests {
                let start = Instant::now();
                let frame = history.next(request);
                work += start.elapsed();
                frames += 1;
                if frames == 150 {
                    log::debug!(
                        "Synthetic worker: mean_ms={:.2} frames={frames}",
                        work.as_secs_f64() * 1000. / frames as f64
                    );
                    frames = 0;
                    work = std::time::Duration::ZERO;
                }
                if results.send(frame).is_err() {
                    break;
                }
            }
        })?;
    Ok((send, receive))
}

fn color(level: usize) -> [u8; 4] {
    let pos = level as f32 * 7. / 255.;
    let index = (pos as usize).min(6);
    let a = COLORS[index].to_le_bytes();
    let b = COLORS[index + 1].to_le_bytes();

    // GPUI's image atlas takes BGRA bytes even though image names the buffer RGBA.
    let channel =
        |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * (pos - index as f32)) as u8;
    [channel(0), channel(1), channel(2), 255]
}

// Normalized position, repetition period in 50 ms rows, on time, phase and level.
const BANDS: [(f32, u64, u64, u64, f32); 11] = [
    (0.046, 158, 31, 67, 0.44),
    (0.125, 211, 198, 14, 0.53),
    (0.17, 191, 87, 0, 0.92),
    (0.1825, 129, 54, 67, 0.65),
    (0.307, 230, 57, 149, 0.75),
    (0.385, 102, 28, 21, 0.56),
    (0.574, 163, 19, 135, 0.69),
    (0.655, 79, 20, 19, 0.56),
    (0.71, 197, 82, 16, 0.86),
    (0.7725, 137, 68, 34, 0.98),
    (0.89, 91, 16, 21, 0.63),
];

fn spectrum(row: u64, settings: Settings, levels: &mut [f32]) -> Vec<f32> {
    let mut random = (row as u32).wrapping_mul(1234567).wrapping_add(17);
    let mut noise = || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as f32 / u32::MAX as f32
    };
    let gain = (settings.lna as f32 + settings.vga as f32 - 48.) * 0.0015;
    for (i, p) in levels.iter_mut().enumerate() {
        let slope = (i as f32 / WIDTH as f32 - 0.5).abs();
        *p = 0.105 + gain + 0.045 * noise() + 0.075 * noise() - 0.35 * (slope - 0.38).max(0.);
    }
    let mut markers = vec![];
    for (position, period, on, phase, strength) in BANDS {
        if (row + phase) % period >= on {
            continue;
        }
        let center = (position * WIDTH as f32) as isize;
        let height = (strength + gain + 0.08 * (noise() - 0.5)).min(1.);
        if (height - 0.15 - gain) * 80. >= settings.threshold as f32
            && markers.len() < settings.channels
        {
            markers.push(position);
        }
        for offset in -12isize..=12 {
            let index = (center + offset) as usize;
            let k = offset.unsigned_abs() as f32;
            let envelope = (1. - k / 4.).max(0.).max(0.22 * (1. - k / 12.));
            levels[index] += (height - levels[index]) * envelope * (0.94 + noise() * 0.06);
        }
    }
    markers
}

struct History {
    config: Option<(usize, Settings)>,
    last: u64,
    pixels: Vec<u8>,
    palette: [[u8; 4]; 256],
    image: Option<Arc<RenderImage>>,
}

impl History {
    fn new() -> Self {
        Self {
            config: None,
            last: 0,
            pixels: vec![0; WIDTH * ROWS * 4],
            palette: std::array::from_fn(color),
            image: None,
        }
    }

    fn next(&mut self, request: Request) -> Snapshot {
        // Pre-fill with simulated history so the static preview shows the full palette.
        let row = 20 * 60 + request.millis / 50;
        let key = (request.session, request.config);
        let count = if self.config != Some(key) {
            ROWS
        } else {
            row.saturating_sub(self.last).min(ROWS as u64) as usize
        };
        let mut levels = vec![0.; WIDTH];
        if count > 0 {
            let stride = WIDTH * 4;
            self.pixels
                .copy_within(..(ROWS - count) * stride, count * stride);
            for i in 0..count {
                spectrum(row - i as u64, request.config, &mut levels);
                for (pixel, level) in self.pixels[i * stride..(i + 1) * stride]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(&levels)
                {
                    *pixel = self.palette[((level - 0.055) * 298.).clamp(0., 255.) as usize];
                }
            }
            let buffer = RgbaImage::from_raw(WIDTH as u32, ROWS as u32, self.pixels.clone())
                .expect("fixed-size BGRA buffer");
            self.image = Some(Arc::new(RenderImage::new([Frame::new(buffer)])));
            self.last = row;
            self.config = Some(key);
        }
        let markers = spectrum(row, request.config, &mut levels);
        Snapshot {
            request,
            levels,
            markers,
            waterfall: self
                .image
                .as_ref()
                .expect("first frame initializes the waterfall")
                .clone(),
        }
    }
}

pub(super) fn display(
    input: Receiver<crate::scanner::Spectrum>,
    output: Arc<std::sync::Mutex<Option<Snapshot>>>,
    mut request: Request,
) {
    let mut history = History::new();
    let stride = WIDTH * 4;
    let mut peak = vec![0f32; WIDTH];
    for frame in input {
        for (p, l) in peak.iter_mut().zip(&frame.levels) {
            *p = p.max(*l);
        }
        let row = frame.millis / 50;
        if row > history.last || history.image.is_none() {
            // Preserve sample time after a missed update. Grey rows indicate missing history.
            let count = (row - history.last).clamp(1, ROWS as u64) as usize;
            history
                .pixels
                .copy_within(..(ROWS - count) * stride, count * stride);
            for pixel in history.pixels[stride..count * stride]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
            {
                pixel.copy_from_slice(&[62, 58, 56, 255]);
            }
            for (pixel, p) in history.pixels[..stride]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(&peak)
            {
                pixel.copy_from_slice(
                    &history.palette[((p - 0.235) * 570.).clamp(0., 255.) as usize],
                );
            }
            peak.fill(0.);
            history.last = row;
            let buffer = RgbaImage::from_raw(WIDTH as u32, ROWS as u32, history.pixels.clone())
                .expect("fixed-size BGRA buffer");
            history.image = Some(Arc::new(RenderImage::new([Frame::new(buffer)])));
        }
        request.millis = frame.millis;
        let snapshot = Snapshot {
            request,
            levels: frame.levels,
            markers: frame.markers,
            waterfall: history
                .image
                .as_ref()
                .expect("first frame initializes the waterfall")
                .clone(),
        };

        // Keep only the newest frame while a window is hidden or slow to paint.
        if let Ok(mut slot) = output.try_lock() {
            *slot = Some(snapshot);
        }
    }
}
