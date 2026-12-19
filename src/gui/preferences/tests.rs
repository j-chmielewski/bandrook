use super::{Preferences, Selector, Settings};

#[test]
fn test_profiles_follow_serial_without_restoring_amp() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("bandrook/settings.toml");
    let mut prefs = Preferences::read(path.clone())?;
    let device = |serial: &str| Selector {
        driver: Some("hackrf".into()),
        serial: Some(serial.into()),
    };
    prefs.remember(
        &device("a"),
        Settings {
            amp: true,
            lna: 32,
            ..Default::default()
        },
    );
    prefs.resize(789, 949);
    prefs.recordings_dir = "recordings/custom".into();
    prefs.save()?;
    prefs.remember(
        &device("b"),
        Settings {
            rate: 2_400_000,
            threshold: 14.,
            ..Default::default()
        },
    );
    prefs.save()?;
    let loaded = Preferences::read(path)?;
    assert_eq!(loaded.resolve(Selector::default()), device("b"));
    assert_eq!(loaded.resolve(device("a")), device("a"));
    assert_eq!(loaded.settings(&device("a")).lna, 32);
    assert!(!loaded.settings(&device("a")).amp);
    assert_eq!(loaded.settings(&device("b")).rate, 2_400_000);
    assert_eq!(loaded.window, [789, 949]);
    assert!(loaded.recordings_dir.ends_with("recordings/custom"));
    Ok(())
}

#[test]
fn test_invalid_profile_is_not_rewritten() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("settings.toml");
    let invalid = "[[profiles]]\n[profiles.device]\n[profiles.settings]\nrate = 3";
    std::fs::write(&path, invalid)?;
    let mut prefs = Preferences::load_from(path.clone());
    prefs.resize(900, 900);
    prefs.remember(&Selector::default(), Settings::default());
    prefs.save()?;
    assert_eq!(std::fs::read_to_string(path)?, invalid);
    Ok(())
}
