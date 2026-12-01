//! Publish a completed split as one directory, without ever replacing a destination.
pub(crate) use platform::SplitStaging;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod platform {
    use crate::QuarryError;
    use crate::destination::Directory;
    use crate::storage::output_parent;
    use rustix::fs::{
        AtFlags, Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with, statat, unlinkat,
    };
    use std::ffi::{OsStr, OsString};
    use std::fs::File;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
    const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    /// Only remove the empty directory if its entry still names our inode.
    struct PrivateDirectory {
        parent: File,
        name: OsString,
        file: File,
    }

    impl PrivateDirectory {
        fn create(parent: &File, path: &Path) -> io::Result<Self> {
            Self::create_with(
                parent,
                path,
                Self::open_directory,
                Self::restrict_permissions,
            )
        }

        fn open_directory(parent: &File, name: &OsStr) -> io::Result<File> {
            Ok(openat(parent, name, DIRECTORY_FLAGS, Mode::empty())?.into())
        }

        fn restrict_permissions(file: &File) -> io::Result<()> {
            #[cfg(target_os = "macos")]
            crate::storage::set_macos_acl(file, None)?;
            Ok(rustix::fs::fchmod(file, Mode::RWXU)?)
        }

        fn create_with(
            parent: &File,
            path: &Path,
            open: impl FnOnce(&File, &OsStr) -> io::Result<File>,
            restrict: impl FnOnce(&File) -> io::Result<()>,
        ) -> io::Result<Self> {
            let name = path
                .file_name()
                .expect("a split staging folder has a name")
                .to_owned();
            let parent = parent.try_clone()?;
            mkdirat(&parent, &name, Mode::RWXU)?;
            // Capture the empty reservation before opening it: opening a newly
            // created directory can itself fail on removable or remote media.
            let created =
                identify_new_folder(path, || statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW))?;
            if rustix::fs::FileType::from_raw_mode(created.st_mode)
                != rustix::fs::FileType::Directory
            {
                return Err(changed_staging_entry());
            }
            let prepare = || -> io::Result<File> {
                let file = open(&parent, &name)?;
                let pinned = rustix::fs::fstat(&file)?;
                if (pinned.st_dev, pinned.st_ino) != (created.st_dev, created.st_ino) {
                    return Err(changed_staging_entry());
                }
                if pinned.st_uid != rustix::process::geteuid().as_raw() {
                    return Err(private_mode_error());
                }
                restrict(&file)?;
                // Some filesystems accept chmod but report fixed permissions.
                require_private_mode(&rustix::fs::fstat(&file)?)?;
                Ok(file)
            };
            let file = prepare().map_err(|error| {
                match Self::remove_reservation(&parent, &name, &created) {
                    Ok(()) => error,
                    Err(cleanup) if cleanup.kind() == io::ErrorKind::NotFound => error,
                    Err(cleanup) => io::Error::new(
                        error.kind(),
                        format!(
                            "{error}. Could not remove split staging folder {}: {cleanup}",
                            path.display()
                        ),
                    ),
                }
            })?;
            Ok(Self { parent, name, file })
        }

        fn is_still_named(&self) -> io::Result<bool> {
            let entry = statat(&self.parent, &self.name, AtFlags::SYMLINK_NOFOLLOW)?;
            let held = rustix::fs::fstat(&self.file)?;
            Ok((entry.st_dev, entry.st_ino) == (held.st_dev, held.st_ino))
        }

        fn remove_reservation(
            parent: &File,
            name: &OsStr,
            expected: &rustix::fs::Stat,
        ) -> io::Result<()> {
            let named = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if (named.st_dev, named.st_ino) != (expected.st_dev, expected.st_ino)
                || named.st_uid != rustix::process::geteuid().as_raw()
            {
                return Err(changed_staging_entry());
            }
            Ok(unlinkat(parent, name, AtFlags::REMOVEDIR)?)
        }
    }

    fn identify_new_folder(
        path: &Path,
        mut lookup: impl FnMut() -> rustix::io::Result<rustix::fs::Stat>,
    ) -> io::Result<rustix::fs::Stat> {
        // A fresh directory can take a second lookup to become visible on a remote volume.
        // Without its identity we cannot safely unlink an entry at this name.
        lookup().or_else(|_| lookup()).map_err(|err| {
            let error = io::Error::from(err);
            io::Error::new(
                error.kind(),
                format!("Could not identify the new split staging folder at {}: {error}. An empty folder may remain there.", path.display()),
            )
        })
    }

    fn changed_staging_entry() -> io::Error {
        io::Error::other("The split staging entry has changed.")
    }

    fn require_private_mode(effective: &rustix::fs::Stat) -> io::Result<()> {
        if effective.st_mode & 0o7777 != 0o700
            || effective.st_uid != rustix::process::geteuid().as_raw()
        {
            return Err(private_mode_error());
        }
        Ok(())
    }

    fn private_mode_error() -> io::Error {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Choose an output location that supports owner-only split folders (0700).",
        )
    }

    impl Drop for PrivateDirectory {
        fn drop(&mut self) {
            if let Ok(held) = rustix::fs::fstat(&self.file) {
                let _ = Self::remove_reservation(&self.parent, &self.name, &held);
            }
        }
    }

    pub(crate) struct SplitStaging {
        // Keep the rename source under a private, pinned parent. An unrelated
        // entry replacing the outer staging name must never become output.
        contents: PrivateDirectory,
        outer: PrivateDirectory,
        parent: Directory,
        destination: PathBuf,
        parts: Vec<(OsString, rustix::fs::Dev, u64)>,
    }

    impl SplitStaging {
        pub(crate) fn new(destination: &Path, parent: Directory) -> io::Result<Self> {
            let name = destination.file_name().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Choose a name for the output folder.",
                )
            })?;
            match statat(&parent.file, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "The output folder already exists.",
                    ));
                }
                Err(rustix::io::Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
            let selected_path = parent.current_path()?;
            for _ in 0..100 {
                let id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
                let name = format!(".quarry-split-{}-{id}", std::process::id());
                let path = selected_path.join(name);
                let outer = match PrivateDirectory::create(&parent.file, &path) {
                    Ok(directory) => directory,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                };
                let contents = PrivateDirectory::create(&outer.file, &path.join("parts"))?;
                return Ok(Self {
                    contents,
                    outer,
                    parent,
                    destination: destination.to_owned(),
                    parts: Vec::new(),
                });
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Could not reserve a private split folder.",
            ))
        }

        pub(crate) fn create_part(&mut self, filename: &OsStr) -> io::Result<File> {
            if Path::new(filename).file_name() != Some(filename) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "A part must have a single filename.",
                ));
            }
            let file = File::from(openat(
                &self.contents.file,
                filename,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?);
            let metadata = rustix::fs::fstat(&file)?;
            self.parts
                .push((filename.to_owned(), metadata.st_dev, metadata.st_ino));
            Ok(file)
        }

        pub(crate) fn publish(
            mut self,
            before_rename: impl FnOnce() -> Result<(), QuarryError>,
        ) -> Result<(), QuarryError> {
            rustix::fs::fsync(&self.contents.file).map_err(io::Error::from)?;
            before_rename()?;
            if !self.parent.still_named_by(output_parent(&self.destination))
                || !self.contents.is_still_named()?
            {
                return Err(
                    io::Error::other("The output folder changed before publication.").into(),
                );
            }
            let name = self
                .destination
                .file_name()
                .expect("validated output folder");
            renameat_with(
                &self.outer.file,
                &self.contents.name,
                &self.parent.file,
                name,
                RenameFlags::NOREPLACE,
            )
            .map_err(io::Error::from)?;
            // The rename is the commitment point. A subsequent failure syncing
            // directory metadata cannot roll it back or make this a failed split.
            self.parts.clear();
            if let Ok(parent) = openat(&self.parent.file, ".", DIRECTORY_FLAGS, Mode::empty()) {
                let _ = rustix::fs::fsync(parent);
            }
            Ok(())
        }
    }

    impl Drop for SplitStaging {
        fn drop(&mut self) {
            for (name, dev, ino) in &self.parts {
                // Use the pinned folder and remove only entries created by this job.
                let metadata = statat(&self.contents.file, name, AtFlags::SYMLINK_NOFOLLOW);
                if metadata.is_ok_and(|m| (m.st_dev, m.st_ino) == (*dev, *ino)) {
                    let _ = unlinkat(&self.contents.file, name, AtFlags::empty());
                }
            }
        }
    }

    #[cfg(test)]
    mod private_directory_tests {
        use super::*;

        #[test]
        fn identification_recovers_from_transient_metadata_failure() {
            let root = tempfile::tempdir().unwrap();
            let file = File::open(root.path()).unwrap();
            let mut first = true;
            let found = identify_new_folder(root.path(), || {
                if std::mem::take(&mut first) {
                    Err(rustix::io::Errno::AGAIN)
                } else {
                    rustix::fs::fstat(&file)
                }
            });
            assert!(found.is_ok());
        }

        #[test]
        fn identification_reports_the_unconfirmed_folder() {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("staging").join("parts");
            let error = identify_new_folder(&path, || Err(rustix::io::Errno::IO)).unwrap_err();
            assert!(error.to_string().contains(path.to_str().unwrap()));
        }

        #[test]
        fn private_directory_rejects_ineffective_mode() {
            let root = tempfile::tempdir().unwrap();
            let parent = File::open(root.path()).unwrap();
            let result = PrivateDirectory::create_with(
                &parent,
                &root.path().join("parts"),
                PrivateDirectory::open_directory,
                |file| Ok(rustix::fs::fchmod(file, Mode::RWXU | Mode::RGRP)?),
            );
            assert!(
                matches!(result, Err(ref error) if error.kind() == io::ErrorKind::PermissionDenied),
                "an effective group-readable mode must be rejected before staging any data"
            );
            assert!(root.path().read_dir().unwrap().next().is_none());
        }

        #[test]
        fn private_directory_open_failure_reclaims_reservation() {
            let root = tempfile::tempdir().unwrap();
            let parent = File::open(root.path()).unwrap();
            let result = PrivateDirectory::create_with(
                &parent,
                &root.path().join("parts"),
                |_, _| Err(io::Error::other("injected directory open failure")),
                PrivateDirectory::restrict_permissions,
            );
            assert!(matches!(result, Err(ref error) if error.kind() == io::ErrorKind::Other));
            assert!(
                root.path().read_dir().unwrap().next().is_none(),
                "opening a new staging directory failed and left its reservation on disk"
            );
        }

        #[test]
        fn private_directory_cleanup_preserves_other_identities() {
            let root = tempfile::tempdir().unwrap();
            let parent = File::open(root.path()).unwrap();
            std::fs::create_dir(root.path().join("existing")).unwrap();
            let name = OsStr::new("existing");
            // The independently held parent has a different inode from its empty child.
            let other = rustix::fs::fstat(&parent).unwrap();
            assert!(PrivateDirectory::remove_reservation(&parent, name, &other).is_err());
            assert!(root.path().join(name).is_dir());
        }

        #[test]
        fn private_directory_rejects_different_effective_owner() {
            let root = tempfile::tempdir().unwrap();
            let parent = File::open(root.path()).unwrap();
            let mut effective = rustix::fs::fstat(&parent).unwrap();
            effective.st_mode = 0o700;
            effective.st_uid = rustix::process::geteuid().as_raw().wrapping_add(1);
            assert_eq!(
                require_private_mode(&effective).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use crate::QuarryError;
    use std::{ffi::OsStr, fs::File, io, path::Path};

    pub(crate) struct SplitStaging;

    impl SplitStaging {
        pub(crate) fn new(_: &Path, _: crate::destination::Directory) -> io::Result<Self> {
            Err(unsupported())
        }
        pub(crate) fn create_part(&mut self, _: &OsStr) -> io::Result<File> {
            Err(unsupported())
        }
        pub(crate) fn publish(
            self,
            _: impl FnOnce() -> Result<(), QuarryError>,
        ) -> Result<(), QuarryError> {
            Err(unsupported().into())
        }
    }

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "Atomic split folder publication requires macOS or Linux.",
        )
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::SplitStaging;
    use crate::QuarryError;
    use crate::destination::Directory;
    use crate::storage::output_parent;
    use std::ffi::OsStr;
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn new_staging(destination: &std::path::Path) -> io::Result<SplitStaging> {
        SplitStaging::new(destination, Directory::open(output_parent(destination))?)
    }

    #[test]
    fn staging_uses_the_selected_directory_handle() {
        let root = tempfile::tempdir().unwrap();
        let selected = Directory::open(root.path()).unwrap();
        // A display path can become unavailable after the destination was selected.
        let unavailable = root.path().join("unavailable").join("test_parts");
        let stage = SplitStaging::new(&unavailable, selected).unwrap();
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert!(stage.publish(|| Ok(())).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn folder_appears_with_all_parts_after_validation() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("test_parts");
        let mut stage = new_staging(&dest).unwrap();
        for name in ["p1.csv", "p2.csv"] {
            let mut file = stage.create_part(OsStr::new(name)).unwrap();
            file.write_all(name.as_bytes()).unwrap();
            file.sync_all().unwrap();
        }
        stage
            .publish(|| {
                assert!(!dest.exists());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for name in ["p1.csv", "p2.csv"] {
            assert_eq!(fs::read(dest.join(name)).unwrap(), name.as_bytes());
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn racing_empty_folder_or_symlink_survives_and_staging_is_removed() {
        for symlink_race in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dest = root.path().join("test_parts");
            let mut stage = new_staging(&dest).unwrap();
            drop(stage.create_part(OsStr::new("part.csv")).unwrap());
            let err = stage
                .publish(|| {
                    if symlink_race {
                        symlink("missing", &dest)?;
                    } else {
                        fs::create_dir(&dest)?;
                    }
                    Ok(())
                })
                .unwrap_err();
            assert!(
                matches!(err, QuarryError::Io(ref e) if e.kind() == io::ErrorKind::AlreadyExists)
            );
            if symlink_race {
                assert_eq!(
                    fs::read_link(&dest).unwrap(),
                    std::path::Path::new("missing")
                );
            } else {
                assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
            }
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn prepublication_failure_discards_staged_parts() {
        let root = tempfile::tempdir().unwrap();
        let mut stage = new_staging(&root.path().join("test_parts")).unwrap();
        drop(stage.create_part(OsStr::new("part.csv")).unwrap());
        let failure = stage.publish(|| Err(QuarryError::InvalidOption("source changed")));
        assert!(matches!(
            failure,
            Err(QuarryError::InvalidOption("source changed"))
        ));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn part_names_are_exclusive_leaves() {
        let root = tempfile::tempdir().unwrap();
        let mut stage = new_staging(&root.path().join("test_parts")).unwrap();
        for name in ["", ".", "..", "a/b.csv", "/tmp/file.csv", "a.csv/"] {
            assert_eq!(
                stage.create_part(OsStr::new(name)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        drop(stage.create_part(OsStr::new("part.csv")).unwrap());
        assert_eq!(
            stage
                .create_part(OsStr::new("part.csv"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        drop(stage);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn moved_destination_parent_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        let moved = root.path().join("moved");
        fs::create_dir(&parent).unwrap();
        let mut stage = new_staging(&parent.join("test_parts")).unwrap();
        drop(stage.create_part(OsStr::new("part.csv")).unwrap());
        let result = stage.publish(|| {
            fs::rename(&parent, &moved)?;
            fs::create_dir(&parent)?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
        assert_eq!(fs::read_dir(moved).unwrap().count(), 0);
    }
}
