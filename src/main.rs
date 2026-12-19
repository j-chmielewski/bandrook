#[cfg(feature = "gui")]
mod prototype;
mod scanner;
mod session;
mod sigmf;
mod speech;
use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use scanner::Scanner;
use seify_hackrfone::{Config, HackRf};
use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{TrySendError, sync_channel},
    },
    thread,
};

#[derive(Parser)]
#[command(about = "Scan narrowband FM or record and replay HackRF IQ.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Open the synthetic preview or replay SigMF without USB.
    Gui {
        /// Replay a 10 MS/s ci8 capture at real time and save a new session.
        #[arg(long)]
        replay: Option<PathBuf>,
    },
    /// Rank a completed 10 MS/s WAV session without opening USB.
    Review { session: PathBuf },
    /// Scan live HackRF IQ for active narrowband channels.
    Scan {
        #[command(flatten)]
        radio: Radio,
        #[command(flatten)]
        output: Output,
    },
    /// Save a bounded recording as a SigMF pair. Supply a path without a suffix.
    Capture {
        #[command(flatten)]
        radio: Radio,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=60))]
        duration: u32,
        #[arg(long)]
        output: PathBuf,
    },
    /// Process a local Omniband .sigmf-meta file without opening a radio.
    Replay {
        input: PathBuf,
        #[command(flatten)]
        output: Output,
    },
}
#[derive(Args)]
struct Radio {
    #[arg(long, value_parser = clap::value_parser!(u64).range(1_000_000..=6_000_000_000))]
    center_hz: u64,
    #[arg(long, default_value = "8000000", value_parser = clap::value_parser!(u32).range(2_000_000..=20_000_000))]
    sample_rate: u32,
    /// IF gain in dB, in steps of 8.
    #[arg(long, default_value = "16", value_parser = clap::value_parser!(u16).range(0..=40))]
    lna_gain: u16,
    /// Baseband gain in dB, in steps of 2.
    #[arg(long, default_value = "16", value_parser = clap::value_parser!(u16).range(0..=62))]
    vga_gain: u16,
}
#[derive(Args)]
struct Output {
    #[arg(skip)]
    events: session::Events,
    #[arg(skip)]
    completed: Option<std::sync::mpsc::SyncSender<PathBuf>>,
    /// Create a new session with all/, speech/ and speech.m3u (10 MS/s only).
    #[arg(long, requires = "output_dir")]
    speech: bool,
    /// WAV destination. Defaults to recordings/live for scan or recordings/replay for replay.
    #[arg(long)]
    output_dir: Option<PathBuf>,
    /// Peak power above local noise floor in dB.
    #[arg(long, default_value = "12")]
    threshold_db: f32,
    #[arg(long, default_value = "4", value_parser = clap::value_parser!(u32).range(1..=32))]
    max_channels: u32,
}
impl Output {
    fn scanner(self, center: u64, rate: u32, default_dir: &str) -> Result<Scanner> {
        if self.speech {
            session::check_rate(rate)?;
        }
        ensure!(
            self.threshold_db.is_finite() && self.threshold_db > 0.,
            "threshold must be positive"
        );
        let dir = self
            .output_dir
            .unwrap_or_else(|| PathBuf::from(default_dir));
        std::fs::create_dir_all(&dir)?;
        sigmf::check_space(&dir, 0)?;
        let mut scanner = Scanner::new(
            center,
            rate,
            dir,
            self.threshold_db,
            self.max_channels as usize,
        )?;
        scanner.completed = self.completed;
        scanner.events = self.events;
        Ok(scanner)
    }
}
const BLOCK: usize = 131072;
impl Radio {
    fn start(&self) -> Result<seify_hackrfone::RxStream> {
        ensure!(
            self.lna_gain.is_multiple_of(8) && self.vga_gain.is_multiple_of(2),
            "LNA and VGA gains must be multiples of 8 and 2 dB respectively"
        );
        log::debug!(
            "Opening HackRF: center_hz={} sample_rate={}",
            self.center_hz,
            self.sample_rate
        );
        let radio = Arc::new(HackRf::open_first()?);
        radio.start_rx(&Config {
            frequency_hz: self.center_hz,
            sample_rate_hz: self.sample_rate,
            lna_db: self.lna_gain,
            vga_db: self.vga_gain,
            ..Config::rx_default()
        })?;
        // Keep multiple USB transfers pending while processing the last completion.
        let stream = radio.start_rx_stream(BLOCK)?;
        log::info!(
            "Receiving HackRF: center_hz={} sample_rate={}",
            self.center_hz,
            self.sample_rate
        );
        Ok(stream)
    }
}
fn main() -> ExitCode {
    // Preserve the original live CLI when tuning flags precede any subcommand.
    let mut args: Vec<_> = std::env::args_os().collect();
    if args
        .get(1)
        .is_some_and(|s| s.to_string_lossy().starts_with("--") && s != "--help")
    {
        args.insert(1, "scan".into());
    }
    let cli = Cli::parse_from(args);
    if let Command::Gui { replay } = cli.command {
        #[cfg(feature = "gui")]
        {
            env_logger::Builder::from_env(
                env_logger::Env::default().default_filter_or("warn,omniband=info"),
            )
            .init();
            return prototype::run(replay);
        }
        #[cfg(not(feature = "gui"))]
        {
            let _ = replay;
            eprintln!("Build with --features gui or run gui-prototype in devenv.");
            return ExitCode::FAILURE;
        }
    }
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if log::log_enabled!(log::Level::Error) {
                log::error!("{e:#}");
            } else {
                eprintln!("{e:#}");
            }
            ExitCode::FAILURE
        }
    }
}
fn run(command: Command) -> Result<()> {
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    ctrlc::set_handler(move || flag.store(false, Ordering::Relaxed))?;
    match command {
        Command::Gui { .. } => {
            unreachable!("GUI runs on the main thread without the radio dispatcher")
        }
        Command::Scan { radio, output } => live_session(radio, output, &running),
        Command::Review { session } => {
            session::logger().init();
            speech::review(&session).with_context(|| format!("ranking {}", session.display()))
        }
        Command::Capture {
            radio,
            duration,
            output,
        } => {
            session::logger().init();
            sigmf::capture(&radio, duration, &output, &running)
                .with_context(|| format!("Capture failed: {}", output.display()))
        }
        Command::Replay { input, output } => session::run(output, |out| {
            sigmf::replay(&input, out, &running)
                .with_context(|| format!("Replay failed: {}", input.display()))
        }),
    }
}
fn live_session(radio: Radio, output: Output, running: &AtomicBool) -> Result<()> {
    if output.speech {
        session::check_rate(radio.sample_rate)?;
    }
    session::run(output, |out| {
        scan(radio, out, running).context("Live scan failed")
    })
}
fn scan(radio: Radio, output: Output, running: &AtomicBool) -> Result<()> {
    log::debug!("Starting scan: center_hz={}", radio.center_hz);
    let mut scanner = output.scanner(radio.center_hz, radio.sample_rate, "recordings/live")?;
    let mut stream = radio.start()?;
    let (tx, rx) = sync_channel::<(u64, Vec<u8>)>(8);
    let worker = thread::spawn(move || -> Result<()> {
        let mut expected = 0;
        for (offset, block) in rx {
            // A missing block breaks phase continuity. Start new recordings after the gap.
            if offset != expected {
                log::warn!("Lost {} IQ samples", (offset - expected) / 2);
                scanner.reset()?;
            }
            expected = offset + block.len() as u64;
            scanner.push(&block)?;
        }
        scanner.reset()
    });
    let mut offset = 0;
    let acquisition = (|| -> Result<()> {
        while running.load(Ordering::Relaxed) {
            let b = stream.read_sync(BLOCK)?;
            ensure!(
                !b.is_empty() && b.len().is_multiple_of(2),
                "invalid IQ block"
            );
            match tx.try_send((offset, b.to_vec())) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => break,
            }
            offset += b.len() as u64;
        }
        Ok(())
    })();
    // Stop USB and close the queue before joining so the worker can finalize WAV headers.
    drop(stream);
    drop(tx);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("DSP worker panicked"))??;
    acquisition?;
    log::info!("Finished scan: center_hz={}", radio.center_hz);
    Ok(())
}
