//! Bounded capture and replay of single-frequency, interleaved IQ.
use crate::iq::Iq;
use crate::{BLOCK, Output, Radio};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::NamedTempFile;

pub fn check_space(dir: &Path, bytes: u64) -> Result<()> {
    let free = fs2::available_space(dir)?;
    ensure!(
        free >= bytes + 10 * (1 << 30),
        "insufficient space in {} for {bytes} bytes plus 10 GiB reserve",
        dir.display()
    );
    Ok(())
}

pub fn capture(radio: &Radio, seconds: u32, base: &Path, running: &AtomicBool) -> Result<()> {
    let mut stream = None;
    save(radio, seconds, base, |dest| {
        // Open USB only after checking disk space and output collisions.
        if stream.is_none() {
            ensure!(running.load(Ordering::Relaxed), "capture interrupted");
            let rx = radio.start()?;
            ensure!(rx.format() == Iq::Cs8, "Capture requires CS8");
            stream = Some(rx);
        }
        ensure!(running.load(Ordering::Relaxed), "capture interrupted");
        let b = stream
            .as_mut()
            .context("missing RX stream")?
            .read(dest.len(), running)?;
        ensure!(running.load(Ordering::Relaxed), "capture interrupted");
        dest[..b.len()].copy_from_slice(b);
        Ok(b.len())
    })
}
fn save(
    radio: &Radio,
    seconds: u32,
    base: &Path,
    mut read: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<()> {
    log::debug!(
        "Starting capture: path={} duration_s={seconds}",
        base.display()
    );
    ensure!(
        base.file_name().is_some() && base.extension().is_none(),
        "use a capture name without an extension"
    );
    let dir = base
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let data = base.with_extension("sigmf-data");
    let meta = base.with_extension("sigmf-meta");
    ensure!(
        !data.try_exists()? && !meta.try_exists()?,
        "capture already exists"
    );
    let samples = u64::from(seconds) * u64::from(radio.sample_rate);
    let mut remaining = 2 * samples;
    check_space(dir, remaining + 4096)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    let mut buf = vec![0; BLOCK];
    let mut budget = 0;
    while remaining > 0 {
        // Recheck the reserve as other processes can consume space during a recording.
        if budget == 0 {
            check_space(dir, remaining + 4096)?;
            budget = 64 * 1024 * 1024;
        }
        let size = remaining.min(BLOCK as u64).min(budget) as usize;
        let n = read(&mut buf[..size])?;
        ensure!(
            n > 0 && n <= size && n.is_multiple_of(2),
            "invalid IQ block"
        );
        tmp.write_all(&buf[..n])?;
        remaining -= n as u64;
        budget -= n as u64;
    }
    let doc = json!({
        "global": {
            "core:datatype": "ci8", "core:sample_rate": radio.sample_rate,
            "core:version": "1.0.0", "core:hw": "HackRF One", "core:recorder": "omniband",
            "core:extensions": [{"name":"omniband", "version":"1.0.0", "optional":true}],
            "omniband:sample_count": samples,
            "omniband:lna_db": radio.lna_gain, "omniband:vga_db": radio.vga_gain
        },
        "captures": [{"core:sample_start":0, "core:frequency":radio.center_hz}],
        "annotations": []
    });
    let mut header = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut header, &doc)?;
    // Publish metadata last so replay never sees a partial data file. Never replace another run.
    tmp.as_file().sync_all()?;
    header.as_file().sync_all()?;
    tmp.persist_noclobber(&data)?;
    if let Err(e) = header.persist_noclobber(&meta) {
        fs::remove_file(&data)?;
        return Err(e.into());
    }
    log::info!("Saved capture: path={} samples={samples}", meta.display());
    Ok(())
}
pub struct Replay {
    data: File,
    bytes: u64,
    pub format: Iq,
    pub center: u64,
    pub rate: u32,
    #[cfg(feature = "gui")]
    pub gains: [Option<u16>; 2],
}
impl Replay {
    pub fn samples(&self) -> u64 {
        self.bytes / self.format.width() as u64
    }
    pub fn open(path: &Path) -> Result<Self> {
        log::debug!("Starting replay: path={}", path.display());
        ensure!(
            path.extension().is_some_and(|ext| ext == "sigmf-meta"),
            "expected .sigmf-meta"
        );
        let doc: Value = serde_json::from_reader(File::open(path)?.take(1024 * 1024))?;
        let g = &doc["global"];
        let captures = doc["captures"].as_array().context("missing captures")?;
        let format = match g["core:datatype"].as_str() {
            Some("ci8") => Iq::Cs8,
            Some("cu8") => Iq::Cu8,
            Some("ci16_le") => Iq::Cs16(32768.),
            Some("cf32_le") => Iq::Cf32,
            _ => anyhow::bail!("Expected ci8, cu8, ci16_le or cf32_le"),
        };
        let width = format.width() as u64;
        ensure!(
            captures.len() == 1
                && captures[0]["core:sample_start"] == 0
                && g.get("core:dataset").is_none()
                && g.get("core:num_channels").is_none_or(|n| n == 1),
            "expected one IQ channel and one capture from sample zero"
        );
        let center = captures[0]["core:frequency"]
            .as_u64()
            .context("missing integer frequency")?;
        let rate = g["core:sample_rate"]
            .as_u64()
            .context("missing integer sample rate")?;
        ensure!(
            (2_000_000..=20_000_000).contains(&rate)
                && (1_000_000..=6_000_000_000).contains(&center),
            "unsupported radio settings"
        );
        let data = File::open(path.with_extension("sigmf-data"))?;
        let left = data.metadata()?.len();
        ensure!(
            left > 0
                && left.is_multiple_of(width)
                && g.get("omniband:sample_count")
                    .is_none_or(|n| n == left / width),
            "inconsistent IQ length"
        );
        Ok(Replay {
            data,
            bytes: left,
            format,
            center,
            rate: rate as u32,
            #[cfg(feature = "gui")]
            gains: ["omniband:lna_db", "omniband:vga_db"]
                .map(|key| g[key].as_u64().and_then(|v| u16::try_from(v).ok())),
        })
    }

