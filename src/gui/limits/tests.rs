use super::{Band, Field, Limits, Range, Settings};

#[test]
fn test_clipped_rate_grid_and_disjoint_steps() {
    let band = |minimum, maximum, step| {
        Band::clip(
            Range {
                minimum,
                maximum,
                step,
            },
            2e6,
            20e6,
            1e6,
        )
        .unwrap()
    };
    let limits = Limits {
        rates: vec![band(1.9e6, 2.5e6, 2e5), band(8e6, 8e6, 0.)],
        ..Default::default()
    };
    let mut s = Settings {
        rate: 2_000_000,
        agc: true,
        ..Default::default()
    };
    assert!(!limits.valid(Field::Rate, s));
    limits.adapt(&mut s).unwrap();
    assert_eq!(s.rate, 2_100_000);
    assert!(!s.agc);
    s.rate = 2_500_000;
    assert_eq!(limits.next(Field::Rate, s, 1.), Some(8.));
    s.rate = 8_000_000;
    assert_eq!(limits.next(Field::Rate, s, -1.), Some(2.5));
}
