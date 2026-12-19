use super::*;

#[test]
fn test_short_clip_padding_rate_and_stereo_preserve_first_and_last_samples() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("short.wav");
    for rate in [44100, 48000] {
        let lead = rate * 3 / 10;
        let tail = rate / 2;
        for n in [1, 237, 19531] {
            let mut wav = hound::WavWriter::create(
                &path,
                hound::WavSpec {
                    channels: 1,
                    sample_rate: 19531,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )?;
            for i in 0..n {
                wav.write_sample((1000 + i) as i16)?;
            }
            wav.finalize()?;
            let mut out = vec![];
            render(&path, rate, |b, _, _| {
                for [l, r] in b.as_chunks::<2>().0 {
                    assert_eq!(l, r);
                    out.push(*l);
                }
                Ok(true)
            })?;
            let content = &out[lead as usize..out.len() - tail as usize];
            assert_eq!(
                content.len(),
                (n as f64 * rate as f64 / 19531.).ceil() as usize
            );
            assert_eq!(content[0], 1000);
            assert_eq!(content.last().copied(), Some((999 + n) as i16));
            assert_eq!(
                out.iter().filter(|x| **x == 0).count(),
                (lead + tail) as usize
            );
        }
    }
    Ok(())
}

#[test]
fn test_withdrawal_keeps_original_and_stale_completion_cannot_stop_next_track() -> Result<()> {
    use crate::{
        prototype::transmissions::{Activity, Class},
        session::Event,
    };
    let (tx, rx) = mpsc::channel();
    let mut player = Player {
        worker: Some(tx),
        active: None,
        error: None,
    };
    let mut activity = Activity::default();
    let mut clips = vec![];
    let path = PathBuf::from("all/1.wav");
    activity.apply(&mut clips, Event::Opened);
    activity.apply(
        &mut clips,
        Event::Saved {
            path: path.clone(),
            id: 1,
            hz: 150_000_000,
            start_ms: 0,
            seconds: 0.4,
        },
    );
    activity.apply(
        &mut clips,
        Event::Ranked {
            path: path.clone(),
            selected: true,
            withdrawn: vec![],
        },
    );
    player.toggle(1, clips[0].path.as_ref().unwrap());
    let first = rx.recv()?;
    activity.apply(
        &mut clips,
        Event::Ranked {
            path: "all/4.wav".into(),
            selected: false,
            withdrawn: vec!["1.wav".into()],
        },
    );
    assert_eq!(clips[0].class, Class::Withdrawn);
    assert_eq!(first.track.path, path);
    assert!(!first.track.cancelled.load(Ordering::Relaxed));
    assert_eq!(player.id(), Some(1));
    player.toggle(2, Path::new("all/2.wav"));
    let second = rx.recv()?;
    assert!(first.track.cancelled.load(Ordering::Relaxed));
    assert!(first.done.send(Ok(())).is_err());
    player.poll();
    assert_eq!(player.id(), Some(2));
    player.toggle(2, Path::new("all/2.wav"));
    assert!(second.track.cancelled.load(Ordering::Relaxed));
    assert_eq!(player.id(), None);
    Ok(())
}
