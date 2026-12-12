use std::sync::Arc;

use crate::model::shared::settings::{ClipboardBackend, IconMode, KeymapPreset};
use crate::model::shared::theme_id::ThemeId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSettings {
    pub clipboard_backend: ClipboardBackend,
    pub theme_id: ThemeId,
    pub icon_mode: IconMode,
    pub keymap_preset: KeymapPreset,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            clipboard_backend: ClipboardBackend::Auto,
            theme_id: ThemeId::Default,
            icon_mode: IconMode::default(),
            keymap_preset: KeymapPreset::Default,
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum SettingsStoreError {
    #[error("I/O error: {0}")]
    Io(#[source] Arc<std::io::Error>),
    #[error("TOML serialize error: {0}")]
    TomlSerialize(#[source] Arc<toml::ser::Error>),
    #[error("TOML deserialize error: {0}")]
    TomlDeserialize(#[source] Arc<toml::de::Error>),
    #[error("Config version mismatch: found {found}, expected {expected}")]
    VersionMismatch { found: u32, expected: u32 },
}

impl From<std::io::Error> for SettingsStoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(Arc::new(error))
    }
}

impl From<toml::ser::Error> for SettingsStoreError {
    fn from(error: toml::ser::Error) -> Self {
        Self::TomlSerialize(Arc::new(error))
    }
}

impl From<toml::de::Error> for SettingsStoreError {
    fn from(error: toml::de::Error) -> Self {
        Self::TomlDeserialize(Arc::new(error))
    }
}

pub trait SettingsStore: Send + Sync {
    fn save(&self, settings: AppSettings) -> Result<(), SettingsStoreError>;
}
