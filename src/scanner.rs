use anyhow::{Context, Result};
use hound::{SampleFormat, WavSpec, WavWriter};
use rustfft::{Fft, FftPlanner, num_complex::Complex32 as C};
use std::{
    collections::VecDeque,
    f32::consts::PI,
    fs::{self, File},
    io::BufWriter,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{SyncSender, TrySendError},
    },
    time::{SystemTime, UNIX_EPOCH},
};

type Writer = WavWriter<BufWriter<File>>;

struct Channel {
    id: u64,
    hz: i64,
    start_ms: u64,
    path: PathBuf,
    bin: usize,
    last: u64,
    narrow: bool,
    tail: Vec<C>,
    prev: C,
    dc: f32,
    squelch_power: f32,
    audio: crate::resample::Converter,
    w: Writer,
}

impl Channel {
    fn finish(
        mut self,
        events: &crate::session::Events,
        completed: &mut Option<SyncSender<PathBuf>>,
    ) -> Result<()> {
        log::debug!("Finalizing recording: {}", self.path.display());
        self.audio.drain(true, |v| self.w.write_sample(v))?;
        let seconds = self.w.duration() as f32 / self.w.spec().sample_rate as f32;
        self.w
            .finalize()
            .with_context(|| format!("finalizing {}", self.path.display()))?;
        log::info!("Saved recording: {}", self.path.display());

        // Queue the row first so even an immediate ranking result has a matching WAV.
        if let Some(tx) = events {
            let _ = tx.send(crate::session::Event::Saved {
                path: self.path.clone(),
                id: self.id,
                hz: self.hz,
                start_ms: self.start_ms,
                seconds,
            });
        }

        // Publish only finalized headers. A slow classifier must never stall IQ processing.
        if let Some(tx) = completed {
            match tx.try_send(self.path) {
                Ok(()) => (),
                Err(TrySendError::Full(path)) => log::warn!(
                    "Speech backlog, deferred until shutdown: {}",
                    path.display()
                ),
                Err(TrySendError::Disconnected(_)) => {
                    // Preserve the archive. The session reports the worker error on join.
                    log::warn!("Speech worker stopped, continuing with WAV archive only");
                    *completed = None;
                }
            }
        }
        Ok(())
    }
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub struct Spectrum {
    pub millis: u64,
    pub levels: Vec<f32>,
    pub markers: Vec<f32>,
}

pub struct Scanner {
    pub events: crate::session::Events,
    pub spectrum: Option<SyncSender<Spectrum>>,
    center: u64,
    fs: u32,
    dir: PathBuf,
    ratio: f32,
    max: usize,
    n: usize,
    m: usize,
    audio: crate::resample::Plan,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    input: Vec<C>,
    history: VecDeque<Vec<C>>,
    power: Vec<f32>,
    channels: Vec<Channel>,
    origin: u64,
    frame: u64,
    period: u64,
    seq: u64,
    pub completed: Option<SyncSender<PathBuf>>,
}

impl Scanner {
    pub fn new(center: u64, fs: u32, dir: PathBuf, db: f32, max: usize) -> Result<Self> {
        fs::create_dir_all(&dir)?;
        let n = (fs as usize / 1000).next_power_of_two();
        let m = 32;
        let mut p = FftPlanner::new();
        Ok(Self {
            center,
            fs,
            dir,
            ratio: 10f32.powf(db / 10.),
            max,
            n,
            m,
            audio: crate::resample::Plan::new(fs, n),
            fft: p.plan_fft_forward(n),
            ifft: p.plan_fft_inverse(m),
            window: (0..n)
                .map(|i| 0.5 - 0.5 * (2. * PI * i as f32 / n as f32).cos())
                .collect(),
            input: Vec::new(),
            history: VecDeque::new(),
            power: vec![0.; n],
            channels: vec![],
            origin: 0,
            frame: 0,
            period: (fs as u64 * 20 / 1000 / (n as u64 / 2)).max(1),
            seq: 0,
            events: None,
            completed: None,
            spectrum: None,
        })
    }

    pub fn reset(&mut self) -> Result<()> {
        self.resume_at(0)
    }

    pub fn resume_at(&mut self, origin: u64) -> Result<()> {
        self.origin = origin;
        for ch in self.channels.drain(..) {
            ch.finish(&self.events, &mut self.completed)?;
        }
        self.history.clear();
        self.input.clear();
        self.power.fill(0.);
        self.frame = 0;
        Ok(())
    }

