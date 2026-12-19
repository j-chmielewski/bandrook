use super::{Field, Settings, spectrum};

#[test]
fn test_gain_steps_and_invalid_edits_preserve_receiver_values() {
    let mut settings = Settings::default();
    for (field, invalid, valid) in [
        (Field::Rate, 1.9, 2.4),
        (Field::Agc, 2., 1.),
        (Field::Gain, f64::INFINITY, -2.),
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

#[test]
fn test_delayed_results_and_withdrawals_keep_every_original_in_start_order() {
    use super::transmissions::{Activity, Class};
    use crate::session::Event;
    use std::path::PathBuf;
    let mut activity = Activity::default();
    let mut clips = Vec::new();
    let path = |id| PathBuf::from(format!("all/{id}.wav"));
    for id in (1..=105).rev() {
        activity.apply(&mut clips, Event::Opened);
        activity.apply(
            &mut clips,
            Event::Saved {
                path: path(id),
                id,
                hz: 150_000_000,
                start_ms: id * 1000,
                seconds: 0.31,
            },
        );
    }
    assert_eq!(activity.recording, 0);
    assert_eq!(clips.len(), 105);
    assert_eq!(clips[104].path, Some(path(1)));
    for id in 1..=4 {
        activity.apply(&mut clips, Event::Classifying);
        assert!(activity.classifying);
        activity.apply(
            &mut clips,
            Event::Ranked {
                path: path(id),
                selected: id < 4,
                withdrawn: if id == 4 {
                    (1..4).map(|i| format!("{i}.wav")).collect()
                } else {
                    vec![]
                },
            },
        );
        assert!(!activity.classifying);
        assert_eq!(
            clips.iter().filter(|c| c.class == Class::Speech).count(),
            id as usize % 4
        );
    }
    assert_eq!(clips[104].class, Class::Withdrawn);
    assert_eq!(clips[101].class, Class::Other);
    activity.apply(&mut clips, Event::RankingFailed);
    assert!(activity.failed);
    assert_eq!(clips[0].class, Class::Unranked);
    assert_eq!(clips[104].path, Some(path(1)));
}
