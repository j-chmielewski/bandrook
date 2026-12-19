//! Intersect advertised ranges with the scanner's limits without expanding
//! continuous ranges or large grids into a list of individual frequencies.
use super::{Field, Settings};
use crate::soapy::Selector;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use soapysdr::{Direction::Rx, Range};

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Limits {
    rates: Vec<Band>,
    centers: Vec<Band>,
    gain: Vec<Band>,
    lna: Vec<Band>,
    vga: Vec<Band>,
    pub agc: bool,
    pub amp: bool,
}

#[derive(Serialize, Deserialize)]
struct Band {
    lo: f64,
    hi: f64,
    step: f64,
}

impl Band {
    fn clip(r: Range, min: f64, max: f64, unit: f64) -> Option<Self> {
        let mut lo = r.minimum.max(min);
        let mut hi = r.maximum.min(max);
        if r.step > 0. {
            // Anchor the grid to the original lower bound, even after clipping.
            lo = r.minimum + ((lo - r.minimum) / r.step).ceil() * r.step;
            hi = r.minimum + ((hi - r.minimum) / r.step).floor() * r.step;
        }
        (lo <= hi && lo.is_finite() && hi.is_finite() && r.step.is_finite() && r.step >= 0.)
            .then_some(Self {
                lo: lo / unit,
                hi: hi / unit,
                step: r.step / unit,
            })
    }

    fn nearest(&self, x: f64) -> f64 {
        let x = x.clamp(self.lo, self.hi);
        if self.step == 0. {
            x
        } else {
            self.lo + ((x - self.lo) / self.step).round() * self.step
        }
    }
}

impl Limits {
    pub fn inspect(selector: &Selector) -> Result<Self> {
        let device = selector.open()?;
        let mut caps = Self {
            rates: device
                .get_sample_rate_range(Rx, 0)?
                .into_iter()
                .filter_map(|r| Band::clip(r, 2e6, 20e6, 1e6))
                .collect(),
            centers: device
                .frequency_range(Rx, 0)?
                .into_iter()
                .filter_map(|r| Band::clip(r, 1e6, 6e9, 1e6))
                .collect(),
            ..Default::default()
        };
        ensure!(
            !caps.rates.is_empty() && !caps.centers.is_empty(),
            "No compatible frequency or sample rate"
        );
        if selector.generic() {
            caps.agc = device.has_gain_mode(Rx, 0)?;
            if !device.list_gains(Rx, 0)?.is_empty() {
                caps.gain = Band::clip(device.gain_range(Rx, 0)?, f64::MIN, f64::MAX, 1.)
                    .into_iter()
                    .collect();
            }
        } else {
            // Some HackRF modules report a continuous interval for discrete stages.
            for (name, target, max, step) in [
                ("LNA", &mut caps.lna, 40., 8.),
                ("VGA", &mut caps.vga, 62., 2.),
            ] {
                let mut range = device.gain_element_range(Rx, 0, name)?;
                range.step = range.step.max(step);
                target.extend(Band::clip(range, 0., max, 1.));
                ensure!(!target.is_empty(), "Missing HackRF gain range");
            }
            caps.amp = device.gain_element_range(Rx, 0, "AMP")?.maximum >= 14.;
        }
        Ok(caps)
    }

    pub fn manual_gain(&self) -> bool {
        !self.gain.is_empty()
    }

    fn ranges(&self, field: Field) -> &[Band] {
        match field {
            Field::Rate => &self.rates,
            Field::Center => &self.centers,
            Field::Gain => &self.gain,
            Field::Lna => &self.lna,
            Field::Vga => &self.vga,
            _ => &[],
        }
    }

    pub fn valid(&self, field: Field, s: Settings) -> bool {
        let ranges = self.ranges(field);
        let x = field.value(s);
        ranges.is_empty() || ranges.iter().any(|b| (x - b.nearest(x)).abs() < 1e-9)
    }

    pub fn adapt(&self, s: &mut Settings) -> Result<()> {
        s.agc &= self.agc;
        s.amp = false;
        for field in [
            Field::Center,
            Field::Rate,
            Field::Gain,
            Field::Lna,
            Field::Vga,
        ] {
            let x = field.value(*s);
            if let Some(n) = self
                .ranges(field)
                .iter()
                .map(|b| b.nearest(x))
                .min_by(|a, b| (a - x).abs().total_cmp(&(b - x).abs()))
            {
                field.apply(s, n).map_err(anyhow::Error::msg)?;
                ensure!(
                    self.valid(field, *s),
                    "Receiver value cannot be represented"
                );
            }
        }
        Ok(())
    }

    pub fn next(&self, field: Field, s: Settings, direction: f64) -> Option<f64> {
        let x = field.value(s);
        self.ranges(field)
            .iter()
            .map(|band| {
                let step = if band.step > 0. {
                    band.step
                } else {
                    field.step()
                };
                band.nearest(x + step * direction)
            })
            .filter(|&n| (n - x) * direction > 1e-9)
            .min_by(|a, b| (a - x).abs().total_cmp(&(b - x).abs()))
    }
}

#[cfg(test)]
mod tests;