    pub fn push(&mut self, bytes: &[u8], format: crate::iq::Iq) -> Result<()> {
        format.append(bytes, &mut self.input);
        let mut pos = 0;
        while pos + self.n <= self.input.len() {
            let mut s: Vec<_> = self.input[pos..pos + self.n]
                .iter()
                .zip(&self.window)
                .map(|(x, w)| x * w)
                .collect();
            self.fft.process(&mut s);

            // Center DC so increasing indices correspond to increasing radio frequency.
            s.rotate_left(self.n / 2);
            self.frame += 1;
            for (p, x) in self.power.iter_mut().zip(&s) {
                *p += x.norm_sqr();
            }
            for c in &mut self.channels {
                render(c, &s, self.fs, self.frame, &*self.ifft)?;
            }
            self.history.push_back(s);
            if self.history.len() > self.period as usize * 2 {
                self.history.pop_front();
            }

            // Leave room for WAV headers and buffered writes even on a long live scan.
            if self.frame.is_multiple_of(self.period * 50) {
                crate::sigmf::check_space(&self.dir, 8 << 20)?;
            }
            if self.frame.is_multiple_of(self.period) {
                self.detect()?;
                if let Some(tx) = &self.spectrum {
                    // A stalled display may lose a frame but must never delay audio.
                    let _ = tx.try_send(self.spectrum_frame());
                }
                self.power.fill(0.);
            }
            pos += self.n / 2;
        }
        self.input.drain(..pos);
        Ok(())
    }

    fn spectrum_frame(&self) -> Spectrum {
        // A full-scale complex tone has amplitude 128. The Hann coherent gain is 1/2.
        let reference = (64. * self.n as f32).powi(2) * self.period as f32;
        let levels = self
            .power
            .chunks(self.n / 2048)
            .map(|bins| {
                let peak = bins.iter().copied().fold(0., f32::max);
                let db = 10. * (peak / reference).log10();
                ((db + 100.) / 80.).clamp(0., 1.)
            })
            .collect();
        Spectrum {
            millis: (self.origin + (self.frame + 1) * (self.n as u64 / 2)) * 1000
                / u64::from(self.fs),
            levels,
            markers: self
                .channels
                .iter()
                .map(|ch| ch.bin as f32 / self.n as f32)
                .collect(),
        }
    }

