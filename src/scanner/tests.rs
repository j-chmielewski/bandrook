use super::*;

#[test]
fn test_simultaneous_nfm_tones() -> Result<()> {
    verify_pair(
        [(-125000., 1000., 900.), (250000., 2000., 1800.)],
        false,
        [40., 40.],
    )
}

#[test]
fn test_adjacent_nfm_channels_keep_their_own_tones() -> Result<()> {
    for amplitudes in [[40., 40.], [60., 20.], [20., 60.]] {
        verify_pair(
            [(125000., 1000., 2500.), (137500., 2000., 2500.)],
            true,
            amplitudes,
        )?;
    }
    Ok(())
}

fn verify_pair(
    signals: [(f64, f64, f64); 2],
    check_center: bool,
    amplitudes: [f32; 2],
) -> Result<()> {
    let folder = tempfile::tempdir()?;
    let dir = folder.path().to_path_buf();
    let fs = 2_000_000;
    let mut scan = Scanner::new(100_000_000, fs, dir.clone(), 15., 4)?;
    let mut bytes = Vec::new();
    let mut rng = 7u32;
    let mut noise = || {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        (rng >> 24) as f32 / 32. - 4.
    };
    for i in 0..fs / 8 {
        let t = i as f64 / fs as f64;
        let mut z = C::new(noise(), noise());
        for ((off, tone, deviation), amplitude) in signals.into_iter().zip(amplitudes) {
            let tau = std::f64::consts::TAU;
            let phase = tau * off * t + deviation / tone * (tau * tone * t).sin();
            z += C::from_polar(amplitude, (phase % tau) as f32);
        }
        bytes.extend([z.re as i8 as u8, z.im as i8 as u8]);
    }
    for b in bytes.chunks(8192) {
        scan.push(b, crate::iq::Iq::Cs8)?;
    }
    scan.reset()?;
    let paths = fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(paths.len(), 2);
    let mut found = vec![];
    for p in paths {
        let mut r = hound::WavReader::open(p.path())?;
        let rate = r.spec().sample_rate as f32;
        let audio = r.samples::<i16>().collect::<hound::Result<Vec<_>>>()?;
        let strength = |hz: f32| {
            audio
                .iter()
                .skip(256)
                .enumerate()
                .map(|(i, &a)| C::from_polar(a as f32, 2. * PI * hz * i as f32 / rate))
                .sum::<C>()
                .norm()
        };
        let (a, b) = (strength(1000.), strength(2000.));
        assert!(a.max(b) > 10f32.powf(14. / 20.) * a.min(b));
        if check_center {
            let name = p.file_name();
            let hz: i64 = name
                .to_str()
                .unwrap()
                .split('-')
                .nth(1)
                .unwrap()
                .trim_end_matches("Hz")
                .parse()?;
            let expected = 100_000_000 + signals[usize::from(b > a)].0 as i64;
            assert!(hz.abs_diff(expected) <= 977, "{hz} instead of {expected}");
        }
        found.push(a > b);
    }
    found.sort();
    assert_eq!(found, [false, true]);

    Ok(())
}

#[test]
fn test_stronger_sideband_does_not_shift_the_recorded_carrier() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let mut scan = Scanner::new(100_000_000, 2_000_000, folder.path().into(), 15., 4)?;

    // A deviation of 2.5 kHz nearly nulls the carrier for a 1 kHz tone.
    let mut bytes = Vec::new();
    for i in 0..125_000 {
        let angle = std::f64::consts::TAU * i as f64 / 2_000_000.;
        let phase = 125_000. * angle + 2.5 * (1000. * angle).sin();
        bytes.extend([
            (60. * phase.cos()).round() as i8 as u8,
            (60. * phase.sin()).round() as i8 as u8,
        ]);
    }
    scan.push(&bytes, crate::iq::Iq::Cs8)?;
    scan.reset()?;
    assert!(fs::read_dir(folder.path())?.any(|file| {
        file.unwrap()
            .file_name()
            .to_string_lossy()
            .contains("-100125000Hz-")
    }));
    Ok(())
}

#[test]
fn test_display_preserves_shifted_peak_without_waiting_for_renderer() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let mut scan = Scanner::new(145_000_000, 10_000_000, folder.path().into(), 12., 1)?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    scan.spectrum = Some(tx);

    // A quarter turn per sample places the tone 2.5 MHz above DC.
    let iq = [8, 0, 0, 8, 248, 0, 0, 248].repeat(125_000);
    scan.push(&iq, crate::iq::Iq::Cs8)?;
    assert!(scan.frame >= 2 * scan.period);
    let frame = rx.try_recv()?;
    assert_eq!(frame.millis, 20);
    assert_eq!(frame.levels.len(), 2048);
    assert!((frame.levels[1536] - 0.949).abs() < 0.002);
    assert!(frame.levels[..1535].iter().all(|v| *v < 0.01));
    assert!(
        frame
            .markers
            .iter()
            .any(|offset| (*offset - 0.75).abs() < 0.001)
    );
    assert!(rx.try_recv().is_err());
    scan.reset()
}
