use super::secret_store::{PlatformSecretStore, SecretStore, SecretStoreError};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

use super::app_config_file::{
    self, config_file_path, get_config_dir as app_config_dir, render_config_file, write_config_file,
};
use crate::app::model::shared::settings::{ClipboardBackend, IconMode, KeymapPreset};
use crate::app::model::shared::theme_id::ThemeId;
use crate::app::ports::outbound::connection_store::{
    ConnectionStore, ConnectionStoreError, PasswordUpdate, SecretStoreFailure, StoredProfile,
};
use crate::app::ports::outbound::{self, AppSettings, SettingsStoreError};
use crate::config::{
    CURRENT_VERSION, ConfigVersionCheck, ConnectionConfigEntry, ConnectionConfigFile,
    is_supported_config_version,
};
use crate::domain::connection::{ConnectionConfig, ConnectionId, ConnectionProfile};

pub struct TomlConfigStore {
    config_dir: PathBuf,
    secret_store: Arc<dyn SecretStore>,
}

trait ConfigFileError: From<std::io::Error> + From<toml::de::Error> + From<toml::ser::Error> {
    fn version_mismatch(found: u32) -> Self;
}

impl ConfigFileError for ConnectionStoreError {
    fn version_mismatch(found: u32) -> Self {
        Self::VersionMismatch {
            found,
            expected: CURRENT_VERSION,
        }
    }
}

impl ConfigFileError for SettingsStoreError {
    fn version_mismatch(found: u32) -> Self {
        Self::VersionMismatch {
            found,
            expected: CURRENT_VERSION,
        }
    }
}

impl TomlConfigStore {
    pub fn new() -> Result<Self, std::io::Error> {
        Ok(Self::with_config_dir(app_config_dir()?))
    }

    pub fn with_config_dir(config_dir: PathBuf) -> Self {
        Self {
            config_dir,
            secret_store: Arc::new(PlatformSecretStore::new()),
        }
    }

    pub fn storage_path(&self) -> PathBuf {
        config_file_path(&self.config_dir)
    }

    pub fn load_settings(&self) -> Result<AppSettings, SettingsStoreError> {
        // Unreadable settings fall back to defaults so a broken file still lets the app start.
        self.read::<SettingsStoreError>()
            .ok()
            .flatten()
            .map_or_else(|| Ok(AppSettings::default()), app_settings)
    }

    fn read<E: ConfigFileError>(&self) -> Result<Option<ConnectionConfigFile>, E> {
        let path = self.storage_path();
        if !path.exists() {
            return Ok(None);
        }

        let content = fs::read_to_string(&path)?;
        let version_check: ConfigVersionCheck = toml::from_str(&content)?;
        if !is_supported_config_version(version_check.version) {
            return Err(E::version_mismatch(version_check.version));
        }

        Ok(Some(toml::from_str(&content)?))
    }

    fn update<E: ConfigFileError>(
        &self,
        apply: impl FnOnce(&mut ConnectionConfigFile) -> Result<(), E>,
    ) -> Result<(), E> {
        let _guard = app_config_file::lock(&self.config_dir)?;
        let mut config = self.read::<E>()?.unwrap_or_default();
        apply(&mut config)?;
        let content = toml::to_string_pretty(&config)?;
        write_config_file(&self.config_dir, &render_config_file(&content))?;
        Ok(())
    }

    fn write_config(&self, config: &ConnectionConfigFile) -> Result<(), ConnectionStoreError> {
        let content = toml::to_string_pretty(&config)?;
        let content_with_header = render_config_file(&content);
        write_config_file(&self.config_dir, &content_with_header)?;

        Ok(())
    }

    fn validate_profiles_without_secrets(
        config: &ConnectionConfigFile,
    ) -> Result<Vec<ConnectionProfile>, ConnectionStoreError> {
        validate_password_refs(config)?;
        config
            .connections
            .iter()
            .map(|entry| {
                entry
                    .to_profile_with_password(String::new())
                    .map_err(ConnectionStoreError::InvalidProfile)
            })
            .collect()
    }

    fn password_for_entry(
        &self,
        entry: &ConnectionConfigEntry,
    ) -> Result<String, SecretStoreFailure> {
        if entry.password().is_none() {
            return Ok(String::new());
        }
        let Some(reference) = entry.password_ref.as_deref() else {
            return Ok(entry.password().unwrap_or_default().to_owned());
        };
        match self.secret_store.get(reference) {
            Ok(password) => Ok(password),
            Err(SecretStoreError::NoEntry) => Ok(String::new()),
            Err(error) => Err(error.into()),
        }
    }

