//! Per-channel NFM conversion. Input time is measured in exact IQ clock ticks.
use std::{f64::consts::PI, sync::Arc};
pub const RATE: u32 = 19_531;
const PHASES: usize = 1024;
const TAPS: usize = 128;
const HOP: usize = 16;
#[derive(Clone)]
pub struct Plan {
    step: u64,
    denominator: u64,
    filters: Arc<Vec<[f32; TAPS]>>,
}
impl Plan {
    pub fn new(fs: u32, n: usize) -> Self {
        let step = u64::from(fs) * 32;
        let denominator = n as u64 * u64::from(RATE);
        // Preserve the historical 19531.25 Hz path byte for byte.
        let bypass = step * 4 == denominator * 4 + n as u64;
        let cutoff = 0.88 * (denominator as f64 / step as f64).min(1.);
        let filters = (0..if bypass { 0 } else { PHASES })
            .map(|p| {
                let mut taps: [f64; TAPS] = std::array::from_fn(|i| {
                    let x = PI * (p as f64 / PHASES as f64 + 63. - i as f64);
                    let window = 0.42 + 0.5 * (x / 64.).cos() + 0.08 * (x / 32.).cos();
                    if x == 0. {
                        cutoff
                    } else {
                        window * (x * cutoff).sin() / x
                    }
                });
                let sum = taps.iter().sum::<f64>();
                for v in &mut taps {
                    *v /= sum;
                }
                taps.map(|v| v as f32)
            })
            .collect();
        Self {
            step,
            denominator,
            filters: Arc::new(filters),
        }
    }
    pub fn channel(&self) -> Converter {
        Converter {
            plan: self.clone(),
            data: Vec::with_capacity(256),
            muted: Vec::with_capacity(16),
            phase: 0,
        }
    }
}
pub struct Converter {
    plan: Plan,
    data: Vec<i16>,
    muted: Vec<bool>,
    phase: u64,
}
impl Converter {
    pub fn push(
        &mut self,
        hop: [i16; HOP],
        emit: impl FnMut(i16) -> hound::Result<()>,
    ) -> hound::Result<()> {
        if self.plan.filters.is_empty() {
            return hop.into_iter().try_for_each(emit);
        }
        // Replicate the first sample for the left wing of the symmetric filter.
        if self.data.is_empty() {
            self.data.resize(63, hop[0]);
        }
        self.data.extend(hop);
        self.muted.push(hop == [0; HOP]);
        self.drain(false, emit)
    }
    pub fn drain(
        &mut self,
        closing: bool,
        mut emit: impl FnMut(i16) -> hound::Result<()>,
    ) -> hound::Result<()> {
        if self.data.is_empty() {
            return Ok(());
        }
        let plan = &self.plan;
        let end = (self.data.len() - 63) as u64 * plan.denominator;
        if closing {
            self.data
                .resize(self.data.len() + 64, *self.data.last().unwrap());
        }
        // Emit complete classifier hops only. During reception wait for the full
        // right wing. At EOF extend the edge without extending the time axis.
        while self.phase + HOP as u64 * plan.step <= end {
            let last = (self.phase + (HOP - 1) as u64 * plan.step) / plan.denominator;
            if last as usize + TAPS > self.data.len() {
                break;
            }
            for _ in 0..HOP {
                let i = (self.phase / plan.denominator) as usize;
                let p = (self.phase % plan.denominator * PHASES as u64 / plan.denominator) as usize;
                let value = if self.muted[i / HOP] {
                    0
                } else {
                    let x = &self.data[i..i + TAPS];
                    let sum = x
                        .iter()
                        .zip(&plan.filters[p])
                        .map(|(&v, &k)| v as f32 * k)
                        .sum::<f32>();
                    sum.round() as i16
                };
                emit(value)?;
                self.phase += plan.step;
            }
        }
        // Retire only whole input hops so mute bits and fractional time stay aligned.
        let hops = (self.phase / plan.denominator) as usize / HOP;
        self.data.drain(..hops * HOP);
        self.muted.drain(..hops);
        self.phase -= (hops * HOP) as u64 * plan.denominator;
        Ok(())
    }
}
#[cfg(test)]
mod tests;
