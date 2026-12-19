//! A speech session owns a fresh archive and ranks each finalized WAV in the background.
use crate::{Output, speech};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
};

// Only sparse recording transitions use this channel. IQ and display frames have
// separate bounded transports and never accumulate here while the window sleeps.
pub type Events = Option<std::sync::mpsc::Sender<Event>>;
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub enum Event {
    LostSamples(u64),
    Opened,
    Saved {
        path: PathBuf,
        id: u64,
        hz: i64,
        start_ms: u64,
        seconds: f32,
    },
    Classifying,
    Ranked {
        path: PathBuf,
        selected: bool,
        withdrawn: Vec<String>,
    },
    RankingFailed,
}


struct Tee(File);
impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_all(buf)?;
        io::stderr().write_all(buf)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub fn logger() -> env_logger::Builder {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
}

pub fn run(output: Output, receive: impl FnOnce(Output) -> Result<()>) -> Result<()> {
    let mut logger = logger();
    if !output.speech {
        logger.init();
        return receive(output);
    }
    archive(output, Some(logger), receive)
}

// The GUI initializes logging once, before the first of potentially many sessions.
pub fn archive(
    mut output: Output,
    logger: Option<env_logger::Builder>,
    receive: impl FnOnce(Output) -> Result<()>,
) -> Result<()> {
    let dir = output
        .output_dir
        .take()
        .context("--speech requires --output-dir")?;
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    // Never mix different runs. A failed or interrupted run keeps its original WAVs.
    fs::create_dir(&dir).with_context(|| format!("creating new session {}", dir.display()))?;
    if let Some(mut logger) = logger {
        let log = File::create_new(dir.join("scan.log"))?;
        logger
            .target(env_logger::Target::Pipe(Box::new(Tee(log))))
            .init();
    }
    log::info!("Starting speech session: dir={}", dir.display());
    let archive = dir.join("all");
    fs::create_dir(&archive)?;
    output.output_dir = Some(archive);
    let (tx, rx) = std::sync::mpsc::sync_channel(64);
    output.completed = Some(tx);
    let worker = speech::start(&dir, rx, output.events.clone())?;
    // Dropping the scanner closes the only sender. Drain and join even on USB errors.
    let result = receive(output);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("speech worker panicked"))?
        .with_context(|| format!("ranking {}", dir.display()))?;
    result
}

pub fn check_rate(rate: u32) -> Result<()> {
    ensure!(
        rate == 10_000_000,
        "speech v2 requires --sample-rate 10000000"
    );
    Ok(())
}