    fn delete_secret(&self, reference: &str) -> Result<(), SecretStoreError> {
        match self.secret_store.delete(reference) {
            Ok(()) | Err(SecretStoreError::NoEntry) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn password(profile: &ConnectionProfile) -> Option<&str> {
        match &profile.config {
            ConnectionConfig::PostgreSQL(config) => Some(config.password.as_str()),
            ConnectionConfig::MySQL(config) => Some(config.password.as_str()),
            ConnectionConfig::SQLite(_) => None,
        }
    }

    fn password_ref(profile: &ConnectionProfile) -> String {
        format!("connection:{}", profile.id)
    }

    fn replacement_password_ref(profile: &ConnectionProfile) -> String {
        format!("{}:{}", Self::password_ref(profile), Uuid::new_v4())
    }
}

impl ConnectionStore for TomlConfigStore {
    fn list_profiles(&self) -> Result<Vec<ConnectionProfile>, ConnectionStoreError> {
        let config = self.read::<ConnectionStoreError>()?;
        match config {
            Some(config) => Self::validate_profiles_without_secrets(&config),
            None => Ok(vec![]),
        }
    }

    fn save(
        &self,
        profile: &ConnectionProfile,
        password_update: PasswordUpdate,
    ) -> Result<(), ConnectionStoreError> {
        let existing = {
            let config = self.read::<ConnectionStoreError>()?.unwrap_or_default();
            validate_save(&config, profile)?;
            config
                .connections
                .into_iter()
                .find(|entry| entry.id == profile.id.as_str())
        };
        let old_ref = existing
            .as_ref()
            .and_then(|entry| entry.password_ref.clone());
        let mut new_ref = None;
        let expected = match &password_update {
            PasswordUpdate::KeepStored(reference) => Some(reference.as_deref()),
            PasswordUpdate::Unreadable { reference, .. } => Some(Some(reference.as_str())),
            PasswordUpdate::UseInput => None,
        };
        let keep_reference = if let Some(expected) = expected {
            let previous = existing
                .as_ref()
                .ok_or(ConnectionStoreError::ConcurrentModification)?;
            if expected != old_ref.as_deref()
                || (old_ref.is_none()
                    && previous
                        .password()
                        .zip(Self::password(profile))
                        .is_some_and(|(stored, probed)| stored != probed))
            {
                return Err(ConnectionStoreError::ConcurrentModification);
            }
            Self::password(profile).is_some()
                && !matches!(
                    password_update,
                    PasswordUpdate::Unreadable { edited: true, .. }
                )
        } else {
            false
        };
        let password = if keep_reference {
            existing.as_ref().and_then(ConnectionConfigEntry::password)
        } else {
            Self::password(profile)
        };
        let reference = if keep_reference && old_ref.is_some() {
            old_ref.clone()
        } else if let Some(password) = password.filter(|value| !value.is_empty()) {
            // A failed or stale commit must only clean up its own credential.
            let reference = Self::replacement_password_ref(profile);
            self.secret_store
                .set(&reference, password)
                .map_err(ConnectionStoreError::from)?;
            new_ref = Some(reference.clone());
            Some(reference)
        } else {
            None
        };
        let entry = ConnectionConfigEntry::from_profile_with_password_ref(profile, reference);
        let committed = (|| {
            let _guard = app_config_file::lock(&self.config_dir)?;
            let mut config = self.read::<ConnectionStoreError>()?.unwrap_or_default();
            validate_save(&config, profile)?;
            let current = config
                .connections
                .iter()
                .find(|entry| entry.id == profile.id.as_str());
            if current != existing.as_ref() {
                return Err(ConnectionStoreError::ConcurrentModification);
            }
            if entry.password_ref.is_some() {
                config.version = CURRENT_VERSION;
            }
            replace_entry(&mut config.connections, entry.clone());
            self.write_config(&config)
        })();
        if let Err(error) = committed {
            if let Some(reference) = new_ref {
                let _ = self.delete_secret(&reference);
            }
            return Err(error);
        }
        if entry.password_ref != old_ref
            && let Some(reference) = old_ref
        {
            if entry.password_ref.is_none()
                && let PasswordUpdate::Unreadable { reason, .. } = password_update
            {
                return Err(ConnectionStoreError::CleanupIncomplete(reason));
            }
            if let Err(error) = self.delete_secret(&reference) {
                // The delete may have committed before its acknowledgement was lost.
                // Keep the committed reference and replacement secret; rollback could lose both.
                return Err(ConnectionStoreError::CleanupIncomplete(error.into()));
            }
        }
        Ok(())
    }

    fn find_by_id(&self, id: &ConnectionId) -> Result<Option<StoredProfile>, ConnectionStoreError> {
        let Some(config) = self.read::<ConnectionStoreError>()? else {
            return Ok(None);
        };
        validate_password_refs(&config)?;
        config
            .connections
            .iter()
            .find(|entry| entry.id == id.as_str())
            .map(|entry| {
                let (password, password_read_failure) = match self.password_for_entry(entry) {
                    Ok(password) => (password, None),
                    Err(reason) => (String::new(), Some(reason)),
                };
                let profile = entry
                    .to_profile_with_password(password)
                    .map_err(ConnectionStoreError::InvalidProfile)?;
                Ok(StoredProfile {
                    profile,
                    credential_revision: entry.password_ref.clone(),
                    password_read_failure,
                })
            })
            .transpose()
    }

    fn delete(&self, id: &ConnectionId) -> Result<(), ConnectionStoreError> {
        let existing = {
            let _guard = app_config_file::lock(&self.config_dir)?;
            let mut config = self
                .read::<ConnectionStoreError>()?
                .ok_or_else(|| ConnectionStoreError::NotFound(id.to_string()))?;
            Self::validate_profiles_without_secrets(&config)?;
            let index = config
                .connections
                .iter()
                .position(|entry| entry.id == id.as_str())
                .ok_or_else(|| ConnectionStoreError::NotFound(id.to_string()))?;
            let entry = config.connections.remove(index);
            self.write_config(&config)?;
            entry
        };
        if let Some(reference) = existing.password_ref.as_deref()
            && let Err(error) = self.delete_secret(reference)
        {
            // Removing configuration is already committed. A failed acknowledgement
            // cannot prove that the deleted credential still exists.
            return Err(ConnectionStoreError::CleanupIncomplete(error.into()));
        }
        Ok(())
    }
}

fn validate_save(
    config: &ConnectionConfigFile,
    profile: &ConnectionProfile,
) -> Result<(), ConnectionStoreError> {
    let profiles = TomlConfigStore::validate_profiles_without_secrets(config)?;
    if profiles
        .iter()
        .any(|other| other.id != profile.id && other.name.normalized() == profile.name.normalized())
    {
        return Err(ConnectionStoreError::DuplicateName(
            profile.name.as_str().to_string(),
        ));
    }
    Ok(())
}

fn replace_entry(entries: &mut Vec<ConnectionConfigEntry>, entry: ConnectionConfigEntry) {
    if let Some(existing) = entries.iter_mut().find(|existing| existing.id == entry.id) {
        *existing = entry;
    } else {
        entries.push(entry);
    }
}

fn validate_password_refs(config: &ConnectionConfigFile) -> Result<(), ConnectionStoreError> {
    let mut references = HashSet::new();
    for reference in config
        .connections
        .iter()
        .filter_map(|entry| entry.password_ref.as_deref())
    {
        if !references.insert(reference) {
            return Err(ConnectionStoreError::DuplicatePasswordReference(
                reference.to_owned(),
            ));
        }
    }
    Ok(())
}

impl outbound::SettingsStore for TomlConfigStore {
    fn save(&self, settings: AppSettings) -> Result<(), SettingsStoreError> {
        self.update(|config| {
            config.clipboard_backend = Some(settings.clipboard_backend.config_value().to_owned());
            config.icon_mode = Some(settings.icon_mode.config_value().to_owned());
            config.theme = Some(settings.theme_id.config_value().to_string());
            config.keymap_preset = Some(settings.keymap_preset.config_value().to_string());
            Ok(())
        })
    }
}

fn app_settings(config: ConnectionConfigFile) -> Result<AppSettings, SettingsStoreError> {
    let clipboard_backend = config
        .clipboard_backend
        .as_deref()
        .map(|value| {
            ClipboardBackend::from_config_value(value).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "clipboard_backend must be auto, native or osc52",
                )
            })
        })
        .transpose()?
        .unwrap_or_default();
    Ok(AppSettings {
        clipboard_backend,
        icon_mode: config
            .icon_mode
            .as_deref()
            .and_then(IconMode::from_config_value)
            .unwrap_or_default(),
        theme_id: config
            .theme
            .as_deref()
            .and_then(ThemeId::from_config_value)
            .unwrap_or_default(),
        keymap_preset: config
            .keymap_preset
            .as_deref()
            .and_then(KeymapPreset::from_config_value)
            .unwrap_or(KeymapPreset::Default),
    })
}

#[cfg(test)]
mod tests {
    use super::app_config_file::CONFIG_FILE_NAME;
    use super::*;
    use crate::adapters::secret_store::SecretStoreError;
    use crate::domain::connection::SslMode;
    use crate::domain::connection::{
        ConnectionConfig, DatabaseType, MySqlSslMode, PostgresConnectionConfig,
    };
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Mutex;
    use tempfile::TempDir;

    fn stored_reference(store: &TomlConfigStore) -> String {
        let config: ConnectionConfigFile =
            toml::from_str(&fs::read_to_string(store.storage_path()).unwrap()).unwrap();
        config.connections[0].password_ref.clone().unwrap()
    }

    #[derive(Default)]
    pub(super) struct TestSecretStore {
        values: Mutex<HashMap<String, String>>,
    }

    impl SecretStore for TestSecretStore {
        fn set(&self, reference: &str, secret: &str) -> Result<(), SecretStoreError> {
            self.values
                .lock()
                .expect("test secret store lock poisoned")
                .insert(reference.to_string(), secret.to_string());
            Ok(())
        }

        fn get(&self, reference: &str) -> Result<String, SecretStoreError> {
            self.values
                .lock()
                .expect("test secret store lock poisoned")
                .get(reference)
                .cloned()
                .ok_or(SecretStoreError::NoEntry)
        }

