use super::*;

fn settings() -> Radio {
    Radio {
        receiver: Default::default(),
        gain: Default::default(),
        amp: false,
        center_hz: 147_000_000,
        sample_rate: 2_000_000,
        lna_gain: 8,
        vga_gain: 8,
    }
}

struct Fixture(Iq, usize);

impl crate::live::Input for Fixture {
    fn format(&self) -> Iq {
        self.0
    }

    fn read(&mut self, limit: usize, _: &AtomicBool) -> Result<&[u8]> {
        ensure!(self.1 > 0, "USB disconnected");
        self.1 -= 1;
        Ok(&[0; 50000][..limit.min(50000)])
    }
}

static RUN: AtomicBool = AtomicBool::new(true);

#[test]
fn test_native_formats_preserve_scale_and_sample_clock() -> Result<()> {
    for format in [Iq::Cu8, Iq::Cs16(2048.), Iq::Cf32] {
        let dir = tempfile::tempdir()?;
        let base = dir.path().join("native");
        let radio = settings();
        save(&radio, 1, &base, &RUN, || {
            Ok(Box::new(Fixture(format, 1000)))
        })?;
        let input = Replay::open(&base.with_extension("sigmf-meta"))?;
        assert_eq!(input.format, format);
        assert_eq!(input.samples(), 2_000_000);
    }
    Ok(())
}

#[test]
fn test_short_reads_preserve_sample_count_and_replay_without_radio() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("case");
    save(&settings(), 1, &base, &RUN, || {
        Ok(Box::new(Fixture(Iq::Cs8, 1000)))
    })?;
    let data = base.with_extension("sigmf-data");
    let meta = base.with_extension("sigmf-meta");
    assert_eq!(fs::metadata(&data)?.len(), 4000000);
    let output = || Output {
        speech: false,
        events: None,
        completed: None,
        output_dir: Some(dir.path().join("audio")),
        threshold_db: 12.,
        max_channels: 1,
    };
    replay(&meta, output(), &AtomicBool::new(true))?;
    assert!(fs::read_dir(dir.path().join("audio"))?.next().is_none());
    assert!(
        save(&settings(), 1, &base, &RUN, || panic!(
            "would overwrite capture"
        ))
        .is_err()
    );
    File::options().write(true).open(data)?.set_len(3999998)?;
    assert!(replay(&meta, output(), &AtomicBool::new(true)).is_err());
    Ok(())
}

#[test]
fn test_usb_error_leaves_no_partial_capture() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let result = save(&settings(), 1, &dir.path().join("fail"), &RUN, || {
        Ok(Box::new(Fixture(Iq::Cs8, 1)))
    });
    assert!(result.unwrap_err().to_string().contains("USB disconnected"));
    assert!(fs::read_dir(dir.path())?.next().is_none());
    Ok(())
}

#[test]
fn test_excessive_space_request_is_rejected_without_writing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    assert!(check_space(dir.path(), 1 << 60).is_err());
    assert!(fs::read_dir(dir.path())?.next().is_none());
    Ok(())
}

#[test]
fn test_legacy_replay_preserves_native_scale_and_rejects_truncation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let meta = tmp.path().join("legacy.sigmf-meta");
    let data = meta.with_extension("sigmf-data");
    fs::write(
        &meta,
        serde_json::to_vec(&serde_json::json!({
            "global": {"core:datatype": "ci16_le", "core:sample_rate": 2_000_000,
                "omniband:full_scale": 2048, "omniband:sample_count": 2},
            "captures": [{"core:sample_start": 0, "core:frequency": 145_000_000}]
        }))?,
    )?;
    fs::write(&data, [0; 8])?;
    assert_eq!(Replay::open(&meta)?.format, Iq::Cs16(2048.));
    fs::write(data, [0; 4])?;
    assert!(Replay::open(&meta).is_err());
    Ok(())
}
