//! Soapy streams stay in their native representation through the acquisition queue.
use crate::{BLOCK, Radio, live::Input};
use anyhow::{Context, Result, ensure};
use num_complex::Complex;
use soapysdr::{Device, Direction::Rx, ErrorCode, Format, RxStream, StreamSample};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn open(radio: &Radio) -> Result<Box<dyn Input>> {
    log::debug!(
        "Opening SoapySDR HackRF: center_hz={} rate={}",
        radio.center_hz,
        radio.sample_rate
    );
    let device = Device::new("driver=hackrf").context("SoapyHackRF unavailable")?;
    ensure!(
        device.driver_key()?.eq_ignore_ascii_case("hackrf"),
        "Unexpected SoapySDR driver"
    );
    let gains = device.list_gains(Rx, 0)?;
    let profile = [("AMP", 0), ("LNA", radio.lna_gain), ("VGA", radio.vga_gain)];
    for (name, _) in profile {
        ensure!(
            gains.iter().any(|g| g == name),
            "Missing HackRF gain {name}"
        );
    }
    device.set_sample_rate(Rx, 0, radio.sample_rate as f64)?;
    device.set_frequency(Rx, 0, radio.center_hz as f64, ())?;
    ensure!(
        (device.sample_rate(Rx, 0)? - radio.sample_rate as f64).abs() < 0.5,
        "Unexpected IQ rate"
    );
    for (name, value) in profile {
        device.set_gain_element(Rx, 0, name, f64::from(value))?;
        ensure!(
            (device.gain_element(Rx, 0, name)? - f64::from(value)).abs() < 0.1,
            "HackRF rejected {name} gain"
        );
    }
    let (format, scale) = device.native_stream_format(Rx, 0)?;
    ensure!(
        format == Format::CS8 && scale == 128.,
        "Expected native HackRF CS8"
    );
    start::<Complex<i8>>(&device)
}
struct Stream<T: StreamSample> {
    rx: RxStream<T>,
    samples: Vec<T>,
}
fn start<T: StreamSample + bytemuck::Pod>(device: &Device) -> Result<Box<dyn Input>> {
    let mut rx = device.rx_stream::<T>(&[0])?;
    let samples = vec![T::zeroed(); BLOCK / 2];
    rx.activate(None)?;
    log::info!("Receiving SoapySDR: format={:?}", T::STREAM_FORMAT);
    Ok(Box::new(Stream { rx, samples }))
}
impl<T: StreamSample + bytemuck::Pod> Input for Stream<T> {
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
