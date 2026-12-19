//! Bounded capture and replay of single-frequency, interleaved IQ.
use crate::{BLOCK, Output, Radio, iq::Iq};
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
    save(radio, seconds, base, running, || radio.start())
}

fn save(
    radio: &Radio,
    seconds: u32,
    base: &Path,
    running: &AtomicBool,
    open: impl FnOnce() -> Result<Box<dyn crate::live::Input>>,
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

    // Check the largest possible stream before opening USB. The actual format
    // is negotiated by the driver and stays fixed for the entire capture.
    check_space(
        dir,
        samples * if radio.receiver.generic() { 8 } else { 2 } + 4096,
    )?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    ensure!(running.load(Ordering::Relaxed), "capture interrupted");
    let mut stream = open()?;
    let format = stream.format();
    let width = format.width();
    let mut remaining = samples * width as u64;
    let mut budget = 0;
    while remaining > 0 {
        // Recheck the reserve as other processes can consume space during a recording.
        if budget == 0 {
            check_space(dir, remaining + 4096)?;
            budget = 64 * 1024 * 1024;
        }
        let size = remaining.min(BLOCK as u64).min(budget) as usize;
        ensure!(running.load(Ordering::Relaxed), "capture interrupted");
        let block = stream.read(size, running)?;
        ensure!(running.load(Ordering::Relaxed), "capture interrupted");
        let n = block.len();
        ensure!(
            n > 0 && n <= size && n.is_multiple_of(width),
            "invalid IQ block"
        );
        tmp.write_all(block)?;
        remaining -= n as u64;
        budget -= n as u64;
    }
    drop(stream);
    let datatype = match format {
        Iq::Cs8 => "ci8",
        Iq::Cu8 => "cu8",
        Iq::Cs16(_) => "ci16_le",
        Iq::Cf32 => "cf32_le",
    };
    let mut doc = json!({
        "global": {
            "core:datatype": datatype, "core:sample_rate": radio.sample_rate,
            "core:version": "1.0.0", "core:hw": radio.receiver.key(), "core:recorder": "bandrook",
            "core:extensions": [{"name":"bandrook", "version":"1.0.0", "optional":true}],
            "bandrook:sample_count": samples
        },
        "captures": [{"core:sample_start":0, "core:frequency":radio.center_hz}],
        "annotations": []
    });
    let global = &mut doc["global"];
    if let Iq::Cs16(scale) = format {
        global["bandrook:full_scale"] = json!(scale);
    }
    if radio.receiver.generic() {
        global["bandrook:agc"] = json!(radio.gain.agc);
        if let Some(gain) = radio.gain.gain {
            global["bandrook:requested_gain_db"] = json!(gain);
        }
    } else {
        global["bandrook:amp"] = json!(radio.amp);
        global["bandrook:lna_db"] = json!(radio.lna_gain);
        global["bandrook:vga_db"] = json!(radio.vga_gain);
    }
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

        // Read captures made before the rename without modifying their metadata.
        let extension = |key: &str| {
            g.get(format!("bandrook:{key}"))
                .or_else(|| g.get(format!("omniband:{key}")))
        };
        let captures = doc["captures"].as_array().context("missing captures")?;
        let format = match g["core:datatype"].as_str() {
            Some("ci8") => Iq::Cs8,
            Some("cu8") => Iq::Cu8,
            Some("ci16_le") => {
                let scale = extension("full_scale")
                    .map_or(Some(32768.), Value::as_f64)
                    .context("Invalid IQ scale")?;
                ensure!((1.0..=32768.).contains(&scale), "Invalid IQ scale");
                Iq::Cs16(scale as f32)
            }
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
                && extension("sample_count").is_none_or(|n| n == left / width),
            "inconsistent IQ length"
        );
        Ok(Replay {
            data,
            bytes: left,
            format,
            center,
            rate: rate as u32,
            #[cfg(feature = "gui")]
            gains: ["lna_db", "vga_db"].map(|key| {
                extension(key)
                    .and_then(Value::as_u64)
                    .and_then(|v| u16::try_from(v).ok())
            }),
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
