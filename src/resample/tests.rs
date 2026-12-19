use super::*;

#[test]
fn test_filter_rejects_aliases_preserves_squelch_and_flushes_whole_hops() -> hound::Result<()> {
    let mut converter = Plan::new(8_000_000, 8192).channel();
    let mut out = vec![];
    let mut write = |v| {
        out.push(v);
        Ok(())
    };
    for i in 0..512 {
        let hop = if (128..256).contains(&i) {
            [0; 16]
        } else {
            std::array::from_fn(|j| {
                (16000. * (2. * PI * 12000. * (16 * i + j) as f64 / 31250.).sin()).round() as i16
            })
        };
        converter.push(hop, &mut write)?;
    }
    converter.drain(true, write)?;
    assert_eq!(out.len(), 8192 * RATE as usize / 31250 / 16 * 16);
    assert!(out[100..1150].iter().all(|v| v.abs() <= 16));
    assert!(out[1280..2559].iter().all(|v| *v == 0));
    Ok(())
}
