use super::*;

fn write_signal(path: &Path, frames: usize, sweep: bool) -> Result<()> {
    let mut wav = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for i in 0..frames * FRAME {
        let t = i as f64 / RATE as f64;
        let frequency = if sweep { 500. + 2000. * t } else { 500. };
        wav.write_sample((10000. * (TAU * frequency * t).sin()) as i16)?;
    }
    wav.finalize()?;
    Ok(())
}

#[test]
fn test_review_keeps_variable_audio_but_not_tone_or_short_burst() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = dir.path().join("all");
    fs::create_dir(&all)?;
    write_signal(&all.join("1-150000000Hz-1.wav"), 32, false)?;
    write_signal(&all.join("2-150000000Hz-2.wav"), 32, true)?;
    write_signal(&all.join("3-150000000Hz-3.wav"), 3, true)?;
    review(dir.path())?;
    let playlist = dir.path().join("speech.m3u");
    let expected = "#EXTM3U\nspeech/2-150000000Hz-2.wav\n";
    assert_eq!(fs::read_to_string(&playlist)?, expected);
    assert_eq!(
        dir.path()
            .join("speech/2-150000000Hz-2.wav")
            .canonicalize()?,
        all.join("2-150000000Hz-2.wav").canonicalize()?
    );
    assert!(review(dir.path()).is_err());
    assert_eq!(fs::read_to_string(playlist)?, expected);
    assert_eq!(all.read_dir()?.count(), 3);
    Ok(())
}

#[test]
fn test_review_excludes_four_repeats_but_keeps_three() -> Result<()> {
    for copies in [3, 4] {
        let dir = tempfile::tempdir()?;
        for id in 1..=copies {
            write_signal(
                &dir.path().join(format!("1-150000000Hz-{id}.wav")),
                32,
                true,
            )?;
        }
        review(dir.path())?;
        assert_eq!(
            dir.path().join("speech").read_dir()?.count(),
            if copies == 3 { 3 } else { 0 }
        );
    }
    Ok(())
}

#[test]
fn test_invalid_input_does_not_publish_partial_results() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("1-150000000Hz-1.wav"), b"broken")?;
    assert!(review(dir.path()).is_err());
    assert!(!dir.path().join("speech").exists());
    assert!(!dir.path().join("speech.m3u").exists());
    Ok(())
}

#[test]
fn test_worker_publishes_before_shutdown_and_retracts_four_repeats() -> Result<()> {
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let all = dir.join("all");
    fs::create_dir(&all)?;
    let (tx, rx) = std::sync::mpsc::sync_channel(4);
    let (send, events) = std::sync::mpsc::channel();
    let worker = start(dir, rx, Some(send))?;
    let playlist = dir.join("speech.m3u");
    for (index, id) in [3, 1, 2, 4].into_iter().enumerate() {
        let path = all.join(format!("{id}-150000000Hz-{id}.wav"));
        write_signal(&path, 32, true)?;
        tx.send(path.clone())?;
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5))?,
            Event::Classifying
        ));
        let Event::Ranked {
            path: ranked,
            selected,
            mut withdrawn,
        } = events.recv_timeout(Duration::from_secs(5))?
        else {
            panic!("missing ranking result")
        };
        assert_eq!(ranked, path);
        assert_eq!(selected, index < 3);
        withdrawn.sort();
        if index == 3 {
            assert_eq!(
                withdrawn,
                [1, 2, 3].map(|i| format!("{i}-150000000Hz-{i}.wav"))
            );
        } else {
            assert!(withdrawn.is_empty());
        }

        // Observe each snapshot while the sender is still open. Closing it here
        // would let the final archive pass mask a missed live notification.
        let deadline = Instant::now() + Duration::from_secs(5);
        let expected = (index + 1) % 4;
        loop {
            let list = fs::read_to_string(&playlist)?;
            let names: Vec<_> = list.lines().skip(1).collect();
            if names.len() == expected && dir.join("speech").read_dir()?.count() == expected {
                assert!(names.is_sorted());
                assert!(names.iter().all(|n| dir.join(n).is_file()));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "live playlist did not update: {list}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
    drop(tx);
    worker.join().unwrap()?;
    assert_eq!(all.read_dir()?.count(), 4);
    Ok(())
}

#[test]
fn test_shutdown_recovers_missing_notifications_without_double_counting() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let all = dir.join("all");
    fs::create_dir(&all)?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    for id in 1..=3 {
        let path = all.join(format!("{id}-150000000Hz-{id}.wav"));
        write_signal(&path, 32, true)?;
        assert_eq!(tx.try_send(path).is_ok(), id == 1);
    }
    drop(tx);
    start(dir, rx, None)?.join().unwrap()?;
    assert_eq!(dir.join("speech").read_dir()?.count(), 3);
    Ok(())
}
