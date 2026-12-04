//! Commit prepared resources without deleting the last installation before the rename succeeds,
//! and stream prepared resources to/from ONE sequential uncompressed archive file in shared
//! storage so Android FUSE never stalls copying 10,000 loose files.
use std::{
    fs,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

const ARCHIVE_MAGIC: &[u8; 8] = b"SSRES01\0";
const ARCHIVE_END: &[u8; 8] = b"SSRESEND";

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

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf, u64)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            collect_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(io::Error::other)?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path, meta.len()));
        }
    }
    Ok(())
}

/// Pack a prepared resource directory into ONE uncompressed sequential file (`archive`) via a
/// sibling `.tmp` file + atomic rename. Writing 1 sequential file over Android FUSE takes ~2–4 s
/// instead of 5–10 minutes for 10,000 loose files.
pub(super) fn pack_archive(
    source_dir: &Path,
    archive: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<(), String> {
    if !source_dir.join("horizon-resources.json").is_file() {
        return Err("Prepared resources manifest missing".into());
    }
    let parent = archive.parent().ok_or("Archive path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    collect_files(source_dir, source_dir, &mut files).map_err(|e| e.to_string())?;
    let total_bytes: u64 = files.iter().map(|(_, _, len)| *len).sum();
    let tmp = archive.with_extension("pack.tmp");
    let _ = fs::remove_file(&tmp);

    let write_res = (|| -> io::Result<()> {
        let file = fs::File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(1024 * 1024, file);
        w.write_all(ARCHIVE_MAGIC)?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut done: u64 = 0;
        let mut last_reported: u64 = 0;
        progress(0, total_bytes);
        for (rel, path, expected_len) in &files {
            let rel_bytes = rel.as_bytes();
            let path_len = u32::try_from(rel_bytes.len())
                .map_err(|_| io::Error::other("Relative path too long"))?;
            w.write_all(&path_len.to_le_bytes())?;
            w.write_all(rel_bytes)?;
            w.write_all(&expected_len.to_le_bytes())?;
            let mut src = fs::File::open(path)?;
            let mut remaining = *expected_len;
            while remaining > 0 {
                let want = (remaining as usize).min(buf.len());
                let n = src.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("{} shrank while packing", path.display()),
                    ));
                }
                w.write_all(&buf[..n])?;
                remaining -= n as u64;
                done += n as u64;
                if done.saturating_sub(last_reported) >= 4 * 1024 * 1024 {
                    last_reported = done;
                    progress(done, total_bytes);
                }
            }
        }
        w.write_all(&0u32.to_le_bytes())?;
        w.write_all(ARCHIVE_END)?;
        w.flush()?;
        progress(total_bytes, total_bytes);
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Cannot pack resources backup: {err}"));
    }
    if let Err(err) = fs::rename(&tmp, archive) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Cannot publish resources backup: {err}"));
    }
    Ok(())
}

/// Unpack a single sequential `.resources.pack` file into a staging directory beside `destination`
/// (on fast internal storage) and atomically swap it into `destination`.
pub(super) fn unpack_archive(
    archive: &Path,
    destination: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or("Resource folder has no parent")?;
    let name = destination
        .file_name()
        .ok_or("Resource folder has no name")?
        .to_string_lossy();
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let staging = parent.join(format!(".{name}.starling-restore"));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let read_res = (|| -> io::Result<()> {
        let file = fs::File::open(archive)?;
        let total_bytes = file.metadata()?.len();
        let mut r = BufReader::with_capacity(1024 * 1024, file);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != ARCHIVE_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Not a valid Star sky resources archive",
            ));
        }
        let mut buf = vec![0u8; 256 * 1024];
        let mut done: u64 = 8;
        let mut last_reported: u64 = 0;
        let mut created_dirs = std::collections::HashSet::<PathBuf>::new();
        progress(0, total_bytes);
        loop {
            let mut len_bytes = [0u8; 4];
            r.read_exact(&mut len_bytes)?;
            done += 4;
            let path_len = u32::from_le_bytes(len_bytes) as usize;
            if path_len == 0 {
                let mut end = [0u8; 8];
                r.read_exact(&mut end)?;
                if &end != ARCHIVE_END {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Truncated resources archive footer",
                    ));
                }
                break;
            }
            if path_len > 4096 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid path length in archive",
                ));
            }
            let mut rel_bytes = vec![0u8; path_len];
            r.read_exact(&mut rel_bytes)?;
            done += path_len as u64;
            let rel = String::from_utf8(rel_bytes)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Non-UTF8 path"))?;
            if rel.is_empty()
                || rel.starts_with('/')
                || rel.contains('\\')
                || rel
                    .split('/')
                    .any(|seg| seg.is_empty() || seg == "." || seg == "..")
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unsafe archive path: {rel}"),
                ));
            }
            let mut size_bytes = [0u8; 8];
            r.read_exact(&mut size_bytes)?;
            done += 8;
            let mut remaining = u64::from_le_bytes(size_bytes);
            let out_path = staging.join(&rel);
            if let Some(dir) = out_path.parent()
                && created_dirs.insert(dir.to_path_buf())
            {
                fs::create_dir_all(dir)?;
            }
            let mut out = fs::File::create(&out_path)?;
            while remaining > 0 {
                let want = (remaining as usize).min(buf.len());
                r.read_exact(&mut buf[..want])?;
                out.write_all(&buf[..want])?;
                remaining -= want as u64;
                done += want as u64;
                if done.saturating_sub(last_reported) >= 4 * 1024 * 1024 {
                    last_reported = done;
                    progress(done.min(total_bytes), total_bytes);
                }
            }
        }
        progress(total_bytes, total_bytes);
        if !staging.join("horizon-resources.json").is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Archive missing horizon-resources.json",
            ));
        }
        Ok(())
    })();

    if let Err(err) = read_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("Cannot restore resources backup: {err}"));
    }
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
    if let Err(error) = fs::rename(made, destination) {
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
    fn pack_and_unpack_archive_roundtrips_resources() {
        let dir = root();
        let src = dir.join("private_resources");
        let archive = dir.join("shared").join(".resources.pack");
        let restored = dir.join("restored_resources");
        fs::create_dir_all(src.join("assets/minecraft/sounds")).unwrap();
        fs::write(src.join("horizon-resources.json"), "{\"ok\":true}").unwrap();
        fs::write(src.join("assets/minecraft/sounds.json"), "{\"s\":1}").unwrap();
        fs::write(src.join("assets/minecraft/sounds/a.ogg"), vec![42u8; 4096]).unwrap();

        pack_archive(&src, &archive, &|_, _| {}).unwrap();
        assert!(archive.is_file());
        unpack_archive(&archive, &restored, &|_, _| {}).unwrap();

        assert_eq!(
            fs::read_to_string(restored.join("horizon-resources.json")).unwrap(),
            "{\"ok\":true}"
        );
        assert_eq!(
            fs::read_to_string(restored.join("assets/minecraft/sounds.json")).unwrap(),
            "{\"s\":1}"
        );
        assert_eq!(
            fs::read(restored.join("assets/minecraft/sounds/a.ogg")).unwrap(),
            vec![42u8; 4096]
        );
        let bad = dir.join("shared").join("bad.pack");
        let bytes = fs::read(&archive).unwrap();
        fs::write(&bad, &bytes[..bytes.len() - 4]).unwrap();
        assert!(unpack_archive(&bad, &dir.join("bad_out"), &|_, _| {}).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
