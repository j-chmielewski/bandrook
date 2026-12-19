//! A speech session owns a fresh archive and ranks it only after all WAVs close.
use crate::{Output, speech};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{self, Write},
};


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

pub fn run(mut output: Output, receive: impl FnOnce(Output) -> Result<()>) -> Result<()> {
    let mut logger = logger();
    if !output.speech {
        logger.init();
        return receive(output);
    }
    let dir = output
        .output_dir
        .take()
        .context("--speech requires --output-dir")?;
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    // Never mix different runs. A failed or interrupted run keeps its original WAVs.
    fs::create_dir(&dir).with_context(|| format!("creating new session {}", dir.display()))?;
    let log = File::create_new(dir.join("scan.log"))?;
    logger
        .target(env_logger::Target::Pipe(Box::new(Tee(log))))
        .init();
    log::info!("Starting speech session: dir={}", dir.display());
    output.output_dir = Some(dir.join("all"));
    receive(output)?;
    speech::review(&dir).with_context(|| format!("ranking {}", dir.display()))
}

pub fn check_rate(rate: u32) -> Result<()> {
    ensure!(
        rate == 10_000_000,
        "speech v2 requires --sample-rate 10000000"
    );
    Ok(())
}
