//! Conflict checked, comment preserving edits to `config.toml`.

use crate::Config;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item};

#[derive(Debug, thiserror::Error)]
pub enum ConfigEditError {
    #[error("could not read config: {0}")]
    Read(#[source] std::io::Error),
    #[error("config changed since Settings opened; reload and review the current values")]
    Conflict,
    #[error("config is invalid: {0}")]
    Invalid(String),
    #[error("another settings edit is in progress")]
    Busy,
    #[error("could not write config: {0}")]
    Write(#[source] std::io::Error),
}

/// Reads a config snapshot for a settings editor. A missing file is the default config.
pub fn read_config(path: &Path) -> Result<(String, Config), ConfigEditError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(ConfigEditError::Read(error)),
    };
    let config = Config::parse(&text).map_err(ConfigEditError::Invalid)?;
    Ok((text, config))
}

/// Replaces typed settings while retaining comments and layout in untouched parts of the file.
/// `expected_text` must be the exact snapshot read when editing began; a second editor or CLI
/// change causes a conflict instead of silently overwriting it.
pub fn edit_config(
    path: &Path,
    expected_text: &str,
    updated: &Config,
) -> Result<String, ConfigEditError> {
    updated.validate().map_err(ConfigEditError::Invalid)?;
    let lock_path = sidecar(path, ".lock");
    let _lock = EditLock::acquire(&lock_path)?;

    let (current_text, before) = read_config(path)?;
    if current_text != expected_text {
        return Err(ConfigEditError::Conflict);
    }
    let mut current_doc = if current_text.is_empty() {
        DocumentMut::new()
    } else {
        current_text
            .parse::<DocumentMut>()
            .map_err(|error| ConfigEditError::Invalid(format!("{}: {error}", path.display())))?
    };
    let desired_text = toml::to_string_pretty(updated)
        .map_err(|error| ConfigEditError::Invalid(error.to_string()))?;
    let desired_doc = desired_text
        .parse::<DocumentMut>()
        .map_err(|error| ConfigEditError::Invalid(error.to_string()))?;
    // Compare the two typed documents first. Only write values the editor
    // actually changed. In particular, don't materialize omitted defaults.
    let previous = toml::to_string_pretty(&before)
        .map_err(|e| ConfigEditError::Invalid(e.to_string()))?
        .parse::<DocumentMut>()
        .map_err(|e| ConfigEditError::Invalid(e.to_string()))?;
    for (section, next) in desired_doc.iter() {
        let (Some(prior), Some(next)) = (
            previous.get(section).and_then(Item::as_table),
            next.as_table(),
        ) else {
            continue;
        };
        for (key, value) in next {
            if prior
                .get(key)
                .is_some_and(|v| v.to_string() == value.to_string())
            {
                continue;
            }
            let table = current_doc
                .entry(section)
                .or_insert(Item::Table(toml_edit::Table::new()))
                .as_table_like_mut()
                .ok_or_else(|| ConfigEditError::Invalid(format!("invalid section {section}")))?;
            let mut changed = value.clone();
            if let (Some(old), Some(updated)) = (
                table.get(key).and_then(Item::as_value),
                changed.as_value_mut(),
            ) {
                *updated.decor_mut() = old.decor().clone();
            }
            table.insert(key, changed);
        }
        if let Some(table) = current_doc
            .get_mut(section)
            .and_then(Item::as_table_like_mut)
        {
            for (key, _) in prior {
                if !next.contains_key(key) {
                    table.remove(key);
                }
            }
        }
    }
    let new_text = current_doc.to_string();
    let after = Config::parse(&new_text).map_err(ConfigEditError::Invalid)?;
    if &after != updated {
        return Err(ConfigEditError::Invalid(
            "edited document does not match requested settings".into(),
        ));
    }
    if before == after {
        return Ok(current_text);
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(ConfigEditError::Write)?;
    }
    // Check once more immediately before replacement to catch external editors that do not use
    // our lock file. The final rename is atomic on the supported local filesystems.
    let latest = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(ConfigEditError::Read(error)),
    };
    if latest != expected_text {
        return Err(ConfigEditError::Conflict);
    }

    replace_atomically(path, &new_text)?;
    Ok(new_text)
}

pub(crate) fn replace_atomically(path: &Path, text: &str) -> Result<(), ConfigEditError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(ConfigEditError::Write)?;
    }
    let temp_path = sidecar(path, &format!(".{}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp_path).map_err(ConfigEditError::Write)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp_path, path)?;
        if let Some(parent) = path.parent()
            && let Ok(directory) = File::open(parent)
        {
            let _ = directory.sync_all();
        }
        Ok::<(), std::io::Error>(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result.map_err(ConfigEditError::Write)
}

pub(crate) fn reconcile_tables(existing: &mut toml_edit::Table, desired: &toml_edit::Table) {
    let desired_keys: Vec<String> = desired.iter().map(|(key, _)| key.to_owned()).collect();
    for key in desired_keys {
        if let Some(desired_value) = desired.get(&key) {
            if let Some(existing_value) = existing.get_mut(&key) {
                reconcile_item(existing_value, desired_value);
            } else {
                existing.insert(&key, desired_value.clone());
            }
        }
    }
    let obsolete: Vec<String> = existing
        .iter()
        .map(|(key, _)| key.to_owned())
        .filter(|key| desired.get(key).is_none())
        .collect();
    for key in obsolete {
        existing.remove(&key);
    }
}

fn reconcile_item(existing: &mut Item, desired: &Item) {
    if let (Some(existing_table), Some(desired_table)) =
        (existing.as_table_like_mut(), desired.as_table_like())
    {
        let desired_keys: Vec<String> = desired_table
            .iter()
            .map(|(key, _)| key.to_owned())
            .collect();
        for key in desired_keys {
            if let Some(desired_value) = desired_table.get(&key) {
                if let Some(existing_value) = existing_table.get_mut(&key) {
                    reconcile_item(existing_value, desired_value);
                } else {
                    existing_table.insert(&key, desired_value.clone());
                }
            }
        }
        let obsolete: Vec<String> = existing_table
            .iter()
            .map(|(key, _)| key.to_owned())
            .filter(|key| desired_table.get(key).is_none())
            .collect();
        for key in obsolete {
            existing_table.remove(&key);
        }
    } else {
        *existing = desired.clone();
    }
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}{suffix}"))
}

pub(crate) struct EditLock {
    _owner: File,
}

impl EditLock {
    pub(crate) fn acquire(path: &Path) -> Result<Self, ConfigEditError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(ConfigEditError::Write)?;
        }
        let owner = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(ConfigEditError::Write)?;
        owner.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => ConfigEditError::Busy,
            fs::TryLockError::Error(e) => ConfigEditError::Write(e),
        })?;
        Ok(Self { _owner: owner })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_editor_and_parallel_writers_cannot_overwrite_rules()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("config.toml");
        let raw = "[capture]\nfps_candidate = 0.1 # ten seconds\n[privacy]\nexcluded_title_patterns = ['one, two'] # keep\n";
        fs::write(&path, raw)?;
        let (_, mut config) = read_config(&path)?;
        config.capture.fps_candidate = 0.2;
        let lock = EditLock::acquire(&sidecar(&path, ".lock"))?;
        assert!(matches!(
            edit_config(&path, raw, &config),
            Err(ConfigEditError::Busy)
        ));
        drop(lock);
        let written = edit_config(&path, raw, &config)?;
        assert_eq!(written, raw.replace("0.1", "0.2"));
        assert!(matches!(
            edit_config(&path, raw, &config),
            Err(ConfigEditError::Conflict)
        ));
        Ok(())
    }
}