        fn delete(&self, reference: &str) -> Result<(), SecretStoreError> {
            self.values
                .lock()
                .expect("test secret store lock poisoned")
                .remove(reference);
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingSecretStore {
        state: Mutex<SecretStoreState>,
    }

    #[derive(Default)]
    struct SecretStoreState {
        values: HashMap<String, String>,
        calls: Vec<(&'static str, String)>,
        set_error: Option<SecretStoreError>,
        get_error: Option<SecretStoreError>,
        delete_error: Option<SecretStoreError>,
        delete_then_error: Option<SecretStoreError>,
    }

    impl RecordingSecretStore {
        fn set_error(&self, error: SecretStoreError) {
            self.state.lock().unwrap().set_error = Some(error);
        }

        fn get_error(&self, error: SecretStoreError) {
            self.state.lock().unwrap().get_error = Some(error);
        }

        fn delete_error(&self, error: SecretStoreError) {
            self.state.lock().unwrap().delete_error = Some(error);
        }
    }

    impl SecretStore for RecordingSecretStore {
        fn set(&self, reference: &str, secret: &str) -> Result<(), SecretStoreError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push(("set", reference.to_owned()));
            if let Some(error) = &state.set_error {
                return Err(error.clone());
            }
            state
                .values
                .insert(reference.to_string(), secret.to_string());
            Ok(())
        }

        fn get(&self, reference: &str) -> Result<String, SecretStoreError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push(("get", reference.to_owned()));
            if let Some(error) = &state.get_error {
                return Err(error.clone());
            }
            state
                .values
                .get(reference)
                .cloned()
                .ok_or(SecretStoreError::NoEntry)
        }

        fn delete(&self, reference: &str) -> Result<(), SecretStoreError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push(("delete", reference.to_owned()));
            if let Some(error) = &state.delete_error {
                return Err(error.clone());
            }
            state.values.remove(reference);
            if let Some(error) = state.delete_then_error.take() {
                return Err(error);
            }
            Ok(())
        }
    }

    fn store_with_secret_store(
        temp_dir: &TempDir,
        secret_store: Arc<RecordingSecretStore>,
    ) -> TomlConfigStore {
        TomlConfigStore {
            config_dir: temp_dir.path().to_path_buf(),
            secret_store,
        }
    }

    fn store_with_test_secret_store(config_dir: PathBuf) -> TomlConfigStore {
        TomlConfigStore {
            config_dir,
            secret_store: Arc::new(TestSecretStore::default()),
        }
    }

    fn make_test_profile(name: &str) -> ConnectionProfile {
        ConnectionProfile::new_postgres(
            name,
            "localhost",
            5432,
            "testdb",
            "testuser",
            "testpass",
            SslMode::Prefer,
        )
        .unwrap()
    }

    mod loading {
        use super::*;

        #[test]
        fn no_file_returns_empty_vec() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let result = store.list_profiles().unwrap();

            assert!(result.is_empty());
        }

        #[test]
        fn reports_version_mismatch_for_v1_format() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);

            let content = r#"
version = 1

[connection]
id = "test-id"
host = "localhost"
port = 5432
database = "testdb"
username = "testuser"
password = "testpass"
ssl_mode = "prefer"
"#;
            fs::write(&config_path, content).unwrap();

            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let result = store.list_profiles();

            assert!(matches!(
                result,
                Err(ConnectionStoreError::VersionMismatch {
                    found: 1,
                    expected: 4
                })
            ));
        }

        #[test]
        fn reports_error_for_invalid_toml() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);

            fs::write(&config_path, "invalid toml {{{{").unwrap();

            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let result = store.list_profiles();

            assert!(matches!(
                result,
                Err(ConnectionStoreError::TomlDeserialize(_))
            ));
        }

        #[test]
        fn loads_v2_entries_as_postgresql() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);

            let content = r#"
version = 2

[[connections]]
id = "test-id"
name = "Production"
host = "localhost"
port = 5432
database = "testdb"
username = "testuser"
password = "testpass"
ssl_mode = "prefer"
"#;
            fs::write(&config_path, content).unwrap();

            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let profiles = store.list_profiles().unwrap();

            assert_eq!(profiles.len(), 1);
            assert_eq!(profiles[0].database_type(), DatabaseType::PostgreSQL);
            assert_eq!(profiles[0].config.as_postgres().unwrap().database, "testdb");
            assert!(
                fs::read_to_string(&config_path)
                    .unwrap()
                    .contains("version = 2")
            );
        }

        #[test]
        fn missing_username_and_blank_host_load_as_empty_strings() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);

            let content = r#"
version = 2

