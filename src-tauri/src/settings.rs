//! Einstellungen der App, gespeichert als JSON im Datenordner.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::automation::Rule;
use crate::monitor::MonitorError;

pub const DEFAULT_PORT: u16 = 47800;
const MAX_NAME_LENGTH: usize = 40;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MonitorSettings {
    /// Eingang, an dem dieser PC hängt.
    pub pc_input: Option<u8>,
    /// Eingang des anderen Rechners, Ziel des Hotkeys.
    pub other_input: Option<u8>,
    pub rule: bool,
    /// Eigene Namen der Eingänge.
    pub input_names: BTreeMap<u8, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApiSettings {
    pub enabled: bool,
    pub port: u16,
    pub key: String,
}

impl Default for ApiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            port: DEFAULT_PORT,
            key: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub monitors: BTreeMap<String, MonitorSettings>,
    pub hotkey: Option<String>,
    /// Monitor, den der Hotkey umschaltet.
    pub hotkey_monitor: String,
    pub api: ApiSettings,
}

impl Default for Settings {
    /// Ab Werk ist nur die Regel für den MSI an.
    fn default() -> Self {
        let msi = MonitorSettings {
            pc_input: Some(0x0F),
            other_input: Some(0x10),
            rule: true,
            ..Default::default()
        };
        let lg = MonitorSettings {
            pc_input: Some(0x0F),
            ..Default::default()
        };
        Self {
            monitors: BTreeMap::from([("MSI3CD7".to_string(), msi), ("GSM9E80".to_string(), lg)]),
            hotkey: None,
            hotkey_monitor: "MSI3CD7".to_string(),
            api: ApiSettings::default(),
        }
    }
}

impl Settings {
    pub fn rules(&self) -> Vec<Rule> {
        self.monitors
            .iter()
            .filter(|(_, m)| m.rule)
            .filter_map(|(id, m)| {
                m.pc_input.map(|pc_input| Rule {
                    monitor: id.clone(),
                    pc_input,
                })
            })
            .collect()
    }
}

/// Prüft und bereinigt Eingaben aus der Oberfläche.
pub fn checked(mut monitor: MonitorSettings) -> Result<MonitorSettings, MonitorError> {
    let invalid = |text: &str| Err(MonitorError::InvalidValue(text.to_string()));
    if monitor.rule && monitor.pc_input.is_none() {
        return invalid("the rule needs the input of this PC");
    }
    if monitor.pc_input.is_some() && monitor.pc_input == monitor.other_input {
        return invalid("both computers use the same input");
    }
    for name in monitor.input_names.values_mut() {
        *name = name.trim().chars().take(MAX_NAME_LENGTH).collect();
    }
    monitor.input_names.retain(|_, name| !name.is_empty());
    Ok(monitor)
}

fn new_key() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("random numbers from Windows");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct SettingsStore {
    file: PathBuf,
    current: RwLock<Settings>,
}

impl SettingsStore {
    /// Lädt die Datei. Fehlt sie oder ist sie beschädigt, gelten die Standardwerte.
    pub fn load(file: PathBuf) -> Self {
        let stored = std::fs::read(&file).ok();
        let parsed = stored
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<Settings>(bytes).ok());
        if stored.is_some() && parsed.is_none() {
            // Zum Nachsehen aufheben, statt sie zu überschreiben.
            let _ = std::fs::rename(&file, file.with_extension("damaged"));
        }
        let store = Self {
            file,
            current: RwLock::new(parsed.unwrap_or_default()),
        };
        if store.get().api.key.is_empty() {
            if let Err(error) = store.renew_key() {
                eprintln!("{error}");
                // Ohne Datei gilt der Schlüssel nur bis zum Beenden.
                store.write_lock().api.key = new_key();
            }
        }
        store
    }

    pub fn get(&self) -> Settings {
        self.current
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Ändert und speichert. Schlägt das Speichern fehl, bleibt alles beim Alten.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> Result<Settings, MonitorError> {
        let mut current = self.write_lock();
        let mut next = current.clone();
        change(&mut next);
        let write = || -> std::io::Result<()> {
            if let Some(folder) = self.file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let temporary = self.file.with_extension("tmp");
            std::fs::write(&temporary, serde_json::to_vec_pretty(&next)?)?;
            std::fs::rename(&temporary, &self.file)
        };
        write().map_err(|e| MonitorError::Settings(e.to_string()))?;
        *current = next.clone();
        Ok(next)
    }

    pub fn renew_key(&self) -> Result<Settings, MonitorError> {
        self.update(|s| s.api.key = new_key())
    }

    fn write_lock(&self) -> std::sync::RwLockWriteGuard<'_, Settings> {
        self.current.write().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::TempFile;

    #[test]
    fn only_the_msi_rule_is_on_by_default() {
        let rules = Settings::default().rules();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].monitor, "MSI3CD7");
        assert_eq!(rules[0].pc_input, 0x0F);
        assert_eq!(Settings::default().hotkey, None);
    }

    #[test]
    fn changes_survive_a_restart() {
        let file = TempFile::new();
        let store = SettingsStore::load(file.0.clone());
        let key = store.get().api.key;
        assert_eq!(key.len(), 64);
        store
            .update(|s| {
                let lg = s.monitors.get_mut("GSM9E80").unwrap();
                lg.rule = true;
                lg.input_names.insert(0x11, "Konsole".to_string());
            })
            .unwrap();
        let again = SettingsStore::load(file.0.clone());
        assert_eq!(again.get(), store.get());
        assert_eq!(again.get().api.key, key);
        assert_eq!(again.get().rules().len(), 2);
    }

    #[test]
    fn damaged_file_gives_defaults() {
        let file = TempFile::new();
        std::fs::create_dir_all(file.0.parent().unwrap()).unwrap();
        std::fs::write(&file.0, "{ broken").unwrap();
        let settings = SettingsStore::load(file.0.clone()).get();
        assert_eq!(settings.monitors, Settings::default().monitors);
        assert!(file.0.with_extension("damaged").exists());
    }

    #[test]
    fn missing_fields_use_defaults() {
        let file = TempFile::new();
        std::fs::create_dir_all(file.0.parent().unwrap()).unwrap();
        std::fs::write(&file.0, r#"{"hotkey":"Ctrl+Alt+M"}"#).unwrap();
        let settings = SettingsStore::load(file.0.clone()).get();
        assert_eq!(settings.hotkey.as_deref(), Some("Ctrl+Alt+M"));
        assert_eq!(settings.api.port, DEFAULT_PORT);
        assert_eq!(settings.rules().len(), 1);
    }

    #[test]
    fn renewed_key_replaces_the_old_one() {
        let file = TempFile::new();
        let store = SettingsStore::load(file.0.clone());
        let old = store.get().api.key;
        assert_ne!(store.renew_key().unwrap().api.key, old);
    }

    #[test]
    fn contradictory_monitor_settings_are_rejected() {
        let rule_without_input = MonitorSettings {
            rule: true,
            ..Default::default()
        };
        assert!(checked(rule_without_input).is_err());
        let same_input = MonitorSettings {
            pc_input: Some(0x0F),
            other_input: Some(0x0F),
            ..Default::default()
        };
        assert!(checked(same_input).is_err());
        let names = MonitorSettings {
            input_names: BTreeMap::from([(0x0F, "  PC ".to_string()), (0x10, " ".to_string())]),
            ..Default::default()
        };
        let names = checked(names).unwrap().input_names;
        assert_eq!(names, BTreeMap::from([(0x0F, "PC".to_string())]));
    }
}
