//! Shared live acquisition. USB owns the producer, while DSP drains accepted IQ before exit.
use crate::iq::Iq;
use crate::{
    BLOCK, Output, Radio, Scanner,
    scanner::Spectrum,
    session::{Event, Events},
};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    thread,
};

pub trait Input {
    fn format(&self) -> Iq {
        Iq::Cs8
    }
    fn read(&mut self, limit: usize, running: &AtomicBool) -> Result<&[u8]>;
}
impl Input for Box<dyn Input> {
    fn format(&self) -> Iq {
        (**self).format()
    }
    fn read(&mut self, limit: usize, running: &AtomicBool) -> Result<&[u8]> {
        (**self).read(limit, running)
    }
}
impl Input for seify_hackrfone::RxStream {
    fn read(&mut self, limit: usize, _: &AtomicBool) -> Result<&[u8]> {
        self.read_sync(limit).context("HackRF read failed")
    }
}

pub fn scan(
    radio: Radio,
    output: Output,
    running: &AtomicBool,
    display: Option<SyncSender<Spectrum>>,
) -> Result<u64> {
    receive(&radio, output, running, display, || {
        radio
            .start()
            .context("Cannot open HackRF One. Check USB, permissions and other SDR applications")
    })
}

fn receive<I: Input>(
    radio: &Radio,
    output: Output,
    running: &AtomicBool,
    display: Option<SyncSender<Spectrum>>,
    open: impl FnOnce() -> Result<I>,
) -> Result<u64> {
    log::debug!(
        "Starting scan: center_hz={} rate={} lna={} vga={}",
        radio.center_hz,
        radio.sample_rate,
        radio.lna_gain,
        radio.vga_gain
    );
    let events = output.events.clone();
    let mut scanner = output.scanner(radio.center_hz, radio.sample_rate, "recordings/live")?;
    scanner.spectrum = display;
    // Cancellation during archive setup must not open the receiver.
    if !running.load(Ordering::Relaxed) {
        return Ok(0);
    }
    let mut stream = open()?;
    let format = stream.format();
    let (tx, rx) = sync_channel(8);
    let worker = thread::Builder::new()
        .name("live-dsp".into())
        .spawn(move || process(&mut scanner, format, rx))?;
    let result = acquire(&mut stream, running, &tx, &events);
    // Release USB before waiting for pending audio writes, including on read errors.
    drop(stream);
    drop(tx);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("DSP worker panicked"))??;
    let samples = result?;
    log::info!(
        "Finished scan: center_hz={} samples={samples}",
        radio.center_hz
    );
    Ok(samples)
}

type Block = (u64, Vec<u8>);
fn acquire(
    stream: &mut impl Input,
    running: &AtomicBool,
    tx: &SyncSender<Block>,
    events: &Events,
) -> Result<u64> {
    let width = stream.format().width();
    let mut offset = 0;
    let mut lost = 0;
    while running.load(Ordering::Relaxed) {
        let b = stream.read(BLOCK / 2 * width, running)?;
        if b.is_empty() && !running.load(Ordering::Relaxed) {
            break;
        }
        ensure!(
            !b.is_empty() && b.len().is_multiple_of(width),
            "Invalid IQ block"
        );
        let samples = (b.len() / width) as u64;
        match tx.try_send((offset, b.to_vec())) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                // Count here because a trailing loss may have no following block.
                lost += samples;
                if let Some(tx) = events {
                    let _ = tx.send(Event::LostSamples(lost));
                }
            }
            Err(TrySendError::Disconnected(_)) => break,
        }
        offset += samples;
    }
    if lost > 0 {
        log::warn!("Live queue dropped {lost} IQ samples");
    }
    Ok(offset)
}
fn process(
    scanner: &mut Scanner,
    format: Iq,
    blocks: impl IntoIterator<Item = Block>,
) -> Result<()> {
    let mut expected = 0;
    for (offset, block) in blocks {
        // Missing IQ breaks phase continuity. Keep the session clock across the reset.
        if offset != expected {
            log::warn!("IQ gap: {} samples", offset - expected);
            scanner.resume_at(offset)?;
        }
        expected = offset + (block.len() / format.width()) as u64;
        if let Err(e) = scanner.push(&block, format) {
            if let Err(close) = scanner.reset() {
                log::error!("Closing WAV after DSP failure: {close:#}");
            }
            return Err(e);
        }
    }
    scanner.reset()
}
#[cfg(test)]
mod tests;