[[connections]]
id = "test-id"
name = "Local"
host = ""
port = 5432
database = "testdb"
password = ""
ssl_mode = "prefer"
"#;
            fs::write(&config_path, content).unwrap();

            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let profiles = store.list_profiles().unwrap();

            assert_eq!(profiles.len(), 1);
            let config = profiles[0].config.as_postgres().unwrap();
            assert_eq!(config.username, "");
            assert_eq!(config.host, "");
        }
    }

    mod save {
        use super::*;

        #[test]
        fn stores_postgres_password_in_secret_store() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = make_test_profile("PostgreSQL");

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let content = fs::read_to_string(store.storage_path()).unwrap();
            assert!(!content.contains("testpass"));
            assert!(content.contains("password_ref = \"connection:"));

            assert!(
                store.list_profiles().unwrap()[0]
                    .config
                    .as_postgres()
                    .unwrap()
                    .password
                    .is_empty()
            );
            let reloaded = store.find_by_id(&profile.id).unwrap().unwrap();
            assert_eq!(
                reloaded.profile.config.as_postgres().unwrap().password,
                "testpass"
            );
        }

        #[test]
        fn stores_mysql_password_in_secret_store() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = ConnectionProfile::new_mysql(
                "MySQL",
                "localhost",
                3306,
                Some("testdb".to_string()),
                "testuser",
                "testpass",
                MySqlSslMode::Preferred,
            )
            .unwrap();

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let content = fs::read_to_string(store.storage_path()).unwrap();
            assert!(!content.contains("testpass"));
            assert!(content.contains("password_ref = \"connection:"));
            assert_eq!(
                store
                    .find_by_id(&profile.id)
                    .unwrap()
                    .unwrap()
                    .profile
                    .config
                    .as_mysql()
                    .unwrap()
                    .password,
                "testpass"
            );
        }

        #[test]
        fn sqlite_connection_does_not_create_a_secret_reference() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = ConnectionProfile::new_sqlite("SQLite", "/tmp/test.db").unwrap();

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let content = fs::read_to_string(store.storage_path()).unwrap();
            assert!(!content.contains("password_ref"));
            assert_eq!(
                store.list_profiles().unwrap()[0].database_type(),
                DatabaseType::SQLite
            );
        }

        #[test]
        fn empty_password_is_stored_without_plaintext_or_secret_reference() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = ConnectionProfile::new_postgres(
                "Passwordless",
                "localhost",
                5432,
                "testdb",
                "testuser",
                "",
                SslMode::Prefer,
            )
            .unwrap();

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let content = fs::read_to_string(store.storage_path()).unwrap();
            assert!(!content.contains("password ="));
            assert!(!content.contains("password_ref"));
            assert_eq!(
                store
                    .find_by_id(&profile.id)
                    .unwrap()
                    .unwrap()
                    .profile
                    .config
                    .as_postgres()
                    .unwrap()
                    .password,
                ""
            );
        }

        #[test]
        fn editing_legacy_plaintext_connection_migrates_only_that_connection() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);
            fs::write(
                &config_path,
                r#"version = 3

[[connections]]
id = "legacy-one"
name = "Legacy One"
host = "localhost"
port = 5432
database = "testdb"
username = "testuser"
password = "one-password"
ssl_mode = "prefer"

[[connections]]
id = "legacy-two"
name = "Legacy Two"
host = "localhost"
port = 5432
database = "testdb"
username = "testuser"
password = "two-password"
ssl_mode = "prefer"
"#,
            )
            .unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = store
                .find_by_id(&ConnectionId::from_string("legacy-one"))
                .unwrap()
                .unwrap()
                .profile;

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let content = fs::read_to_string(config_path).unwrap();
            assert!(content.contains("password_ref = \"connection:legacy-one:"));
            assert!(!content.contains("one-password"));
            assert!(content.contains("password = \"two-password\""));
            let config: ConnectionConfigFile = toml::from_str(&content).unwrap();
            assert_eq!(config.version, CURRENT_VERSION);
        }

        #[test]
        fn password_update_repairs_connection_when_existing_secret_is_missing() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let mut profile = make_test_profile("Production");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let old_reference = stored_reference(&store);
            secret_store
                .state
                .lock()
                .unwrap()
                .values
                .remove(&old_reference);

            profile.config = ConnectionConfig::PostgreSQL(PostgresConnectionConfig::new(
                "localhost",
                5432,
                "testdb",
                "testuser",
                "newpass",
                SslMode::Prefer,
            ));
            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            assert_eq!(
                store
                    .find_by_id(&profile.id)
                    .unwrap()
                    .unwrap()
                    .profile
                    .config
                    .as_postgres()
                    .unwrap()
                    .password,
                "newpass"
            );
        }

        #[test]
        fn clearing_password_removes_existing_secret_reference() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let mut profile = make_test_profile("Password");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let reference = stored_reference(&store);

            profile.config = ConnectionConfig::PostgreSQL(PostgresConnectionConfig::new(
                "localhost",
                5432,
                "testdb",
                "testuser",
                "",
                SslMode::Prefer,
            ));
            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let content = fs::read_to_string(store.storage_path()).unwrap();
            assert!(!content.contains("password_ref"));
            assert!(matches!(
                secret_store.get(&reference),
                Err(SecretStoreError::NoEntry)
            ));
        }

        #[test]
        fn creates_config_directory_if_missing() {
            let temp_dir = TempDir::new().unwrap();
            let config_dir = temp_dir.path().join("nested").join("config");
            let store = store_with_test_secret_store(config_dir.clone());
            let profile = make_test_profile("Test");

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            assert!(config_dir.exists());
            assert!(store.storage_path().exists());
        }

        #[test]
        fn duplicate_name_returns_error() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let profile1 = make_test_profile("Production");
            let profile2 = make_test_profile("production"); // case-insensitive match

            store.save(&profile1, PasswordUpdate::UseInput).unwrap();
            let result = store.save(&profile2, PasswordUpdate::UseInput);

            assert!(matches!(
                result,
                Err(ConnectionStoreError::DuplicateName(_))
            ));
        }

        #[test]
        fn password_update_rotates_reference_before_removing_old_secret() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let mut profile = make_test_profile("Production");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let initial: ConnectionConfigFile =
                toml::from_str(&fs::read_to_string(store.storage_path()).unwrap()).unwrap();
            let old_reference = initial.connections[0].password_ref.clone().unwrap();

            profile.config = ConnectionConfig::PostgreSQL(PostgresConnectionConfig::new(
                "localhost",
                5432,
                "testdb",
                "testuser",
                "newpass",
                SslMode::Prefer,
            ));
            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let updated: ConnectionConfigFile =
                toml::from_str(&fs::read_to_string(store.storage_path()).unwrap()).unwrap();
            let new_reference = updated.connections[0].password_ref.clone().unwrap();
            assert_ne!(new_reference, old_reference);
            assert_eq!(
                store
                    .find_by_id(&profile.id)
                    .unwrap()
                    .unwrap()
                    .profile
                    .config
                    .as_postgres()
                    .unwrap()
                    .password,
                "newpass"
            );
            assert!(
                !secret_store
                    .state
                    .lock()
                    .unwrap()
                    .values
                    .contains_key(&old_reference)
            );
        }

        #[test]
        fn secret_cleanup_failure_preserves_committed_replacement() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let mut profile = make_test_profile("Production");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let before = fs::read_to_string(store.storage_path()).unwrap();

            profile.config = ConnectionConfig::PostgreSQL(PostgresConnectionConfig::new(
                "localhost",
                5432,
                "testdb",
                "testuser",
                "newpass",
                SslMode::Prefer,
            ));
            secret_store.delete_error(SecretStoreError::OperationFailed);

            let result = store.save(&profile, PasswordUpdate::UseInput);

            assert!(matches!(
                result,
                Err(ConnectionStoreError::CleanupIncomplete(_))
            ));
            assert_ne!(fs::read_to_string(store.storage_path()).unwrap(), before);
            assert_eq!(
                store
                    .find_by_id(&profile.id)
                    .unwrap()
                    .unwrap()
                    .profile
                    .config
                    .as_postgres()
                    .unwrap()
                    .password,
                "newpass"
            );
            assert_eq!(secret_store.state.lock().unwrap().values.len(), 2);
        }

        #[test]
        fn secret_store_failure_leaves_existing_config_unchanged() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = make_test_profile("Production");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let before = fs::read_to_string(store.storage_path()).unwrap();

            secret_store.set_error(SecretStoreError::OperationFailed);
            let result = store.save(&profile, PasswordUpdate::UseInput);

            assert!(matches!(result, Err(ConnectionStoreError::SecretStore(_))));
            assert_eq!(fs::read_to_string(store.storage_path()).unwrap(), before);
        }

        #[test]
        fn edited_id_can_still_open_the_saved_password() {
            let dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(dir.path().to_path_buf());
            let profile = make_test_profile("Production");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let mut config = store.read::<ConnectionStoreError>().unwrap().unwrap();
            let new_id = ConnectionId::new();
            config.connections[0].id = new_id.to_string();
            store.write_config(&config).unwrap();

            assert_eq!(store.list_profiles().unwrap()[0].id, new_id);
            let selected = store.find_by_id(&new_id).unwrap().unwrap();
            assert_eq!(selected.profile.config, profile.config);
        }

        #[test]
        fn rejects_duplicate_password_references() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);
            fs::write(
                &config_path,
                r#"version = 3

[[connections]]
id = "same"
name = "First"
password_ref = "connection:same"

[[connections]]
id = "other"
name = "Second"
password_ref = "connection:same"
"#,
            )
            .unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let result = store.list_profiles();

            assert!(matches!(
                result,
                Err(ConnectionStoreError::DuplicatePasswordReference(reference))
                    if reference == "connection:same"
            ));
        }

        #[cfg(unix)]
        #[test]
        fn config_write_failure_restores_previous_secret() {
            use std::os::unix::fs::PermissionsExt;

            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let mut profile = make_test_profile("Production");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let before = fs::read_to_string(store.storage_path()).unwrap();

            profile.config = ConnectionConfig::PostgreSQL(PostgresConnectionConfig::new(
                "newhost",
                5432,
                "testdb",
                "testuser",
                "newpass",
                SslMode::Prefer,
            ));
            fs::set_permissions(temp_dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
            let result = store.save(&profile, PasswordUpdate::UseInput);
            fs::set_permissions(temp_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();

            assert!(matches!(result, Err(ConnectionStoreError::Io(_))));
            assert_eq!(fs::read_to_string(store.storage_path()).unwrap(), before);
            assert_eq!(
                store
                    .find_by_id(&profile.id)
                    .unwrap()
                    .unwrap()
                    .profile
                    .config
                    .as_postgres()
                    .unwrap()
                    .password,
                "testpass"
            );
        }

        #[test]
        fn preserves_existing_app_settings() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);
            fs::write(
                &config_path,
                "version = 2\ntheme = \"light\"\nkeymap_preset = \"ide\"\nicon_mode = \"ascii\"\nclipboard_backend = \"osc52\"\nconnections = []\n",
            )
            .unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let profile = make_test_profile("Test");

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let content = fs::read_to_string(config_path).unwrap();
            assert!(content.contains("theme = \"light\""));
            assert!(content.contains("keymap_preset = \"ide\""));
            assert!(content.contains("icon_mode = \"ascii\""));
            assert!(content.contains("clipboard_backend = \"osc52\""));
            assert!(content.contains("[[connections]]"));
        }

        #[cfg(unix)]
        #[test]
        fn sets_permissions_to_0600() {
            use std::os::unix::fs::PermissionsExt;

            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let profile = make_test_profile("Test");

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let path = store.storage_path();
            let metadata = fs::metadata(&path).unwrap();
            let mode = metadata.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    mod delete {
        use super::*;

        #[test]
        fn removes_password_from_secret_store() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = make_test_profile("Test");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let reference = stored_reference(&store);
            store.delete(&profile.id).unwrap();

            assert!(store.list_profiles().unwrap().is_empty());
            assert!(matches!(
                secret_store.get(&reference),
                Err(SecretStoreError::NoEntry)
            ));
        }

        #[test]
        fn removes_connection_when_existing_secret_is_missing() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = make_test_profile("Test");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            secret_store
                .state
                .lock()
                .unwrap()
                .values
                .remove(&stored_reference(&store));

            store.delete(&profile.id).unwrap();

            assert!(store.list_profiles().unwrap().is_empty());
        }

        #[test]
        fn secret_store_delete_failure_keeps_configuration_deleted() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = make_test_profile("Test");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            secret_store.delete_error(SecretStoreError::OperationFailed);
            let result = store.delete(&profile.id);

            assert!(matches!(
                result,
                Err(ConnectionStoreError::CleanupIncomplete(_))
            ));
            assert!(store.list_profiles().unwrap().is_empty());
            assert_eq!(secret_store.state.lock().unwrap().values.len(), 1);
        }

        #[test]
        fn nonexistent_id_returns_not_found() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let result = store.delete(&ConnectionId::new());

            assert!(matches!(result, Err(ConnectionStoreError::NotFound(_))));
        }
    }

    mod lookup {
        use super::*;

        #[test]
        fn existing_id_finds_connection() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let profile = make_test_profile("Test");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let found = store.find_by_id(&profile.id).unwrap();

            assert!(found.is_some());
            assert_eq!(found.unwrap().profile.name.as_str(), "Test");
        }

        #[test]
        fn missing_id_returns_none() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let found = store.find_by_id(&ConnectionId::new()).unwrap();

            assert!(found.is_none());
        }
    }

    mod roundtrip {
        use super::*;
        use crate::domain::connection::ConnectionName;

        #[test]
        fn listing_and_renaming_only_read_the_selected_password() {
            let dir = TempDir::new().unwrap();
            let secrets = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&dir, secrets.clone());
            let first = make_test_profile("First");
            let second = make_test_profile("Second");
            store.save(&first, PasswordUpdate::UseInput).unwrap();
            let reference = stored_reference(&store);
            store.save(&second, PasswordUpdate::UseInput).unwrap();
            secrets.state.lock().unwrap().calls.clear();

            assert_eq!(store.list_profiles().unwrap().len(), 2);
            let mut selected = store.find_by_id(&first.id).unwrap().unwrap();
            selected.profile.name = ConnectionName::new("Renamed").unwrap();
            store
                .save(
                    &selected.profile,
                    PasswordUpdate::KeepStored(selected.credential_revision.clone()),
                )
                .unwrap();

            assert_eq!(
                secrets.state.lock().unwrap().calls,
                [("get", reference.clone())]
            );
            assert_eq!(stored_reference(&store), reference);
            let reopened = store_with_secret_store(&dir, secrets);
            assert_eq!(reopened.find_by_id(&first.id).unwrap(), Some(selected));
        }

        #[test]
        fn editing_other_fields_rejects_a_credential_rotated_since_the_form_opened() {
            let dir = TempDir::new().unwrap();
            let secrets = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&dir, secrets.clone());
            let other = store_with_secret_store(&dir, secrets);
            let mut profile = make_test_profile("Production");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let mut edited = store.find_by_id(&profile.id).unwrap().unwrap();
            edited.profile.name = ConnectionName::new("Renamed").unwrap();

            let ConnectionConfig::PostgreSQL(config) = &mut profile.config else {
                unreachable!()
            };
            config.password = "rotated".into();
            other.save(&profile, PasswordUpdate::UseInput).unwrap();
            let result = store.save(
                &edited.profile,
                PasswordUpdate::KeepStored(edited.credential_revision),
            );

            assert!(matches!(
                result,
                Err(ConnectionStoreError::ConcurrentModification)
            ));
            assert_eq!(
                store.find_by_id(&profile.id).unwrap().unwrap().profile,
                profile
            );
        }

        #[test]
        fn listing_succeeds_when_the_selected_secret_cannot_be_read() {
            let temp_dir = TempDir::new().unwrap();
            let secret_store = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp_dir, Arc::clone(&secret_store));
            let profile = make_test_profile("Test");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            secret_store.get_error(SecretStoreError::OperationFailed);

            assert_eq!(store.list_profiles().unwrap()[0].id, profile.id);
            let selected = store.find_by_id(&profile.id).unwrap().unwrap();
            assert_eq!(selected.profile.config.as_postgres().unwrap().password, "");
            let reason = selected.password_read_failure.unwrap();
            let reference = selected.credential_revision.unwrap();
            let mut edited = selected.profile;
            edited.name = ConnectionName::new("Renamed").unwrap();
            secret_store.state.lock().unwrap().calls.clear();

            store
                .save(
                    &edited,
                    PasswordUpdate::Unreadable {
                        reference: reference.clone(),
                        reason,
                        edited: false,
                    },
                )
                .unwrap();
            assert_eq!(stored_reference(&store), reference);
            let result = store.save(
                &edited,
                PasswordUpdate::Unreadable {
                    reference,
                    reason,
                    edited: true,
                },
            );
            assert!(matches!(
                result,
                Err(ConnectionStoreError::CleanupIncomplete(_))
            ));
            assert!(
                store
                    .find_by_id(&edited.id)
                    .unwrap()
                    .unwrap()
                    .credential_revision
                    .is_none()
            );
            assert!(secret_store.state.lock().unwrap().calls.is_empty());
        }

        #[test]
        fn empty_sqlite_path_returns_invalid_profile() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);

            let content = r#"