    pub fn play(
        mut self,
        output: Output,
        running: &AtomicBool,
        display: Option<std::sync::mpsc::SyncSender<crate::scanner::Spectrum>>,
    ) -> Result<u64> {
        let mut scanner = output.scanner(self.center, self.rate, "recordings/replay")?;
        let paced = display.is_some();
        scanner.spectrum = display;
        let mut buf = vec![0; BLOCK];
        let start = std::time::Instant::now();
        let mut left = self.bytes;
        let result: Result<()> = (|| {
            while left > 0 && running.load(Ordering::Relaxed) {
                let size = left.min(BLOCK as u64) as usize;
                self.data.read_exact(&mut buf[..size])?;
                scanner.push(&buf[..size], self.format)?;
                left -= size as u64;
                if paced {
                    // Absolute sample time includes DSP and disk time. Late blocks never skip IQ.
                    let due = std::time::Duration::from_secs_f64(
                        (self.bytes - left) as f64
                            / (self.format.width() as f64 * self.rate as f64),
                    );
                    std::thread::sleep(due.saturating_sub(start.elapsed()));
                }
            }
            Ok(())
        })();
        // Close pending WAVs even after a short read or a failed push.
        let closed = scanner.reset();
        result?;
        closed?;
        log::info!(
            "Replay ended: samples={} elapsed_s={:.3} eof={}",
            (self.bytes - left) / self.format.width() as u64,
            start.elapsed().as_secs_f64(),
            left == 0
        );
        Ok((self.bytes - left) / self.format.width() as u64)
    }
}

pub fn replay(path: &Path, output: Output, running: &AtomicBool) -> Result<()> {
    let input = Replay::open(path)?;
    let samples = input.samples();
    ensure!(
        input.play(output, running, None)? == samples,
        "replay interrupted"
    );
    log::info!("Finished replay: path={}", path.display());
    Ok(())
}
#[cfg(test)]
mod tests;
