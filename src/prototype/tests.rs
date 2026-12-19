use super::{Field, Settings, spectrum};

#[test]
fn test_gain_steps_and_invalid_edits_preserve_receiver_values() {
    let mut settings = Settings::default();
    for (field, invalid, valid) in [
        (Field::Lna, 23., 32.),
        (Field::Vga, 65., 28.),
        (Field::Threshold, 0., 9.),
        (Field::Channels, 1.5, 8.),
        (Field::Center, 6001., 150.45),
    ] {
        let previous = field.value(settings);
        assert!(field.apply(&mut settings, invalid).is_err());
        assert_eq!(field.value(settings), previous);
        field.apply(&mut settings, valid).unwrap();
        assert_eq!(field.value(settings), valid);
    }
}

#[test]
fn test_narrow_peaks_survive_a_small_window() {
    let mut bins = [0.1; 2048];
    bins[1] = 0.94;
    bins[2047] = 0.82;
    let values = spectrum::peaks(&bins, 710);
    assert_eq!(values[0], 0.94);
    assert_eq!(values[709], 0.82);
}