version = 3

[[connections]]
id = "sqlite-id"
name = "Local"
db_type = "sqlite"
path = ""
"#;
            fs::write(&config_path, content).unwrap();

            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let result = store.list_profiles();

            assert!(matches!(
                result,
                Err(ConnectionStoreError::InvalidProfile(_))
            ));
        }
    }

    mod storage_path {
        use super::*;

        #[test]
        fn matches_config_file_path() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let path = store.storage_path();

            assert_eq!(path, temp_dir.path().join(CONFIG_FILE_NAME));
        }
    }

    mod version_mismatch {
        use super::*;

        #[test]
        fn save_returns_error_instead_of_losing_data() {
            let temp_dir = TempDir::new().unwrap();
            let config_path = temp_dir.path().join(CONFIG_FILE_NAME);

            let v1_content = r#"
version = 1

[connection]
id = "test-id"
host = "localhost"
port = 5432
database = "testdb"
username = "testuser"
password = "testpass"
ssl_mode = "prefer"
"#;
            fs::write(&config_path, v1_content).unwrap();

            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let profile = make_test_profile("New Connection");
            let result = store.save(&profile, PasswordUpdate::UseInput);

            assert!(matches!(
                result,
                Err(ConnectionStoreError::VersionMismatch {
                    found: 1,
                    expected: 4
                })
            ));

            let content_after = fs::read_to_string(&config_path).unwrap();
            assert!(content_after.contains("version = 1"));
        }
    }

    mod atomic_write {
        use super::*;

        #[test]
        fn leaves_no_temp_file() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());
            let profile = make_test_profile("Test");

            store.save(&profile, PasswordUpdate::UseInput).unwrap();

            let tmp_files: Vec<_> = fs::read_dir(temp_dir.path())
                .unwrap()
                .flatten()
                .filter(|e| {
                    e.file_name().to_str().is_some_and(|n| {
                        Path::new(n)
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
                    })
                })
                .collect();
            assert!(tmp_files.is_empty());
        }

        #[test]
        fn existing_file_preserved_on_save_roundtrip() {
            let temp_dir = TempDir::new().unwrap();
            let store = store_with_test_secret_store(temp_dir.path().to_path_buf());

            let profile1 = make_test_profile("First");
            let mut profile2 = make_test_profile("Second");
            store.save(&profile1, PasswordUpdate::UseInput).unwrap();
            store.save(&profile2, PasswordUpdate::UseInput).unwrap();

            profile2.config = ConnectionConfig::PostgreSQL(PostgresConnectionConfig::new(
                "updated-host",
                5432,
                "testdb",
                "testuser",
                "testpass",
                SslMode::Prefer,
            ));
            store.save(&profile2, PasswordUpdate::UseInput).unwrap();

            let all = store.list_profiles().unwrap();
            assert_eq!(all.len(), 2);
            assert!(all.iter().any(|p| p.name.as_str() == "First"));
            assert!(all.iter().any(|p| {
                p.name.as_str() == "Second"
                    && p.config
                        .as_postgres()
                        .is_some_and(|config| config.host == "updated-host")
            }));
        }
    }
    mod responsiveness {
        use super::*;
        use std::sync::mpsc;
        use std::time::Duration;

        struct PausedSecretStore {
            operation: &'static str,
            entered: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
            inner: Arc<TestSecretStore>,
        }

        impl PausedSecretStore {
            fn pause(&self, operation: &str) -> Result<(), SecretStoreError> {
                if self.operation == operation {
                    self.entered.send(()).unwrap();
                    self.release
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(3))
                        .unwrap();
                    return Err(SecretStoreError::TimedOut);
                }
                Ok(())
            }
        }

        impl SecretStore for PausedSecretStore {
            fn set(&self, reference: &str, secret: &str) -> Result<(), SecretStoreError> {
                self.pause("set")?;
                self.inner.set(reference, secret)
            }
            fn get(&self, reference: &str) -> Result<String, SecretStoreError> {
                self.pause("get")?;
                self.inner.get(reference)
            }
            fn delete(&self, reference: &str) -> Result<(), SecretStoreError> {
                self.pause("delete")?;
                self.inner.delete(reference)
            }
        }

        struct ConcurrentEditStore {
            path: PathBuf,
            inner: Arc<TestSecretStore>,
        }

        impl SecretStore for ConcurrentEditStore {
            fn set(&self, reference: &str, secret: &str) -> Result<(), SecretStoreError> {
                self.inner.set(reference, secret)?;
                let _guard = app_config_file::lock(self.path.parent().unwrap()).unwrap();
                let mut config: ConnectionConfigFile =
                    toml::from_str(&fs::read_to_string(&self.path).unwrap()).unwrap();
                config.connections[0].name = "Concurrent edit".into();
                config.theme = Some("light".into());
                fs::write(&self.path, toml::to_string(&config).unwrap()).unwrap();
                Ok(())
            }
            fn get(&self, reference: &str) -> Result<String, SecretStoreError> {
                self.inner.get(reference)
            }
            fn delete(&self, reference: &str) -> Result<(), SecretStoreError> {
                self.inner.delete(reference)
            }
        }

        #[test]
        fn concurrent_connection_edit_rejects_stale_commit_and_cleans_new_secret() {
            let temp = TempDir::new().unwrap();
            let inner = Arc::new(TestSecretStore::default());
            let initial = TomlConfigStore {
                config_dir: temp.path().into(),
                secret_store: inner.clone(),
            };
            let profile = make_test_profile("Fixture");
            initial.save(&profile, PasswordUpdate::UseInput).unwrap();
            let reference = stored_reference(&initial);
            let store = TomlConfigStore {
                config_dir: temp.path().into(),
                secret_store: Arc::new(ConcurrentEditStore {
                    path: initial.storage_path(),
                    inner: inner.clone(),
                }),
            };

            let result = store.save(&profile, PasswordUpdate::UseInput);

            assert!(matches!(
                result,
                Err(ConnectionStoreError::ConcurrentModification)
            ));
            let config = initial.read::<ConnectionStoreError>().unwrap().unwrap();
            assert_eq!(config.connections[0].name, "Concurrent edit");
            assert_eq!(config.theme.as_deref(), Some("light"));
            assert_eq!(
                config.connections[0].password_ref.as_deref(),
                Some(reference.as_str())
            );
            assert_eq!(inner.values.lock().unwrap().len(), 1);
        }

        #[test]
        fn separate_settings_writer_preserves_the_updated_password() {
            const CHILD_DIR: &str = "SABIQL_CONFIG_SETTINGS_WRITER";
            if let Some(dir) = std::env::var_os(CHILD_DIR) {
                let store = TomlConfigStore::with_config_dir(dir.into());
                for _ in 0..32 {
                    outbound::SettingsStore::save(
                        &store,
                        AppSettings {
                            theme_id: ThemeId::Light,
                            ..AppSettings::default()
                        },
                    )
                    .unwrap();
                }
                return;
            }

            let temp = TempDir::new().unwrap();
            let secrets = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp, secrets.clone());
            let mut profile = make_test_profile("Fixture");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let mut writer = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("adapters::config_store::tests::responsiveness::separate_settings_writer_preserves_the_updated_password")
                .env(CHILD_DIR, temp.path())
                .spawn().unwrap();

            for revision in 0..32 {
                let ConnectionConfig::PostgreSQL(config) = &mut profile.config else {
                    unreachable!()
                };
                config.password = format!("replacement-{revision}");
                store.save(&profile, PasswordUpdate::UseInput).unwrap();
            }
            assert!(writer.wait().unwrap().success());

            let reopened = store_with_secret_store(&temp, secrets);
            assert_eq!(reopened.load_settings().unwrap().theme_id, ThemeId::Light);
            let saved = reopened.find_by_id(&profile.id).unwrap().unwrap();
            assert_eq!(
                saved.profile.config.as_postgres().unwrap().password,
                "replacement-31"
            );
        }

        #[test]
        fn settings_save_remains_responsive_during_secret_timeout() {
            for operation in ["get", "set", "delete"] {
                let temp = TempDir::new().unwrap();
                let inner = Arc::new(TestSecretStore::default());
                let initial = TomlConfigStore {
                    config_dir: temp.path().into(),
                    secret_store: inner.clone(),
                };
                let profile = make_test_profile("Fixture");
                initial.save(&profile, PasswordUpdate::UseInput).unwrap();
                let reference = stored_reference(&initial);
                let (entered_tx, entered_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let store = TomlConfigStore {
                    config_dir: temp.path().into(),
                    secret_store: Arc::new(PausedSecretStore {
                        operation,
                        entered: entered_tx,
                        release: Mutex::new(release_rx),
                        inner,
                    }),
                };
                let worker = std::thread::spawn(move || match operation {
                    "get" => {
                        let loaded = store.find_by_id(&profile.id)?.unwrap();
                        assert_eq!(
                            loaded.password_read_failure,
                            Some(SecretStoreFailure::TimedOut)
                        );
                        Ok(())
                    }
                    "set" => store.save(&profile, PasswordUpdate::UseInput),
                    _ => store.delete(&profile.id),
                });
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let config_dir = temp.path().to_owned();
                let (saved_tx, saved_rx) = mpsc::channel();
                let settings = std::thread::spawn(move || {
                    let store = TomlConfigStore::with_config_dir(config_dir);
                    outbound::SettingsStore::save(
                        &store,
                        AppSettings {
                            theme_id: ThemeId::Light,
                            ..AppSettings::default()
                        },
                    )
                    .unwrap();
                    saved_tx.send(()).unwrap();
                });

                let responsive = saved_rx.recv_timeout(Duration::from_millis(500)).is_ok();
                release_tx.send(()).unwrap();
                let result = worker.join().unwrap();
                settings.join().unwrap();

                assert!(responsive, "settings blocked during {operation}");
                let config = initial.read::<ConnectionStoreError>().unwrap().unwrap();
                assert_eq!(config.theme.as_deref(), Some("light"));
                if operation == "delete" {
                    assert!(matches!(
                        result,
                        Err(ConnectionStoreError::CleanupIncomplete(
                            SecretStoreFailure::TimedOut
                        ))
                    ));
                    assert!(config.connections.is_empty());
                } else {
                    if operation == "get" {
                        result.unwrap();
                    } else {
                        assert!(matches!(
                            result,
                            Err(ConnectionStoreError::SecretStore(
                                SecretStoreFailure::TimedOut
                            ))
                        ));
                    }
                    assert_eq!(
                        config.connections[0].password_ref.as_deref(),
                        Some(reference.as_str())
                    );
                }
            }
        }
    }

    mod uncertain_cleanup {
        use super::*;

        #[test]
        fn committed_delete_with_lost_response_keeps_saved_replacement_usable() {
            for failure in [
                SecretStoreError::TimedOut,
                SecretStoreError::OperationFailed,
            ] {
                let temp = TempDir::new().unwrap();
                let secrets = Arc::new(RecordingSecretStore::default());
                let store = store_with_secret_store(&temp, secrets.clone());
                let mut profile = make_test_profile("Fixture");
                store.save(&profile, PasswordUpdate::UseInput).unwrap();
                let old_reference = stored_reference(&store);
                profile.config = ConnectionConfig::PostgreSQL(PostgresConnectionConfig::new(
                    "localhost",
                    5432,
                    "testdb",
                    "testuser",
                    "replacement",
                    SslMode::Prefer,
                ));
                secrets.state.lock().unwrap().delete_then_error = Some(failure);

                let result = store.save(&profile, PasswordUpdate::UseInput);

                assert!(matches!(
                    result,
                    Err(ConnectionStoreError::CleanupIncomplete(_))
                ));
                let new_reference = stored_reference(&store);
                assert_ne!(old_reference, new_reference);
                assert_eq!(secrets.get(&old_reference), Err(SecretStoreError::NoEntry));
                assert_eq!(secrets.get(&new_reference).unwrap(), "replacement");
                assert_eq!(
                    store
                        .find_by_id(&profile.id)
                        .unwrap()
                        .unwrap()
                        .profile
                        .config
                        .as_postgres()
                        .unwrap()
                        .password,
                    "replacement"
                );
                let reopened = store_with_secret_store(&temp, secrets);
                assert_eq!(
                    reopened
                        .find_by_id(&profile.id)
                        .unwrap()
                        .unwrap()
                        .profile
                        .config
                        .as_postgres()
                        .unwrap()
                        .password,
                    "replacement"
                );
            }
        }

        #[test]
        fn committed_delete_with_lost_response_never_restores_dangling_connection() {
            for failure in [
                SecretStoreError::TimedOut,
                SecretStoreError::OperationFailed,
            ] {
                let temp = TempDir::new().unwrap();
                let secrets = Arc::new(RecordingSecretStore::default());
                let store = store_with_secret_store(&temp, secrets.clone());
                let profile = make_test_profile("Fixture");
                store.save(&profile, PasswordUpdate::UseInput).unwrap();
                let reference = stored_reference(&store);
                secrets.state.lock().unwrap().delete_then_error = Some(failure);

                let result = store.delete(&profile.id);

                assert!(matches!(
                    result,
                    Err(ConnectionStoreError::CleanupIncomplete(_))
                ));
                assert_eq!(secrets.get(&reference), Err(SecretStoreError::NoEntry));
                assert!(store.list_profiles().unwrap().is_empty());
                assert!(
                    store_with_secret_store(&temp, secrets)
                        .list_profiles()
                        .unwrap()
                        .is_empty()
                );
            }
        }
    }

    mod compatibility {
        use super::*;
        use crate::domain::connection::ConnectionName;

        #[test]
        fn missing_secret_reference_survives_unrelated_edit_even_if_secret_reappears() {
            let temp = TempDir::new().unwrap();
            let secrets = Arc::new(RecordingSecretStore::default());
            let store = store_with_secret_store(&temp, secrets.clone());
            let profile = make_test_profile("Fixture");
            store.save(&profile, PasswordUpdate::UseInput).unwrap();
            let reference = stored_reference(&store);
            secrets.state.lock().unwrap().values.remove(&reference);
            let mut loaded = store.find_by_id(&profile.id).unwrap().unwrap();
            loaded.profile.name = ConnectionName::new("Renamed").unwrap();
            secrets.set(&reference, "restored fake password").unwrap();

            store
                .save(
                    &loaded.profile,
                    PasswordUpdate::KeepStored(loaded.credential_revision.clone()),
                )
                .unwrap();

            assert_eq!(stored_reference(&store), reference);
            assert_eq!(secrets.get(&reference).unwrap(), "restored fake password");
            assert_eq!(store.list_profiles().unwrap()[0].name.as_str(), "Renamed");
        }

        #[test]
        fn passwordless_save_preserves_each_readable_version_and_new_files_use_v3() {
            for version in [2, 3, 4] {
                let temp = TempDir::new().unwrap();
                let store = store_with_test_secret_store(temp.path().into());
                fs::write(
                    store.storage_path(),
                    format!("version = {version}\nconnections = []\n"),
                )
                .unwrap();
                let profile = ConnectionProfile::new_postgres(
                    "Fixture",
                    "localhost",
                    5432,
                    "db",
                    "user",
                    "",
                    SslMode::Prefer,
                )
                .unwrap();

                store.save(&profile, PasswordUpdate::UseInput).unwrap();

                assert_eq!(
                    store
                        .read::<ConnectionStoreError>()
                        .unwrap()
                        .unwrap()
                        .version,
                    version
                );
            }
            assert_eq!(ConnectionConfigFile::default().version, 3);
        }

        #[test]
        fn unsupported_store_does_not_rewrite_legacy_plaintext() {
            let temp = TempDir::new().unwrap();
            let secrets = Arc::new(RecordingSecretStore::default());
            secrets.set_error(SecretStoreError::UnsupportedPlatform);
            let store = store_with_secret_store(&temp, secrets);
            let original = "version = 3\n[[connections]]\nid = 'legacy'\nname = 'Fixture'\ndatabase = 'db'\npassword = 'fake legacy secret'\n";
            fs::write(store.storage_path(), original).unwrap();
            let profile = store
                .find_by_id(&ConnectionId::from_string("legacy"))
                .unwrap()
                .unwrap()
                .profile;

            let error = store.save(&profile, PasswordUpdate::UseInput).unwrap_err();

            assert!(error.to_string().contains("unsupported"));
            assert!(error.to_string().contains("--connection-env"));
            assert!(!error.to_string().contains("fake legacy secret"));
            assert_eq!(fs::read_to_string(store.storage_path()).unwrap(), original);
        }
    }
}
#[cfg(test)]
mod settings_tests {
    use crate::config::ConnectionConfigFile;
    use std::fs;

