use super::*;

#[test]
fn test_timeout_retries_short_read_but_stop_and_overflow_end_stream() -> Result<()> {
    let run = AtomicBool::new(true);
    let error = |code| {
        Err(soapysdr::Error {
            code,
            message: "test".into(),
        })
    };
    let mut next = [error(ErrorCode::Timeout), Ok(7)].into_iter();
    assert_eq!(read_until_ready(&run, 64, || next.next().unwrap())?, 7);
    assert!(read_until_ready(&run, 64, || error(ErrorCode::Overflow)).is_err());
    assert_eq!(
        read_until_ready(&run, 64, || {
            assert!(run.swap(false, Ordering::Relaxed));
            error(ErrorCode::Timeout)
        })?,
        0
    );
    Ok(())
}

#[test]
fn test_native_preference_fallback_and_disjoint_rate_steps() -> Result<()> {
    assert_eq!(
        negotiate(Format::CS16, 2048., &[Format::CF32])?,
        Iq::Cs16(2048.)
    );
    assert_eq!(negotiate(Format::CU8, 128., &[])?, Iq::Cu8);
    assert_eq!(negotiate(Format::CS12, 2048., &[Format::CF32])?, Iq::Cf32);
    assert!(negotiate(Format::CS12, 2048., &[]).is_err());
    let rates = [
        Range {
            minimum: 2e6,
            maximum: 2.4e6,
            step: 2e5,
        },
        Range {
            minimum: 8e6,
            maximum: 8e6,
            step: 0.,
        },
    ];
    for rate in [2e6, 2.2e6, 2.4e6, 8e6] {
        assert!(accepts(&rates, rate));
    }
    for rate in [2.1e6, 3e6, f64::NAN] {
        assert!(!accepts(&rates, rate));
    }
    Ok(())
}

#[test]
fn test_selection_requires_an_unambiguous_driver() {
    let mut device = Selector {
        driver: Some("rtlsdr".into()),
        serial: Some("123".into()),
    };
    assert!(device.validate().is_ok());
    assert!(device.generic());
    for key in ["", " ", "driver=rtlsdr", "rtlsdr,serial=456"] {
        device.driver = Some(key.into());
        assert!(device.validate().is_err());
    }
}
