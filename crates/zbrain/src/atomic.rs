//! atomic.rs — sibling temporary files and atomic publication primitives.
//!
//! These helpers centralize the filesystem pattern trusted metadata uses:
//! create a fresh sibling temporary with `O_EXCL`, write and fsync it fully,
//! then either rename it over the target or hard-link it as a create-only
//! target. Temporary files are never truncated or followed through a symlink.

use std::fs::File;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

#[derive(Clone, Copy)]
pub(crate) struct AtomicOptions {
    pub mode: u32,
    pub nofollow: bool,
    pub sync_directory: bool,
}

impl AtomicOptions {
    pub const fn metadata(mode: u32) -> Self {
        Self {
            mode,
            nofollow: false,
            sync_directory: false,
        }
    }
}

pub(crate) struct SiblingTemp {
    pub path: PathBuf,
    pub file: File,
}

pub(crate) fn create_sibling_temp(
    target: &Path,
    options: AtomicOptions,
) -> std::io::Result<SiblingTemp> {
    let dir = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "atomic target has no parent",
        )
    })?;
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "atomic target has no file name",
            )
        })?;
    let file_name = if file_name.len() <= 160 {
        file_name
    } else {
        let digest = Sha256::digest(file_name.as_bytes());
        format!(
            "long-name-{}",
            digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .take(12)
                .collect::<String>()
        )
    };
    for attempt in 0..64 {
        let candidate = dir.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            attempt
        ));
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true).mode(options.mode);
        if options.nofollow {
            open.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        match open.open(&candidate) {
            Ok(file) => {
                if let Err(err) =
                    file.set_permissions(std::fs::Permissions::from_mode(options.mode))
                {
                    drop(file);
                    let _ = std::fs::remove_file(&candidate);
                    return Err(err);
                }
                return Ok(SiblingTemp {
                    path: candidate,
                    file,
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::other("exhausted attempts"))
}

pub(crate) fn write_sibling_temp(temp: &mut SiblingTemp, contents: &[u8]) -> std::io::Result<()> {
    write_sibling_temp_split(temp, contents, |err| err, |err| err)
}

pub(crate) fn write_sibling_temp_split<E>(
    temp: &mut SiblingTemp,
    contents: &[u8],
    write_error: impl FnOnce(std::io::Error) -> E,
    sync_error: impl FnOnce(std::io::Error) -> E,
) -> Result<(), E> {
    temp.file.write_all(contents).map_err(write_error)?;
    temp.file.sync_all().map_err(sync_error)
}

pub(crate) fn cleanup_sibling_temp(temp: SiblingTemp) {
    let _ = std::fs::remove_file(temp.path);
}

pub(crate) fn publish_replace(
    temp: SiblingTemp,
    target: &Path,
    options: AtomicOptions,
) -> std::io::Result<()> {
    let temporary = temp.path.clone();
    drop(temp.file);
    let result =
        std::fs::rename(&temporary, target).and_then(|()| sync_target_directory(target, options));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

pub(crate) fn publish_create(
    temp: SiblingTemp,
    target: &Path,
    options: AtomicOptions,
) -> std::io::Result<()> {
    let temporary = temp.path.clone();
    drop(temp.file);
    let result = std::fs::hard_link(&temporary, target)
        .and_then(|()| sync_target_directory(target, options));
    let _ = std::fs::remove_file(&temporary);
    result
}

pub(crate) fn write_atomic_replace(
    target: &Path,
    contents: &[u8],
    options: AtomicOptions,
) -> std::io::Result<()> {
    let mut temp = create_sibling_temp(target, options)?;
    if let Err(err) = write_sibling_temp(&mut temp, contents) {
        cleanup_sibling_temp(temp);
        return Err(err);
    }
    publish_replace(temp, target, options)
}

pub(crate) fn write_atomic_create(
    target: &Path,
    contents: &[u8],
    options: AtomicOptions,
) -> std::io::Result<()> {
    let mut temp = create_sibling_temp(target, options)?;
    if let Err(err) = write_sibling_temp(&mut temp, contents) {
        cleanup_sibling_temp(temp);
        return Err(err);
    }
    publish_create(temp, target, options)
}

fn sync_target_directory(target: &Path, options: AtomicOptions) -> std::io::Result<()> {
    if !options.sync_directory {
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zbrain-atomic-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn replace_publishes_complete_bytes_and_mode() {
        let dir = fixture("replace");
        let target = dir.join("metadata.json");
        std::fs::write(&target, b"old\n").unwrap();
        write_atomic_replace(&target, b"new\n", AtomicOptions::metadata(0o600)).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new\n");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn create_never_replaces_existing_target() {
        let dir = fixture("create");
        let target = dir.join("subjects.yaml");
        std::fs::write(&target, b"existing\n").unwrap();
        let err =
            write_atomic_create(&target, b"new\n", AtomicOptions::metadata(0o600)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).unwrap(), b"existing\n");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn long_target_names_use_bounded_temporary_names() {
        let dir = fixture("long");
        let target = dir.join(format!("{}.md", "a".repeat(240)));
        write_atomic_replace(&target, b"content\n", AtomicOptions::metadata(0o600)).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"content\n");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(name.len() <= 255, "{name}");
        }
    }

    #[test]
    fn planted_temporary_symlink_is_not_followed() {
        let dir = fixture("symlink");
        let target = dir.join("metadata.json");
        let victim = dir.join("victim");
        std::fs::write(&victim, b"victim\n").unwrap();
        let planted = dir.join(format!(".metadata.json.{}.0.tmp", std::process::id()));
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        write_atomic_replace(&target, b"safe\n", AtomicOptions::metadata(0o600)).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"victim\n");
        assert_eq!(std::fs::read(&target).unwrap(), b"safe\n");
    }
    #[test]
    fn temporary_exhaustion_is_not_a_target_collision() {
        let dir = fixture("exhausted");
        let target = dir.join("subjects.yaml");
        for attempt in 0..64 {
            std::fs::write(
                dir.join(format!(
                    ".subjects.yaml.{}.{}.tmp",
                    std::process::id(),
                    attempt
                )),
                b"reserved",
            )
            .unwrap();
        }
        let err =
            write_atomic_create(&target, b"new\n", AtomicOptions::metadata(0o600)).unwrap_err();
        assert_ne!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(err.to_string().contains("exhausted attempts"));
        assert!(!target.exists());
    }
}
