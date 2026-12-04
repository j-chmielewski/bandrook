mod scanner;
use anyhow::{Result, ensure};
use clap::Parser;
use scanner::Scanner;
use seify_hackrfone::{Config, HackRf};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{TrySendError, sync_channel},
    },
    thread,
};

/// Record active narrowband channels as mono FM audio, without retuning.
#[derive(Parser)]
struct Args {
    #[arg(long, value_parser=clap::value_parser!(u64).range(1_000_000..=6_000_000_000))]
    center_hz: u64,
    #[arg(long, default_value="8000000", value_parser=clap::value_parser!(u32).range(2_000_000..=20_000_000))]
    sample_rate: u32,
    #[arg(long, default_value = "recordings")]
    output_dir: PathBuf,
    /// Peak power above local noise floor (dB).
    #[arg(long, default_value = "12")]
    threshold_db: f32,
    #[arg(long,default_value="4", value_parser=clap::value_parser!(u32).range(1..=32))]
    max_channels: u32,
}
fn main() -> std::process::ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let a = Args::parse();
    log::debug!(
        "Starting scan: center_hz={} sample_rate={}",
        a.center_hz,
        a.sample_rate
    );
    let center = a.center_hz;
    match scan(a) {
        Ok(()) => {
            log::info!("Finished scan: center_hz={center}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            log::error!("Scan failed: center_hz={center}: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
fn scan(a: Args) -> Result<()> {
    ensure!(
        a.threshold_db.is_finite() && a.threshold_db > 0.,
        "threshold must be positive"
    );
    let mut scanner = Scanner::new(
        a.center_hz,
        a.sample_rate,
        a.output_dir,
        a.threshold_db,
        a.max_channels as usize,
    )?;
    let run = Arc::new(AtomicBool::new(true));
    let flag = run.clone();
    ctrlc::set_handler(move || flag.store(false, Ordering::Relaxed))?;
    let radio = HackRf::open_first()?;
    radio.start_rx(&Config {
        frequency_hz: a.center_hz,
        sample_rate_hz: a.sample_rate,
        lna_db: 16,
        vga_db: 16,
        ..Config::rx_default()
    })?;
    let (tx, rx) = sync_channel::<(u64, Vec<u8>)>(8);
    let worker = thread::spawn(move || -> Result<()> {
        let mut expected = 0;
        for (offset, block) in rx {
            if offset != expected {
                // A missing block breaks phase continuity. Start new recordings after the gap.
                log::warn!("lost {} IQ samples", (offset - expected) / 2);
                scanner.reset()?;
            }
            expected = offset + block.len() as u64;
            scanner.push(&block)?;
        }
        scanner.reset()
    });
    let mut offset = 0;
    let acquisition = (|| -> Result<()> {
        let mut buf = vec![0; 131072];
        while run.load(Ordering::Relaxed) {
            let n = radio.read(&mut buf)?;
            ensure!(n % 2 == 0, "incomplete IQ pair");
            match tx.try_send((offset, buf[..n].to_vec())) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => break,
            }
            offset += n as u64;
        }
        Ok(())
    })();
    // Closing the queue lets the worker drain accepted blocks and finalize WAV headers.
    drop(tx);
    let stop = radio.stop();
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("DSP worker panicked"))??;
    acquisition?;
    stop?;
    Ok(())
}
