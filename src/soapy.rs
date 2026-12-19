//! Soapy streams stay in their native representation through the acquisition queue.
use crate::{BLOCK, Radio, iq::Iq, live::Input};
use anyhow::{Context, Result, ensure};
use num_complex::Complex;
use soapysdr::{Device, Direction::Rx, ErrorCode, Format, Range, RxStream, StreamSample};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args, Default, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "gui", derive(serde::Serialize, serde::Deserialize))]
pub struct Selector {
    /// Soapy driver key, e.g. hackrf or rtlsdr. Never searches all drivers.
    #[arg(long)]
    pub(crate) driver: Option<String>,
    /// Select a receiver within that driver.
    #[arg(long)]
    pub(crate) serial: Option<String>,
}

#[derive(clap::Args, Default, PartialEq)]
pub struct Gain {
    /// Overall RX gain in dB for non-HackRF devices.
    #[arg(long, allow_negative_numbers = true, conflicts_with = "agc")]
    pub gain: Option<f64>,
    /// Use device AGC when advertised by a non-HackRF receiver.
    #[arg(long)]
    pub agc: bool,
}

impl Selector {
    pub fn key(&self) -> &str {
        self.driver.as_deref().unwrap_or("hackrf")
    }

    pub fn generic(&self) -> bool {
        !self.key().eq_ignore_ascii_case("hackrf")
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.key().is_empty()
                && self
                    .key()
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
            "Invalid driver key"
        );
        ensure!(
            self.serial
                .as_ref()
                .is_none_or(|s| !s.trim().is_empty() && !s.contains('\0')),
            "Missing serial number"
        );
        Ok(())
    }

    pub(crate) fn open(&self) -> Result<Device> {
        self.validate()?;
        let mut args = soapysdr::Args::new();
        args.set("driver", self.key());
        if let Some(serial) = &self.serial {
            args.set("serial", serial.as_str());
        }
        let device = Device::new(args).context("Cannot open selected SoapySDR device")?;
        ensure!(
            device.driver_key()?.eq_ignore_ascii_case(self.key()),
            "Unexpected SoapySDR driver"
        );
        Ok(device)
    }
}

pub fn probe(selector: Selector) -> Result<()> {
    log::debug!("Reading RX capabilities: driver={}", selector.key());
    let device = selector.open()?;
    println!(
        "Driver: {}\nFrequency (Hz): {:?}\nSample rate (S/s): {:?}\nNative IQ: {:?}\nIQ formats: {:?}\nAGC: {}\nGain (dB): {:?}",
        selector.key(),
        device.frequency_range(Rx, 0)?,
        device.get_sample_rate_range(Rx, 0)?,
        device.native_stream_format(Rx, 0)?,
        device.stream_formats(Rx, 0)?,
        device.has_gain_mode(Rx, 0)?,
        device.gain_range(Rx, 0)?
    );
    for name in device.list_gains(Rx, 0)? {
        println!(
            "{name} (dB): {:?}",
            device.gain_element_range(Rx, 0, name.as_str())?
        );
    }
    log::info!("Read RX capabilities: driver={}", selector.key());
    Ok(())
}

fn accepts(ranges: &[Range], value: f64) -> bool {
    ranges.iter().any(|r| {
        let delta = value - r.minimum;
        value.is_finite()
            && delta >= 0.
            && value <= r.maximum
            && (r.step == 0. || (delta - (delta / r.step).round() * r.step).abs() < 1e-6)
    })
}

fn negotiate(native: Format, scale: f64, formats: &[Format]) -> Result<Iq> {
    // Multi-byte native buffers use host order. Only select these on little-endian hosts.
    match native {
        Format::CS8 if scale == 128. => return Ok(Iq::Cs8),
        Format::CU8 if scale == 128. => return Ok(Iq::Cu8),
        Format::CS16 if cfg!(target_endian = "little") && (1.0..=32768.).contains(&scale) => {
            return Ok(Iq::Cs16(scale as f32));
        }
        Format::CF32 if cfg!(target_endian = "little") && scale == 1. => return Ok(Iq::Cf32),
        _ => {}
    }
    ensure!(
        cfg!(target_endian = "little") && formats.contains(&Format::CF32),
        "No compatible IQ format"
    );
    log::warn!("Using normalized CF32 instead of native {native:?} scale={scale}");
    Ok(Iq::Cf32)
}