    fn detect(&mut self) -> Result<()> {
        let bw = self.fs as f32 / self.n as f32;
        let radius = (8000. / bw).ceil() as usize;

        // Fall back to a narrower passband unless a fresh opening-level peak
        // confirms the channel during this detection period.
        for c in &mut self.channels {
            c.narrow = true;
        }
        let mut peaks = vec![];

        // Median in local spectral tiles resists sparse strong carriers.
        for (tile, chunk) in self.power.chunks(128).enumerate() {
            let mut noise = chunk.to_vec();
            let mid = noise.len() / 2;
            let floor = (*noise.select_nth_unstable_by(mid, f32::total_cmp).1).max(1.);
            for (i, &p) in chunk.iter().enumerate() {
                let k = tile * 128 + i;
                if k < 32 || k + 32 >= self.n || k.abs_diff(self.n / 2) < 3 {
                    continue;
                }
                if p <= floor * self.ratio.min(4.)
                    || p < self.power[k - 1]
                    || p <= self.power[k + 1]
                {
                    continue;
                }

                // Restrict weak peaks to the channel core so a neighbor's outer
                // sidebands cannot keep a silent recorder open.
                if p > floor * self.ratio {
                    peaks.push((k, p, floor));
                } else if let Some(c) = self
                    .channels
                    .iter_mut()
                    .find(|c| c.bin.abs_diff(k) as f32 * bw <= 2500.)
                {
                    c.last = self.frame;
                }
            }
        }

        // Resolve nearby sidebands in favor of the strongest peak before allocating recorders.
        peaks.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        let mut used = vec![];
        for (k, _, floor) in peaks {
            if used.iter().any(|&v: &usize| v.abs_diff(k) <= radius) {
                continue;
            }
            used.push(k);
            if let Some(c) = self
                .channels
                .iter_mut()
                .min_by_key(|c| c.bin.abs_diff(k))
                .filter(|c| c.bin.abs_diff(k) <= radius)
            {
                c.last = self.frame;
                c.narrow = false;
                continue;
            }
            if self.channels.len() >= self.max {
                continue;
            }
            let bin = carrier_bin(&self.power, k, bw);

            // A distant sideband can converge on a channel already opened in this frame.
            if self.channels.iter().any(|c| c.bin.abs_diff(bin) <= radius) {
                continue;
            }
            let hz = self.center as i64
                + (bw * (bin as isize - self.n as isize / 2) as f32).round() as i64;
            self.seq += 1;
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let path = self.dir.join(format!("{stamp}-{hz}Hz-{}.wav", self.seq));

            log::debug!("Opening recording: {}", path.display());
            let file =
                File::create_new(&path).with_context(|| format!("creating {}", path.display()))?;

            // The first saved hop predates detection by the buffered pre-roll.
            let start_sample =
                self.origin + (self.frame - self.history.len() as u64) * (self.n as u64 / 2);
            let mut c = Channel {
                id: self.seq,
                hz,
                start_ms: start_sample * 1000 / u64::from(self.fs),
                path: path.clone(),
                bin,
                last: self.frame,
                narrow: false,
                prev: C::default(),
                dc: 0.,
                // The tile median covers one bin over a full detection period. Scale it
                // to the gate bandwidth and one frame, allowing for noise fluctuations.
                squelch_power: 6. * floor * (2 * gate_radius(bw) + 1) as f32 / self.period as f32,
                tail: vec![C::default(); self.m / 2],
                audio: self.audio.channel(),
                w: WavWriter::new(
                    BufWriter::new(file),
                    WavSpec {
                        channels: 1,
                        sample_rate: crate::resample::RATE,
                        bits_per_sample: 16,
                        sample_format: SampleFormat::Int,
                    },
                )?,
            };

            // Replay buffered frames before live audio so detection latency does not clip the onset.
            for (i, s) in self.history.iter().enumerate() {
                render(
                    &mut c,
                    s,
                    self.fs,
                    self.frame + 1 - self.history.len() as u64 + i as u64,
                    &*self.ifft,
                )?;
            }
            log::info!("RX {hz} Hz -> {}", path.display());
            self.channels.push(c);
            if let Some(tx) = &self.events {
                let _ = tx.send(crate::session::Event::Opened);
            }
        }
        let mut i = 0;
        while i < self.channels.len() {
            if self.frame - self.channels[i].last >= self.period * 15 {
                self.channels
                    .swap_remove(i)
                    .finish(&self.events, &mut self.completed)?;
            } else {
                i += 1
            }
        }
        Ok(())
    }
}

/// Estimate the carrier once at channel opening so the phase stays continuous during playback.
fn carrier_bin(power: &[f32], peak: usize, bin_hz: f32) -> usize {
    // FM sidebands can be stronger than the carrier. Recenter the passband to include
    // the opposite sideband even when the first window only catches part of it.
    let radius = (7500. / bin_hz).floor() as usize;
    let max_shift = (5000. / bin_hz).ceil() as usize;
    let mut center = peak;
    for _ in 0..4 {
        let mut moment = 0.;
        let mut total = 0.;
        for bin in center - radius..=center + radius {
            // Ignore the receiver's DC spur and weak noise around the selected peak.
            let energy = power[bin];
            if bin.abs_diff(power.len() / 2) < 3 || energy < power[peak] * 0.01 {
                continue;
            }
            moment += (bin as f32 - center as f32) * energy;
            total += energy;
        }

        // Bound the search to one NFM deviation so adjacent channels cannot pull it indefinitely.
        let next = (center as f32 + moment / total).round() as usize;

        // Keep the direction of a large correction. Falling back to the original peak
        // would make a weak outer sideband look like a separate carrier.
        let next = next.clamp(peak - max_shift, peak + max_shift);
        if next == center {
            break;
        }
        center = next;
    }
    center
}

// Only the inner 8 kHz controls muting to reduce leakage from adjacent transmitters.
fn gate_radius(bin_hz: f32) -> usize {
    (4000. / bin_hz).floor() as usize
}

// Select a narrow spectral slice, inverse transform and overlap-add Hann frames.
fn render(c: &mut Channel, s: &[C], fs: u32, frame: u64, ifft: &dyn Fft<f32>) -> Result<()> {
    let m = ifft.len();
    let bw = fs as f32 / s.len() as f32;
    let radius = gate_radius(bw);
    let power = s[c.bin - radius..=c.bin + radius]
        .iter()
        .map(|z| z.norm_sqr())
        .sum::<f32>();
    if power < c.squelch_power {
        // Keep the WAV timeline during hang time. Reset phase and overlap so the next
        // burst cannot mix with stale samples from before the gap.
        c.tail.fill(C::default());
        c.prev = C::default();
        c.dc = 0.;
        c.audio.push([0; 16], |v| c.w.write_sample(v))?;
        return Ok(());
    }
    let mut x = [C::default(); 32];

    // A half-window hop advances odd bins by half a cycle. Undo this before overlap-add.
    let sign = if c.bin % 2 == 1 && frame.is_multiple_of(2) {
        -1.
    } else {
        1.
    };
    let cutoff = if c.narrow { 4000. } else { 7500. };
    for (i, v) in x.iter_mut().enumerate() {
        let d = if i < m / 2 {
            i as isize
        } else {
            i as isize - m as isize
        };
        let f = d.unsigned_abs() as f32 * bw;
        let gain = ((cutoff - f) / 1500.).clamp(0., 1.);
        *v = s[(c.bin as isize + d) as usize] * (sign * gain);
    }
    ifft.process(&mut x);
    let mut hop = [0; 16];
    for i in 0..m / 2 {
        let z = x[i] + c.tail[i];
        c.tail[i] = x[i + m / 2];
        let phase = (z * c.prev.conj()).arg();
        c.prev = z;

        // Remove residual tuning offset from the discriminator output.
        c.dc += (2. * PI * 40. / (bw * m as f32)) * (phase - c.dc);
        let pcm =
            ((phase - c.dc) * bw * m as f32 / (2. * PI * 5000.) * 16000.).clamp(-32767., 32767.);
        hop[i] = pcm as i16;
    }
    c.audio.push(hop, |v| c.w.write_sample(v))?;
    Ok(())
}

#[cfg(test)]
mod tests;
