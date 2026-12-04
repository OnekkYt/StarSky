//! Commit prepared resources without deleting the last installation before the rename succeeds.
use std::{fs, path::Path};

/// APK updates may remove/rename original Java sources. Do not leave those in
/// the bundle key, but retain the preparer's independent `.local` work cache.
pub(super) fn reset_kit_sources(dir: &Path) -> Result<(), String> {
    for name in ["mods", "crates", "exporters"] {
        let path = dir.join(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                let result = if metadata.is_dir() && !metadata.is_symlink() {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };
                result.map_err(|e| format!("Cannot refresh preparer sources: {e}"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn copy_dir_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_dir_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if meta.is_file() {
        fs::copy(from, to)?;
        if fs::metadata(to)?.len() != meta.len() {
            return Err(std::io::Error::other(format!(
                "{} came out short",
                to.display()
            )));
        }
    }
    Ok(())
}

fn is_cross_device(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

/// Copy `from` into a staging folder beside `destination` and atomically rename it into place,
/// leaving `from` untouched. Used to mirror prepared resources into persistent shared storage
/// without blocking or risking half-written folders.
pub(super) fn stage_copy(from: &Path, destination: &Path) -> Result<(), String> {
    if from == destination {
        return Ok(());
    }
    if !from.is_dir() {
        return Err(format!(
            "Source resource folder missing: {}",
            from.display()
        ));
    }
    let parent = destination
        .parent()
        .ok_or("Resource folder has no parent")?;
    let name = destination
        .file_name()
        .ok_or("Resource folder has no name")?
        .to_string_lossy();
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let staging = parent.join(format!(".{name}.starling-staging"));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    if let Err(err) = copy_dir_tree(from, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("Cannot stage resources copy: {err}"));
    }
    let _ = fs::write(staging.join(".nomedia"), b"");
    let res = activate(&staging, destination);
    if res.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    res
}

pub(super) fn activate(made: &Path, destination: &Path) -> Result<(), String> {
    if made == destination {
        return Ok(());
    }
    let parent = destination
        .parent()
        .ok_or("Resource folder has no parent")?;
    let name = destination
        .file_name()
        .ok_or("Resource folder has no name")?
        .to_string_lossy();
    let backup = parent.join(format!(".{name}.starling-previous"));
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    // Recover a stop between moving the old folder and publishing the new one.
    if backup.exists() && !destination.exists() {
        fs::rename(&backup, destination)
            .map_err(|e| format!("Cannot restore previous resources: {e}"))?;
    }
    if backup.exists() {
        fs::remove_dir_all(&backup)
            .map_err(|e| format!("Cannot retire previous resource backup: {e}"))?;
    }
    let previous = destination.exists();
    if previous {
        fs::rename(destination, &backup)
            .map_err(|e| format!("Cannot preserve previous resources: {e}"))?;
    }
    let publish = match fs::rename(made, destination) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device(&err) => {
            // Moving from app-private internal storage to shared storage (/storage/emulated/0)
            // crosses filesystems: stage in `destination`'s parent, atomically rename, then clean.
            let staging = parent.join(format!(".{name}.starling-staging"));
            if staging.exists() {
                let _ = fs::remove_dir_all(&staging);
            }
            match copy_dir_tree(made, &staging).and_then(|()| {
                let _ = fs::write(staging.join(".nomedia"), b"");
                fs::rename(&staging, destination)
            }) {
                Ok(()) => {
                    let _ = fs::remove_dir_all(made);
                    Ok(())
                }
                Err(copy_err) => {
                    let _ = fs::remove_dir_all(&staging);
                    Err(copy_err)
                }
            }
        }
        Err(err) => Err(err),
    };
    if let Err(error) = publish {
        if previous && let Err(restore) = fs::rename(&backup, destination) {
            return Err(format!(
                "Cannot activate resources: {error}; previous resources remain at {} (restore failed: {restore})",
                backup.display()
            ));
        }
        return Err(format!(
            "Cannot activate resources: {error}; previous resources preserved"
        ));
    }
    if previous && let Err(error) = fs::remove_dir_all(&backup) {
        log::warn!("Resources installed; old resource backup could not be removed: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn root() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "starling-resource-swap-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }
    #[test]
    fn apk_source_refresh_removes_old_inputs_but_keeps_work_cache() {
        let dir = root();
        for name in ["mods", "crates", "exporters", ".local"] {
            fs::create_dir(dir.join(name)).unwrap();
            fs::write(dir.join(name).join("old"), name).unwrap();
        }
        reset_kit_sources(&dir).unwrap();
        assert_eq!(fs::read(dir.join(".local/old")).unwrap(), b".local");
        for name in ["mods", "crates", "exporters"] {
            assert!(!dir.join(name).exists());
        }
        reset_kit_sources(&dir).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn failed_publish_restores_old_resources_and_a_retry_replaces_them() {
        let dir = root();
        let target = dir.join("resources");
        let made = dir.join("prepared");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("kept"), "old resources").unwrap();
        assert!(activate(&made, &target).is_err());
        assert_eq!(
            fs::read_to_string(target.join("kept")).unwrap(),
            "old resources"
        );
        fs::create_dir(&made).unwrap();
        fs::write(made.join("ready"), "new resources").unwrap();
        activate(&made, &target).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("ready")).unwrap(),
            "new resources"
        );
        assert!(!made.exists());
        assert!(!dir.join(".resources.starling-previous").exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn interrupted_swap_restores_before_a_failed_retry() {
        let dir = root();
        let target = dir.join("resources");
        let backup = dir.join(".resources.starling-previous");
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("kept"), "last working resources").unwrap();
        assert!(activate(&dir.join("missing"), &target).is_err());
        assert_eq!(
            fs::read_to_string(target.join("kept")).unwrap(),
            "last working resources"
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn stage_copy_mirrors_tree_and_preserves_source() {
        let dir = root();
        let src = dir.join("private_resources");
        let dst = dir.join("shared").join(".resources");
        fs::create_dir_all(src.join("assets/minecraft")).unwrap();
        fs::write(src.join("horizon-resources.json"), "{\"ok\":true}").unwrap();
        fs::write(src.join("assets/minecraft/sounds.json"), "{}").unwrap();
        stage_copy(&src, &dst).unwrap();
        assert_eq!(
            fs::read_to_string(dst.join("horizon-resources.json")).unwrap(),
            "{\"ok\":true}"
        );
        assert_eq!(
            fs::read_to_string(dst.join("assets/minecraft/sounds.json")).unwrap(),
            "{}"
        );
        assert!(dst.join(".nomedia").is_file());
        assert!(src.join("horizon-resources.json").is_file());
        fs::remove_dir_all(dir).unwrap();
    }
}
