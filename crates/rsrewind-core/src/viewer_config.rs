//! Presentation-only preferences kept apart from the recorder's strict `config.toml`.

use crate::config_edit::{ConfigEditError, EditLock, reconcile_tables, replace_atomically};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ViewerConfig {
    pub displays: Vec<DisplayOverride>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayOverride {
    /// `this` for the local source, otherwise a full 32-character source id.
    pub source: String,
    /// Full OS device identity, not a short monitor number.
    pub device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i32>,
}

impl ViewerConfig {
    pub fn validate(&self) -> Result<(), String> {
        let mut keys = std::collections::HashSet::new();
        let mut orders = std::collections::HashSet::new();
        for display in &self.displays {
            if display.source != "this" && crate::SourceId::parse(&display.source).is_none() {
                return Err(format!("invalid display source '{}'", display.source));
            }
            if display.device.trim().is_empty() {
                return Err("display device identity must not be blank".into());
            }
            if !keys.insert((display.source.as_str(), display.device.as_str())) {
                return Err(format!(
                    "duplicate display override for '{}'",
                    display.device
                ));
            }
            if let Some(order) = display.order
                && !orders.insert((display.source.as_str(), order))
            {
                return Err(format!(
                    "duplicate display order {order} for source '{}'",
                    display.source
                ));
            }
            if display
                .label
                .as_ref()
                .is_some_and(|label| label.trim().is_empty())
            {
                return Err(
                    "display labels must not be blank; clear the label to use the device name"
                        .into(),
                );
            }
        }
        Ok(())
    }
}

pub fn read(path: &Path) -> Result<(String, ViewerConfig), ConfigEditError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(ConfigEditError::Read(error)),
    };
    let config = if text.is_empty() {
        ViewerConfig::default()
    } else {
        toml::from_str(&text).map_err(|error| ConfigEditError::Invalid(error.to_string()))?
    };
    config.validate().map_err(ConfigEditError::Invalid)?;
    Ok((text, config))
}

pub fn edit(
    path: &Path,
    expected_text: &str,
    updated: &ViewerConfig,
) -> Result<String, ConfigEditError> {
    updated.validate().map_err(ConfigEditError::Invalid)?;
    let lock_path = path.with_file_name(".viewer.toml.lock");
    let _lock = EditLock::acquire(&lock_path)?;
    let (current_text, _) = read(path)?;
    if current_text != expected_text {
        return Err(ConfigEditError::Conflict);
    }
    let mut current_doc = if current_text.is_empty() {
        toml_edit::DocumentMut::new()
    } else {
        current_text
            .parse()
            .map_err(|error| ConfigEditError::Invalid(format!("{error}")))?
    };
    let desired_text = toml::to_string_pretty(updated)
        .map_err(|error| ConfigEditError::Invalid(error.to_string()))?;
    let desired_doc = desired_text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| ConfigEditError::Invalid(error.to_string()))?;
    reconcile_tables(current_doc.as_table_mut(), desired_doc.as_table());
    let new_text = current_doc.to_string();
    let parsed: ViewerConfig =
        toml::from_str(&new_text).map_err(|error| ConfigEditError::Invalid(error.to_string()))?;
    parsed.validate().map_err(ConfigEditError::Invalid)?;
    if &parsed != updated {
        return Err(ConfigEditError::Invalid(
            "edited viewer settings do not match requested values".into(),
        ));
    }
    let (latest, _) = read(path)?;
    if latest != expected_text {
        return Err(ConfigEditError::Conflict);
    }
    replace_atomically(path, &new_text)?;
    Ok(new_text)
}