pub fn open(radio: &Radio) -> Result<Box<dyn Input>> {
    let selector = &radio.receiver;
    log::debug!(
        "Opening SoapySDR: driver={} center_hz={} rate={}",
        selector.key(),
        radio.center_hz,
        radio.sample_rate
    );
    let device = selector.open()?;
    let rate = radio.sample_rate as f64;
    let center = radio.center_hz as f64;
    ensure!(
        accepts(&device.get_sample_rate_range(Rx, 0)?, rate),
        "Unsupported sample rate. Check probe output"
    );
    ensure!(
        accepts(&device.frequency_range(Rx, 0)?, center),
        "Unsupported center frequency"
    );
    device.set_sample_rate(Rx, 0, rate)?;
    device.set_frequency(Rx, 0, center, ())?;
    ensure!(
        (device.sample_rate(Rx, 0)? - rate).abs() < 0.5,
        "Unexpected IQ rate"
    );
    ensure!(
        (device.frequency(Rx, 0)? - center).abs() < 1.,
        "Unexpected center frequency"
    );
    let (native, scale) = device.native_stream_format(Rx, 0)?;
    if selector.generic() {
        if device.has_gain_mode(Rx, 0)? {
            device.set_gain_mode(Rx, 0, radio.gain.agc)?;
        } else {
            ensure!(!radio.gain.agc, "AGC is unavailable");
        }
        if let Some(gain) = radio.gain.gain {
            ensure!(
                accepts(&[device.gain_range(Rx, 0)?], gain),
                "Unsupported RX gain"
            );
            device.set_gain(Rx, 0, gain)?;
        }
        let format = negotiate(native, scale, &device.stream_formats(Rx, 0)?)?;
        return match format {
            Iq::Cs8 => start::<Complex<i8>>(&device, format),
            Iq::Cu8 => start::<Complex<u8>>(&device, format),
            Iq::Cs16(_) => start::<Complex<i16>>(&device, format),
            Iq::Cf32 => start::<Complex<f32>>(&device, format),
        };
    }
    ensure!(
        native == Format::CS8 && scale == 128.,
        "Expected native HackRF CS8"
    );
    let gains = device.list_gains(Rx, 0)?;
    let profile = [
        ("AMP", if radio.amp { 14 } else { 0 }),
        ("LNA", radio.lna_gain),
        ("VGA", radio.vga_gain),
    ];
    for (name, _) in profile {
        ensure!(
            gains.iter().any(|g| g == name),
            "Missing HackRF gain {name}"
        );
    }
    for (name, value) in profile {
        device.set_gain_element(Rx, 0, name, f64::from(value))?;
        ensure!(
            (device.gain_element(Rx, 0, name)? - f64::from(value)).abs() < 0.1,
            "HackRF rejected {name} gain"
        );
    }
    start::<Complex<i8>>(&device, Iq::Cs8)
}

struct Stream<T: StreamSample> {
    format: Iq,
    rx: RxStream<T>,
    samples: Vec<T>,
}

fn start<T: StreamSample + bytemuck::Pod>(device: &Device, format: Iq) -> Result<Box<dyn Input>> {
    let mut rx = device.rx_stream::<T>(&[0])?;
    let samples = vec![T::zeroed(); BLOCK / 2];
    rx.activate(None)?;
    log::info!("Receiving SoapySDR: format={:?}", T::STREAM_FORMAT);
    Ok(Box::new(Stream {
        rx,
        samples,
        format,
    }))
}

impl<T: StreamSample + bytemuck::Pod> Input for Stream<T> {
    fn format(&self) -> Iq {
        self.format
    }

    fn read(&mut self, limit: usize, running: &AtomicBool) -> Result<&[u8]> {
        let n = self.samples.len().min(limit / std::mem::size_of::<T>());
        ensure!(n > 0, "IQ read buffer too small");
        let count = read_until_ready(running, n, || {
            self.rx.read(&mut [&mut self.samples[..n]], 100_000)
        })?;
        Ok(bytemuck::cast_slice(&self.samples[..count]))
    }
}

fn read_until_ready(
    running: &AtomicBool,
    n: usize,
    mut read: impl FnMut() -> Result<usize, soapysdr::Error>,
) -> Result<usize> {
    // Retry only timeouts. A reported overflow has no known gap length and
    // must never silently splice discontinuous samples into a recording.
    while running.load(Ordering::Relaxed) {
        match read() {
            Ok(count) if (1..=n).contains(&count) => return Ok(count),
            Ok(_) => anyhow::bail!("Invalid SoapySDR read length"),
            Err(e) if e.code == ErrorCode::Timeout => continue,
            Err(e) => return Err(e).context("SoapySDR read failed"),
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
