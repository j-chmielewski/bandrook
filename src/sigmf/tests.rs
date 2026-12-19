use super::*;
fn settings() -> Radio {
    Radio {
        backend: crate::Backend::Native,
        center_hz: 147_000_000,
        sample_rate: 2_000_000,
        lna_gain: 8,
        vga_gain: 8,
    }
}
#[test]
fn test_short_reads_preserve_sample_count_and_replay_without_radio() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("case");
    save(&settings(), 1, &base, |dest| {
        dest.fill(0);
        Ok(dest.len().min(50000))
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
    assert!(save(&settings(), 1, &base, |_| panic!("would overwrite capture")).is_err());
    File::options().write(true).open(data)?.set_len(3999998)?;
    assert!(replay(&meta, output(), &AtomicBool::new(true)).is_err());
    Ok(())
}
#[test]
fn test_usb_error_leaves_no_partial_capture() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut first = true;
    let result = save(&settings(), 1, &dir.path().join("fail"), |dest| {
        ensure!(first, "USB disconnected");
        first = false;
        Ok(dest.len())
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
