use super::*;
#[test]
fn test_simultaneous_nfm_tones() -> Result<()> {
    let dir = std::env::temp_dir().join(format!(
        "hackrf-test-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let fs = 2_000_000;
    let mut scan = Scanner::new(100_000_000, fs, dir.clone(), 15., 2)?;
    let mut bytes = Vec::new();
    let mut rng = 7u32;
    let mut noise = || {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        (rng >> 24) as f32 / 32. - 4.
    };
    for i in 0..fs / 8 {
        let t = i as f64 / fs as f64;
        let mut z = C::new(noise(), noise());
        for (off, tone) in [(-125000., 1000.), (250000., 2000.)] {
            let tau = std::f64::consts::TAU;
            let phase = tau * off * t + 0.9 * (tau * tone * t).sin();
            z += C::from_polar(40., phase as f32);
        }
        bytes.extend([z.re as i8 as u8, z.im as i8 as u8]);
    }
    for b in bytes.chunks(8192) {
        scan.push(b)?;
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
        assert!(a.max(b) > 5. * a.min(b));
        found.push(a > b);
    }
    found.sort();
    assert_eq!(found, [false, true]);
    fs::remove_dir_all(dir)?;
    Ok(())
}
