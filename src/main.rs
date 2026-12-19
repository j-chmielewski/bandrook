#[cfg(feature = "gui")]
mod gui;
mod iq;
mod live;
mod resample;
mod scanner;
mod session;
mod sigmf;
mod soapy;
mod speech;
use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use scanner::Scanner;
use soapy::Selector as Receiver;
use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Parser)]
#[command(about = "Scan narrowband FM or record and replay IQ.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[cfg(feature = "gui")]
    #[command(hide = true)]
    ReceiverQuery { request: String },

    /// Open the desktop receiver. Use Inspect to check the receiver before Scan.
    Gui {
        /// Replay a SigMF capture at real time and save a new session.
        #[arg(long)]
        replay: Option<PathBuf>,
        /// Use a synthetic preview without a radio or files.
        #[arg(long, conflicts_with = "replay")]
        synthetic: bool,
        /// Remember this base directory for GUI recordings (default: recordings).
        #[arg(long,conflicts_with_all=["replay","synthetic"])]
        recordings_dir: Option<PathBuf>,
        #[command(flatten)]
        receiver: Receiver,
    },

    /// Open one explicitly selected Soapy device and print RX capabilities without streaming.
    Probe {
        #[command(flatten)]
        device: soapy::Selector,
    },

    /// Rank a completed 19531 Hz WAV session without opening USB.
    Review { session: PathBuf },

    /// Scan live IQ for active narrowband channels.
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

    /// Process a local Bandrook .sigmf-meta file without opening a radio.
    Replay {
        input: PathBuf,
        #[command(flatten)]
        output: Output,
    },
}

#[derive(Args)]
struct Radio {
    #[command(flatten)]
    receiver: Receiver,
    #[command(flatten)]
    gain: soapy::Gain,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1_000_000..=6_000_000_000))]
    center_hz: u64,
    #[arg(long, default_value = "8000000", value_parser = clap::value_parser!(u32).range(2_000_000..=20_000_000))]
    sample_rate: u32,
    /// Enable the HackRF RX amplifier. Off by default.
    #[arg(long)]
    amp: bool,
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
    /// Create a new session with all/, speech/ and speech.m3u.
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
        self.receiver.validate()?;
        ensure!(
            !self.amp || !self.receiver.generic(),
            "--amp requires HackRF"
        );
        ensure!(
            self.receiver.generic() || self.gain == soapy::Gain::default(),
            "HackRF uses --lna-gain and --vga-gain"
        );
        ensure!(
            self.receiver.generic()
                || self.lna_gain.is_multiple_of(8) && self.vga_gain.is_multiple_of(2),
            "LNA and VGA gains must be multiples of 8 and 2 dB respectively"
        );
        soapy::open(self)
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
        recordings_dir,
        receiver,
    } = cli.command
    {
        if let Err(e) = receiver.validate() {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
        if (synthetic || replay.is_some()) && receiver != Receiver::default() {
            eprintln!("A live receiver cannot be combined with replay or simulation");
            return ExitCode::FAILURE;
        }
        #[cfg(feature = "gui")]
        {
            env_logger::Builder::from_env(
                env_logger::Env::default().default_filter_or("warn,bandrook=info"),
            )
            .init();
            return gui::run(replay, synthetic, receiver, recordings_dir);
        }
        #[cfg(not(feature = "gui"))]
        {
            let _ = (replay, synthetic, receiver, recordings_dir);
            eprintln!("Build with --features gui or run bandrook-gui in devenv.");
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
        #[cfg(feature = "gui")]
        Command::ReceiverQuery { request } => gui::query(&request),
        Command::Gui { .. } => {
            unreachable!("GUI runs on the main thread without the radio dispatcher")
        }
        Command::Scan { radio, output } => live_session(radio, output, &running),
        Command::Probe { device } => {
            session::logger().init();
            soapy::probe(device)
        }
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
    session::run(output, |out| {
        live::scan(radio, out, running, None)
            .map(|_| ())
            .context("Live scan failed")
    })
}
