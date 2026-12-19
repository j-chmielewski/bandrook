use super::*;
use crate::session;
use std::sync::mpsc::channel;

struct Fake<'a> {
    block: Vec<u8>,
    left: usize,
    stop: Option<&'a AtomicBool>,
}

impl Input for Fake<'_> {
    fn read(&mut self, _: usize, _: &AtomicBool) -> Result<&[u8]> {
        ensure!(self.left > 0, "mock disconnect");
        self.left -= 1;
        if self.left == 0
            && let Some(stop) = self.stop
        {
            stop.store(false, Ordering::Relaxed);
        }
        Ok(&self.block)
    }
}

fn tone() -> Vec<u8> {
    [8, 0, 0, 8, 248, 0, 0, 248].repeat(BLOCK / 8)
}

#[test]
fn test_cancellation_before_open_and_unavailable_device_do_not_start_dsp() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for enabled in [false, true] {
        let (radio, mut out) = fixture();
        out.output_dir = Some(tmp.path().to_owned());
        let result = receive::<Fake>(&radio, out, &AtomicBool::new(enabled), None, || {
            assert!(enabled, "opened after cancellation");
            anyhow::bail!("mock unavailable")
        });
        if enabled {
            assert_eq!(result.unwrap_err().to_string(), "mock unavailable");
        } else {
            assert_eq!(result?, 0);
        }
    }
    assert_eq!(tmp.path().read_dir()?.count(), 0);
    Ok(())
}

#[test]
fn test_live_disconnect_and_repeat_stop_drain_audio_and_ranker() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for (run, disconnect) in [true, false, false].into_iter().enumerate() {
        let running = AtomicBool::new(true);
        let (radio, mut out) = fixture();
        let dir = tmp.path().join(run.to_string());
        out.output_dir = Some(dir.clone());
        let (send, events) = channel();
        out.events = Some(send);
        let (display, frames) = sync_channel(1);
        let result = session::archive(out, None, |out| {
            let samples = receive(&radio, out, &running, Some(display), || {
                Ok(Fake {
                    block: tone(),
                    left: 8,
                    stop: (!disconnect).then_some(&running),
                })
            })?;
            assert_eq!(samples, 4 * BLOCK as u64);
            Ok(())
        });
        if disconnect {
            assert_eq!(result.unwrap_err().to_string(), "mock disconnect");
        } else {
            result?;
        }
        assert_eq!(frames.try_recv()?.millis, 20);
        let events = events.try_iter().collect::<Vec<_>>();
        assert!(matches!(
            events.as_slice(),
            [
                Event::Opened,
                Event::Saved { .. },
                Event::Classifying,
                Event::Ranked { .. }
            ]
        ));
        let Event::Saved {
            path, hz, seconds, ..
        } = &events[1]
        else {
            unreachable!()
        };
        assert_eq!(*hz, 147_500_000);
        let wav = hound::WavReader::open(path)?;
        assert!(wav.duration() > 0);
        assert_eq!(*seconds, wav.duration() as f32 / 19531.);
        assert!(dir.join("speech.m3u").is_file());
    }
    Ok(())
}

#[test]
fn test_trailing_overflow_counts_iq_pairs_even_without_next_block() -> Result<()> {
    let running = AtomicBool::new(true);
    let mut input = Fake {
        block: vec![0; 128],
        left: 3,
        stop: Some(&running),
    };
    let (tx, _rx) = sync_channel(1);
    let (send, events) = channel();
    assert_eq!(acquire(&mut input, &running, &tx, &Some(send))?, 192);
    assert!(matches!(events.try_recv()?, Event::LostSamples(64)));
    assert!(matches!(events.try_recv()?, Event::LostSamples(128)));
    Ok(())
}

#[test]
fn test_gap_splits_wav_without_rewinding_spectrum_or_recording_time() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut scanner = Scanner::new(145_000_000, 10_000_000, tmp.path().into(), 12., 1)?;
    let (tx, rx) = sync_channel(8);
    scanner.spectrum = Some(tx);
    let (send, events) = channel();
    scanner.events = Some(send);
    process(
        &mut scanner,
        Iq::Cs8,
        [(0, tone().repeat(4)), (20_000_000, tone().repeat(4))],
    )?;
    let starts = events
        .try_iter()
        .filter_map(|e| {
            if let Event::Saved { start_ms, .. } = e {
                Some(start_ms)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(starts, [0, 2000]);
    assert_eq!(rx.try_recv()?.millis, 20);
    assert_eq!(rx.try_recv()?.millis, 2020);
    Ok(())
}

fn fixture() -> (Radio, Output) {
    (
        Radio {
            receiver: Default::default(),
            gain: Default::default(),
            amp: false,
            center_hz: 145_000_000,
            sample_rate: 10_000_000,
            lna_gain: 24,
            vga_gain: 24,
        },
        Output {
            output_dir: None,
            threshold_db: 12.,
            max_channels: 16,
            speech: true,
            events: None,
            completed: None,
        },
    )
}
