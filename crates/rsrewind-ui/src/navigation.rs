//! Single viewer per data folder. Only the latest navigation request matters.
//! This mailbox accepts no executable, path, transcript, or recorder command.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Front,
    Settings,
    At(i64),
}

pub fn route(root: &Path, settings: bool, at_ms: Option<i64>) -> io::Result<Option<File>> {
    fs::create_dir_all(root)?;
    let owner = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("viewer.lock"))?;
    let active = match owner.try_lock() {
        Ok(()) => Some(owner),
        Err(fs::TryLockError::WouldBlock) => None,
        Err(fs::TryLockError::Error(e)) => return Err(e),
    };
    let request = if settings {
        "settings".to_owned()
    } else {
        at_ms.map_or_else(|| "front".to_owned(), |at| at.to_string())
    };
    let temp = root.join(format!(".navigate-{}", std::process::id()));
    let mut file = File::create_new(&temp)?;
    file.write_all(request.as_bytes())?;
    drop(file);
    let path = root.join("viewer.request");
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(temp);
        return Err(error);
    }
    Ok(active)
}

pub fn receive(root: &Path) -> Option<Target> {
    let path = root.join("viewer.request");
    let reading = root.join("viewer.reading");
    fs::rename(path, &reading).ok()?;
    let meta = fs::symlink_metadata(&reading).ok()?;
    if !meta.is_file() || meta.len() > 24 {
        return None;
    }
    let mut value = String::new();
    File::open(&reading)
        .ok()?
        .take(25)
        .read_to_string(&mut value)
        .ok()?;
    fs::remove_file(reading).ok()?;
    match value.as_str() {
        "settings" => Some(Target::Settings),
        "front" => Some(Target::Front),
        s => s
            .parse::<i64>()
            .ok()
            .filter(|v| (0..=253_402_300_799_999).contains(v))
            .map(Target::At),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn second_launch_only_navigates_in_the_same_store() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let first = route(root.path(), false, None)?;
        assert!(first.is_some());
        assert!(route(root.path(), false, Some(123))?.is_none());
        assert_eq!(receive(root.path()), Some(Target::At(123)));
        assert_eq!(receive(root.path()), None);
        fs::write(root.path().join("viewer.request"), "start")?;
        assert_eq!(receive(root.path()), None);
        Ok(())
    }
}