    use super::TomlConfigStore;
    use super::app_config_file::CONFIG_FILE_NAME;
    use crate::app::model::shared::settings::{ClipboardBackend, IconMode, KeymapPreset};
    use crate::app::model::shared::theme_id::ThemeId;
    use crate::app::ports::outbound::{AppSettings, SettingsStore, SettingsStoreError};
    use tempfile::TempDir;

    #[rstest::rstest]
    #[case(None, ClipboardBackend::Auto)]
    #[case(Some("auto"), ClipboardBackend::Auto)]
    #[case(Some("native"), ClipboardBackend::Native)]
    #[case(Some("osc52"), ClipboardBackend::Osc52)]
    fn clipboard_settings_survive_restart_without_version_upgrade(
        #[case] value: Option<&str>,
        #[case] expected: ClipboardBackend,
    ) {
        let dir = TempDir::new().unwrap();
        let backend = value.map_or_else(String::new, |v| format!("clipboard_backend = {v:?}\n"));
        fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            format!("version = 3\n{backend}connections = []\n"),
        )
        .unwrap();
        let store = TomlConfigStore::with_config_dir(dir.path().to_path_buf());
        let mut settings = store.load_settings().unwrap();
        assert_eq!(settings.clipboard_backend, expected);
        settings.clipboard_backend = ClipboardBackend::Osc52;
        store.save(settings).unwrap();
        let restarted = TomlConfigStore::with_config_dir(dir.path().to_path_buf());
        assert_eq!(
            restarted.load_settings().unwrap().clipboard_backend,
            ClipboardBackend::Osc52
        );
        let config: ConnectionConfigFile =
            toml::from_str(&fs::read_to_string(dir.path().join(CONFIG_FILE_NAME)).unwrap())
                .unwrap();
        assert_eq!(config.version, 3);
    }

    #[test]
    fn unknown_clipboard_backend_is_rejected() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            "version = 3\nclipboard_backend = \"invalid\"\nconnections = []\n",
        )
        .unwrap();
        let store = TomlConfigStore::with_config_dir(dir.path().to_path_buf());

        assert!(store.load_settings().is_err());
    }

    #[test]
    fn saving_ui_settings_preserves_explicit_clipboard_backend() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            "version = 3\nclipboard_backend = \"osc52\"\nconnections = []\n",
        )
        .unwrap();
        let store = TomlConfigStore::with_config_dir(dir.path().to_path_buf());

        store.save(store.load_settings().unwrap()).unwrap();

        let content = fs::read_to_string(dir.path().join(CONFIG_FILE_NAME)).unwrap();
        let config: ConnectionConfigFile = toml::from_str(&content).unwrap();
        assert_eq!(config.clipboard_backend.as_deref(), Some("osc52"));
    }

    #[test]
    fn missing_file_returns_default_settings() {
        let temp_dir = TempDir::new().unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        let settings = store.load_settings().unwrap();

        assert_eq!(settings.icon_mode, IconMode::Unicode);
        assert_eq!(settings.theme_id, ThemeId::Default);
        assert_eq!(settings.keymap_preset, KeymapPreset::Default);
    }

    #[test]
    fn save_and_load_round_trips_settings() {
        let temp_dir = TempDir::new().unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        store
            .save(AppSettings {
                clipboard_backend: ClipboardBackend::Auto,
                theme_id: ThemeId::Light,
                icon_mode: IconMode::NerdFont,
                keymap_preset: KeymapPreset::Ide,
            })
            .unwrap();

        let settings = store.load_settings().unwrap();
        assert_eq!(settings.icon_mode, IconMode::NerdFont);
        assert_eq!(settings.theme_id, ThemeId::Light);
        assert_eq!(settings.keymap_preset, KeymapPreset::Ide);
    }

    #[test]
    fn save_preserves_existing_connections() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(
            temp_dir.path().join(CONFIG_FILE_NAME),
            r#"version = 2

[[connections]]
id = "test-id"
name = "Test"
host = "localhost"
port = 5432
database = "testdb"
username = "testuser"
password = "testpass"
ssl_mode = "prefer"
"#,
        )
        .unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        store
            .save(AppSettings {
                clipboard_backend: ClipboardBackend::Auto,
                theme_id: ThemeId::Light,
                icon_mode: IconMode::NerdFont,
                keymap_preset: KeymapPreset::Ide,
            })
            .unwrap();

        let content = fs::read_to_string(temp_dir.path().join(CONFIG_FILE_NAME)).unwrap();
        assert!(content.contains("theme = \"light\""));
        assert!(content.contains("keymap_preset = \"ide\""));
        assert!(content.contains("[[connections]]"));
        assert!(content.contains("name = \"Test\""));
    }

    #[test]
    fn invalid_toml_falls_back_to_default() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join(CONFIG_FILE_NAME), "not = [").unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        let settings = store.load_settings().unwrap();

        assert_eq!(settings.theme_id, ThemeId::Default);
        assert_eq!(settings.keymap_preset, KeymapPreset::Default);
    }

    #[test]
    fn unknown_theme_falls_back_to_default() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(
            temp_dir.path().join(CONFIG_FILE_NAME),
            "version = 2\ntheme = \"terminal\"\nconnections = []\n",
        )
        .unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        let settings = store.load_settings().unwrap();

        assert_eq!(settings.theme_id, ThemeId::Default);
        assert_eq!(settings.keymap_preset, KeymapPreset::Default);
    }

    #[test]
    fn missing_display_settings_use_defaults() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(
            temp_dir.path().join(CONFIG_FILE_NAME),
            "version = 2\nconnections = []\n",
        )
        .unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        let settings = store.load_settings().unwrap();

        assert_eq!(settings.icon_mode, IconMode::Unicode);
        assert_eq!(settings.theme_id, ThemeId::Default);
        assert_eq!(settings.keymap_preset, KeymapPreset::Default);
    }

    #[test]
    fn configured_icon_modes_override_the_default() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(CONFIG_FILE_NAME);
        let store = TomlConfigStore::with_config_dir(dir.path().to_owned());

        for mode in IconMode::ALL {
            let value = mode.config_value();
            fs::write(
                &path,
                format!("version = 2\nconnections = []\nicon_mode = \"{value}\"\n"),
            )
            .unwrap();

            assert_eq!(store.load_settings().unwrap().icon_mode, mode);
        }
    }

    #[test]
    fn unknown_keymap_preset_falls_back_to_default() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(
            temp_dir.path().join(CONFIG_FILE_NAME),
            "version = 2\nkeymap_preset = \"vim\"\nconnections = []\n",
        )
        .unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        let settings = store.load_settings().unwrap();

        assert_eq!(settings.keymap_preset, KeymapPreset::Default);
    }

    #[test]
    fn save_invalid_toml_returns_error_without_overwriting_file() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join(CONFIG_FILE_NAME);
        fs::write(&path, "not = [").unwrap();
        let store = TomlConfigStore::with_config_dir(temp_dir.path().to_path_buf());

        let result = store.save(AppSettings {
            clipboard_backend: ClipboardBackend::Auto,
            theme_id: ThemeId::Light,
            icon_mode: IconMode::NerdFont,
            keymap_preset: KeymapPreset::Default,
        });

        assert!(matches!(
            result,
            Err(SettingsStoreError::TomlDeserialize(_))
        ));
        assert_eq!(fs::read_to_string(path).unwrap(), "not = [");
    }
}
