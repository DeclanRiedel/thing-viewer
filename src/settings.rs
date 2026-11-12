use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::PathBuf};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub theme: String,
    pub fit: String,
    pub zoom: f32,
    pub cache_mb: u32,
    pub continuous: bool,
    pub keys: BTreeMap<String, String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            fit: "width".into(),
            zoom: 1.,
            cache_mb: 32,
            continuous: false,
            keys: BTreeMap::new(),
        }
    }
}
impl Settings {
    pub fn path() -> Result<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .map(|p| p.join(".config"))
            })
            .context("No config directory available")?;
        Ok(base.join("thing-viewer/config.toml"))
    }
    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        anyhow::ensure!(text.len() <= 64 * 1024, "Settings exceed 64 KiB");
        let settings: Self = toml::from_str(&text).context("Invalid reader settings")?;
        settings.validate()?;
        Ok(settings)
    }
    pub fn save(&self) -> Result<()> {
        self.validate()?;
        let path = Self::path()?;
        fs::create_dir_all(path.parent().context("Missing config parent")?)?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temp, toml::to_string_pretty(self)?)?;
        fs::rename(temp, path)?;
        Ok(())
    }
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            ["dark", "light"].contains(&self.theme.as_str()),
            "theme must be dark or light"
        );
        anyhow::ensure!(
            ["width", "page"].contains(&self.fit.as_str()),
            "fit must be width or page"
        );
        anyhow::ensure!(
            self.zoom.is_finite() && (0.25..=4.).contains(&self.zoom),
            "zoom must be 0.25..4"
        );
        anyhow::ensure!(
            (8..=256).contains(&self.cache_mb),
            "cache_mb must be 8..256"
        );
        anyhow::ensure!(self.keys.len() <= 100, "Too many key bindings");
        for command in self.keys.values() {
            crate::controls::parse(command).map_err(|e| anyhow::anyhow!(e))?;
        }
        Ok(())
    }
    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        match key {
            "theme" => self.theme = value.into(),
            "fit" => {
                self.fit = value.into();
                self.zoom = 1.;
            }
            "zoom" => self.zoom = value.parse()?,
            "cache_mb" => self.cache_mb = value.parse()?,
            "continuous" => self.continuous = value.parse()?,
            _ => anyhow::bail!("Unknown setting: {key}"),
        }
        self.validate()
    }
    pub fn view(&self) -> crate::controls::View {
        use crate::controls::{Fit, View};
        View {
            fit: if self.zoom != 1. {
                Fit::Zoom(self.zoom)
            } else if self.fit == "page" {
                Fit::Page
            } else {
                Fit::Width
            },
            ..View::default()
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_validate_and_roundtrip() {
        let mut s = Settings::default();
        s.set("theme", "light").unwrap();
        s.set("cache_mb", "16").unwrap();
        s.keys.insert("ctrl-d".into(), "next-page".into());
        let round: Settings = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        round.validate().unwrap();
        assert_eq!(round.theme, "light");
        assert!(s.set("zoom", "NaN").is_err());
        assert!(s.set("cache_mb", "0").is_err());
    }
}
