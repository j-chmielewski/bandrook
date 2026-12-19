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
