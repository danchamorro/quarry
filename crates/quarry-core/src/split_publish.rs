//! Publish a completed split as one directory, without ever replacing a destination.
pub(crate) use platform::SplitStaging;

const STAGING_PREFIX: &str = ".quarry-split-";
static RESERVED_FOLDER_NAME: std::sync::LazyLock<regex::bytes::Regex> =
    std::sync::LazyLock::new(|| {
        let pattern = format!(r"(?i)\A{}", regex::escape(STAGING_PREFIX));
        regex::bytes::Regex::new(&pattern).expect("the fixed staging prefix is a regex literal")
    });

/// Validate one output directory name before planning or publishing a split.
/// The staging prefix is reserved even on case-insensitive volumes.
pub fn validate_split_folder_name(name: &std::ffi::OsStr) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    if std::path::Path::new(name).file_name() != Some(name) || name.as_encoded_bytes().contains(&0)
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Enter a single folder name.",
        ));
    }
    if RESERVED_FOLDER_NAME.is_match(name.as_encoded_bytes()) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Choose a folder name that does not start with .quarry-split-, which is reserved for split staging.",
        ));
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod platform {
    use super::{STAGING_PREFIX, validate_split_folder_name};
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

    fn distinct_staging_name(requested: &OsStr, candidate: &str) -> bool {
        // Case folding and ignored characters vary by volume. Use a different
        // sequence of ASCII digits so neither rule can alias our staging name
        // to the destination. The next counter provides another sequence.
        candidate.bytes().filter(u8::is_ascii_digit).ne(requested
            .as_encoded_bytes()
            .iter()
            .copied()
            .filter(u8::is_ascii_digit))
    }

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
        initial_parts_path: PathBuf,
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
            validate_split_folder_name(name)?;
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
                let candidate = format!("{STAGING_PREFIX}{}-{id}", std::process::id());
                if !distinct_staging_name(name, &candidate) {
                    continue;
                }
                let path = selected_path.join(candidate);
                let outer = match PrivateDirectory::create(&parent.file, &path) {
                    Ok(directory) => directory,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                };
                let initial_parts_path = path.join("parts");
                let contents = PrivateDirectory::create(&outer.file, &initial_parts_path)?;
                return Ok(Self {
                    contents,
                    outer,
                    parent,
                    destination: destination.to_owned(),
                    initial_parts_path,
                    parts: Vec::new(),
                });
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Could not reserve a private split folder.",
            ))
        }

        pub(crate) fn create_part(&mut self, filename: &OsStr) -> io::Result<File> {
            self.create_part_with(filename, |file| rustix::fs::fstat(file))
        }

        fn create_part_with(
            &mut self,
            filename: &OsStr,
            mut identify: impl FnMut(&File) -> rustix::io::Result<rustix::fs::Stat>,
        ) -> io::Result<File> {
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
            let metadata = identify(&file).map_err(|initial_error| {
                // Hold the new, empty file open while retrying its identity. Only
                // unlink its name when that entry still refers to the same inode.
                let cleanup = identify(&file)
                    .map_err(io::Error::from)
                    .and_then(|stat| self.remove_owned_part(filename, stat.st_dev, stat.st_ino));
                let error = io::Error::from(initial_error);
                match cleanup {
                    Ok(()) => error,
                    Err(cleanup) => {
                        let folder = self.parent.current_path().map(|p| {
                            p.join(&self.outer.name).join(&self.contents.name)
                        }).unwrap_or_else(|_| self.initial_parts_path.clone());
                        io::Error::new(error.kind(), format!(
                            "Could not identify a new split part: {error}. An empty part may remain at {}: {cleanup}",
                            folder.join(filename).display()
                        ))
                    }
                }
            })?;
            self.parts
                .push((filename.to_owned(), metadata.st_dev, metadata.st_ino));
            Ok(file)
        }

        fn remove_owned_part(
            &self,
            name: &OsStr,
            dev: rustix::fs::Dev,
            ino: u64,
        ) -> io::Result<()> {
            let entry = match statat(&self.contents.file, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(entry) => entry,
                Err(rustix::io::Errno::NOENT) => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            if (entry.st_dev, entry.st_ino) != (dev, ino) {
                return Err(changed_staging_entry());
            }
            match unlinkat(&self.contents.file, name, AtFlags::empty()) {
                Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
                Err(error) => Err(error.into()),
            }
        }

        pub(crate) fn publish(
            self,
            before_rename: impl FnOnce() -> Result<(), QuarryError>,
        ) -> Result<Option<PathBuf>, QuarryError> {
            self.publish_locating(before_rename, |stage| {
                stage.published_path(&stage.destination)
            })
        }

        fn published_path(&self, requested: &Path) -> Option<PathBuf> {
            let held = rustix::fs::fstat(&self.contents.file).ok()?;
            let identifies_output = |path: &Path| {
                statat(rustix::fs::CWD, path, AtFlags::SYMLINK_NOFOLLOW)
                    .is_ok_and(|named| (named.st_dev, named.st_ino) == (held.st_dev, held.st_ino))
            };
            // Keep a selected parent alias if the full path still resolves to the
            // committed directory. Otherwise locate the parent by its pinned handle.
            if identifies_output(requested) {
                return Some(requested.to_owned());
            }
            let actual = self
                .parent
                .current_path()
                .ok()?
                .join(self.destination.file_name()?);
            identifies_output(&actual).then_some(actual)
        }

        fn publish_locating(
            mut self,
            before_rename: impl FnOnce() -> Result<(), QuarryError>,
            locate: impl FnOnce(&Self) -> Option<PathBuf>,
        ) -> Result<Option<PathBuf>, QuarryError> {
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
            Ok(locate(&self))
        }
    }

    impl Drop for SplitStaging {
        fn drop(&mut self) {
            for (name, dev, ino) in &self.parts {
                let _ = self.remove_owned_part(name, *dev, *ino);
            }
        }
    }

    #[cfg(test)]
    mod publication_location_tests {
        use super::*;
        use std::fs;
        use std::io::Write;
        use std::os::unix::fs::symlink;

        #[test]
        fn confirmed_alias_and_stale_display_path_resolve_to_the_published_directory() {
            let root = tempfile::tempdir().unwrap();
            let selected = root.path().join("selected");
            fs::create_dir(&selected).unwrap();
            let alias = root.path().join("alias");
            symlink(&selected, &alias).unwrap();
            let destination = alias.join("parts");
            let stale = root.path().join("unrelated");
            fs::create_dir(&stale).unwrap();
            let unrelated = stale.join("parts");
            fs::create_dir(&unrelated).unwrap();

            let stage = SplitStaging::new(&destination, Directory::open(&alias).unwrap()).unwrap();
            let path = stage
                .publish_locating(
                    || Ok(()),
                    |stage| {
                        assert_eq!(
                            stage.published_path(&destination).as_ref(),
                            Some(&destination)
                        );
                        // An existing folder at a stale display path has a different identity.
                        stage.published_path(&unrelated)
                    },
                )
                .unwrap();
            assert_eq!(path, Some(selected.canonicalize().unwrap().join("parts")));
        }

        #[test]
        fn location_lookup_failure_after_rename_preserves_committed_success() {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join("parts");
            let mut stage =
                SplitStaging::new(&destination, Directory::open(root.path()).unwrap()).unwrap();
            let mut file = stage.create_part(OsStr::new("part-1.csv")).unwrap();
            file.write_all(b"id\n1\n").unwrap();
            file.sync_all().unwrap();
            drop(file);
            let location = stage
                .publish_locating(
                    || Ok(()),
                    |_| {
                        assert_eq!(
                            fs::read(destination.join("part-1.csv")).unwrap(),
                            b"id\n1\n"
                        );
                        None
                    },
                )
                .unwrap();
            assert!(location.is_none());
            assert_eq!(
                fs::read(destination.join("part-1.csv")).unwrap(),
                b"id\n1\n"
            );
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
    }

    #[cfg(test)]
    mod private_directory_tests {
        use super::*;

        #[test]
        fn split_name_unicode_case_equivalent_prefix_is_reserved() {
            use std::os::unix::ffi::OsStrExt;
            // Keep the suffix opaque: case equivalence is relevant only to the prefix.
            let name = [".quarry-ſplit-".as_bytes(), b"sample-\xff"].concat();
            let error = validate_split_folder_name(OsStr::from_bytes(&name)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(validate_split_folder_name(OsStr::new("ſplit-results")).is_ok());
        }

        #[test]
        fn split_name_candidate_differs_before_filesystem_lookup() {
            let name = OsStr::new("Report 82.16");
            assert!(!distinct_staging_name(name, ".quarry-split-82-16"));
            assert!(distinct_staging_name(name, ".quarry-split-82-17"));
            assert!(distinct_staging_name(
                OsStr::new("Report"),
                ".quarry-split-82-16"
            ));
        }

        #[test]
        fn split_review_reserved_output_namespace_is_case_insensitive() {
            let root = tempfile::tempdir().unwrap();
            for name in [".quarry-split-example", ".QuArrY-SpLiT-example"] {
                let stage = SplitStaging::new(
                    &root.path().join(name),
                    Directory::open(root.path()).unwrap(),
                );
                assert!(
                    matches!(stage, Err(ref error) if error.kind() == io::ErrorKind::InvalidInput),
                    "a reserved output name must be rejected before creating a staging directory"
                );
                assert!(root.path().read_dir().unwrap().next().is_none());
            }
            let stage = SplitStaging::new(
                &root.path().join(".quarry-splitter-results"),
                Directory::open(root.path()).unwrap(),
            )
            .unwrap();
            drop(stage);
            assert!(root.path().read_dir().unwrap().next().is_none());
        }

        #[test]
        fn split_review_part_metadata_error_reclaims_identifiable_file() {
            let root = tempfile::tempdir().unwrap();
            let mut stage = SplitStaging::new(
                &root.path().join("output"),
                Directory::open(root.path()).unwrap(),
            )
            .unwrap();
            let mut first = true;
            let result = stage.create_part_with(OsStr::new("p1.csv"), |file| {
                if std::mem::take(&mut first) {
                    Err(rustix::io::Errno::IO)
                } else {
                    rustix::fs::fstat(file)
                }
            });
            assert!(result.is_err());
            drop(stage);
            assert!(
                root.path().read_dir().unwrap().next().is_none(),
                "failed part creation must reclaim an identifiable empty part and both staging directories"
            );
        }

        #[test]
        fn split_review_unidentified_empty_part_reports_residue_path() {
            let root = tempfile::tempdir().unwrap();
            let mut stage = SplitStaging::new(
                &root.path().join("output"),
                Directory::open(root.path()).unwrap(),
            )
            .unwrap();
            let name = OsStr::new("p1.csv");
            let path = stage
                .parent
                .current_path()
                .unwrap()
                .join(&stage.outer.name)
                .join(&stage.contents.name)
                .join(name);
            let error = stage
                .create_part_with(name, |_| Err(rustix::io::Errno::IO))
                .unwrap_err();
            assert!(
                error.to_string().contains(&path.display().to_string()),
                "report where an unidentifiable empty part may remain: {error}"
            );
            drop(stage);
            assert_eq!(std::fs::metadata(path).unwrap().len(), 0);
        }

        #[test]
        fn split_review_cleanup_does_not_unlink_a_different_identity() {
            let root = tempfile::tempdir().unwrap();
            let mut stage = SplitStaging::new(
                &root.path().join("output"),
                Directory::open(root.path()).unwrap(),
            )
            .unwrap();
            let parent = File::open(root.path()).unwrap();
            let name = OsStr::new("p1.csv");
            let path = stage.initial_parts_path.join(name);
            let mut first = true;
            let error = stage
                .create_part_with(name, |_| {
                    if std::mem::take(&mut first) {
                        Err(rustix::io::Errno::IO)
                    } else {
                        // A different, inert inode must never authorize cleanup.
                        rustix::fs::fstat(&parent)
                    }
                })
                .unwrap_err();
            assert!(error.to_string().contains(&path.display().to_string()));
            drop(stage);
            assert_eq!(std::fs::metadata(path).unwrap().len(), 0);
        }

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
        ) -> Result<Option<std::path::PathBuf>, QuarryError> {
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
