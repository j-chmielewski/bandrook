//! Only live GUI sessions save preferences. Device identity excludes transient
//! capabilities, which must be read again before opening a stream.
use super::{Field, MainWindow, Settings};
use crate::soapy::Selector;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    device: Selector,
    settings: Settings,
}

#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Preferences {
    pub window: [u32; 2],
    pub recordings_dir: PathBuf,
    last: Selector,
    profiles: Vec<Profile>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            window: [1280, 900],
            recordings_dir: "recordings".into(),
            last: Selector::default(),
            profiles: vec![],
            path: None,
        }
    }
}

fn same(a: &Selector, b: &Selector) -> bool {
    a.key() == b.key() && a.serial == b.serial
}

impl Preferences {
    pub fn load() -> Self {
        let Some(dir) = dirs::config_dir() else {
            log::warn!("No user configuration directory");
            return Self::default();
        };
        Self::load_from(dir.join("bandrook/settings.toml"))
    }

    fn load_from(path: PathBuf) -> Self {
        log::debug!("Loading GUI preferences: path={}", path.display());
        match Self::read(path) {
            Ok(value) => {
                log::info!("Loaded GUI preferences: profiles={}", value.profiles.len());
                value
            }
            Err(e) => {
                // Do not replace malformed or newer configuration on shutdown.
                log::warn!("Cannot load GUI preferences. Saving disabled: {e:#}");
                Self::default()
            }
        }
    }

    fn read(path: PathBuf) -> Result<Self> {
        let mut prefs = match fs::File::open(&path) {
            Ok(file) => {
                let mut text = String::new();
                file.take(1_048_577).read_to_string(&mut text)?;
                ensure!(text.len() <= 1_048_576, "Preferences file too large");
                toml::from_str::<Self>(&text)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e.into()),
        };
        prefs.last.validate()?;
        ensure!(
            !prefs.recordings_dir.as_os_str().is_empty(),
            "Missing recordings directory"
        );
        let [w, h] = prefs.window;
        prefs.window = Self::default().window;
        prefs.resize(w, h);
        for profile in &mut prefs.profiles {
            profile.device.validate()?;
            for field in [
                Field::Center,
                Field::Rate,
                Field::Gain,
                Field::Lna,
                Field::Vga,
                Field::Threshold,
                Field::Channels,
            ] {
                let value = field.value(profile.settings);
                field
                    .apply(&mut profile.settings, value)
                    .map_err(anyhow::Error::msg)?;
            }
        }
        prefs.path = Some(path);
        Ok(prefs)
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if (740..=16384).contains(&w) && (640..=16384).contains(&h) {
            self.window = [w, h];
        }
    }

    pub fn resolve(&self, cli: Selector) -> Selector {
        if cli == Selector::default() {
            self.last.clone()
        } else {
            cli
        }
    }

    pub fn settings(&self, device: &Selector) -> Settings {
        self.profiles
            .iter()
            .find(|p| same(&p.device, device))
            .map(|p| p.settings)
            .unwrap_or_default()
    }

    pub fn remember(&mut self, device: &Selector, mut settings: Settings) {
        settings.amp = false;
        self.last = device.clone();
        if let Some(profile) = self.profiles.iter_mut().find(|p| same(&p.device, device)) {
            profile.settings = settings;
        } else {
            self.profiles.push(Profile {
                device: device.clone(),
                settings,
            });
        }
    }

    fn save(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        log::debug!("Saving GUI preferences: path={}", path.display());
        let dir = path.parent().context("Missing configuration directory")?;
        fs::create_dir_all(dir)?;

        // Publish only a complete TOML file, on the same volume as its destination.
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        log::info!("Saved GUI preferences: profiles={}", self.profiles.len());
        Ok(())
    }
}

impl MainWindow {
    pub(super) fn save_preferences(&mut self) {
        let Some(source) = self.source.as_ref().filter(|s| s.capture.is_none()) else {
            return;
        };
        self.preferences.remember(&source.receiver, self.settings);
        if let Err(e) = self.preferences.save() {
            log::warn!("Cannot save GUI preferences: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests;
