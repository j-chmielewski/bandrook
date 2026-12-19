mod live;
#[cfg(feature = "gui")]
mod prototype;
mod scanner;
mod session;
mod sigmf;
#[cfg(feature = "soapy")]
mod soapy;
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
    },
};

#[derive(Parser)]
#[command(about = "Scan narrowband FM or record and replay HackRF IQ.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Open the desktop receiver. Only Scan in HackRF mode opens USB.
    Gui {
        /// Replay a 10 MS/s ci8 capture at real time and save a new session.
        #[arg(long)]
        replay: Option<PathBuf>,
        /// Use a synthetic preview without a radio or files.
        #[arg(long, conflicts_with = "replay")]
        synthetic: bool,
        /// Hardware backend for live reception only.
        #[arg(long,value_enum,default_value_t=Backend::Native,conflicts_with_all=["synthetic","replay"])]
        backend: Backend,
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
#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
enum Backend {
    Native,
    #[cfg(feature = "soapy")]
    Soapy,
}
#[derive(Args)]
struct Radio {
    #[arg(long,value_enum,default_value_t=Backend::Native)]
    backend: Backend,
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
    fn start(&self) -> Result<Box<dyn live::Input>> {
        ensure!(
            self.lna_gain.is_multiple_of(8) && self.vga_gain.is_multiple_of(2),
            "LNA and VGA gains must be multiples of 8 and 2 dB respectively"
        );
        #[cfg(feature = "soapy")]
        if self.backend == Backend::Soapy {
            return soapy::open(self);
        }
        log::debug!(
            "Opening {:?} HackRF: center_hz={} sample_rate={}",
            self.backend,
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
        Ok(Box::new(stream))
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
    #[cfg(feature = "gui")]
    if args.len() == 1 {
        args.push("gui".into());
    }
    let cli = Cli::parse_from(args);
    if let Command::Gui {
        replay,
        synthetic,
        backend,
    } = cli.command
    {
        #[cfg(feature = "gui")]
        {
            env_logger::Builder::from_env(
                env_logger::Env::default().default_filter_or("warn,omniband=info"),
            )
            .init();
            return prototype::run(replay, synthetic, backend);
        }
        #[cfg(not(feature = "gui"))]
        {
            let _ = (replay, synthetic, backend);
            eprintln!("Build with --features gui or run omniband-gui in devenv.");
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
        live::scan(radio, out, running, None)
            .map(|_| ())
            .context("Live scan failed")
    })
}
