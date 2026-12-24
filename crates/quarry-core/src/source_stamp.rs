use std::fs::{File, Metadata};
use std::io;
#[cfg(target_os = "macos")]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::SystemTime;

/// Reopening a replaced input must not wait for a FIFO writer before its
/// type, version and cancellation checks can run. O_NONBLOCK leaves ordinary
/// file reads unchanged; validate the opened descriptor before using it.
pub(crate) fn open_regular_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    let file = File::from(rustix::fs::open(
        path,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?);
    #[cfg(not(unix))]
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Select a regular file.",
        ));
    }
    Ok(file)
}

/// Opens a regular file without blocking on FIFOs/devices (`O_NONBLOCK`) and without
/// following a final symlink (`O_NOFOLLOW` on Unix; `FILE_FLAG_OPEN_REPARSE_POINT` handle
/// validation on Windows), rejecting symlinks, reparse points, and non-regular files.
pub fn open_regular_file_nofollow(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        let file = File::from(rustix::fs::open(
            path,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NONBLOCK
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NOFOLLOW,
            rustix::fs::Mode::empty(),
        )?);
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path is not a regular file.",
            ));
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path is a symbolic link or reparse point.",
            ));
        }
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path is not a regular file.",
            ));
        }
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        if !std::fs::symlink_metadata(path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path is not a regular file.",
            ));
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path is not a regular file.",
            ));
        }
        Ok(file)
    }
}

/// A validated directory handle that keeps relative opens pinned to the originally verified
/// directory inode (via Unix `OwnedFd` + `openat(..., O_NOFOLLOW)`, or a non-reparse Windows
/// directory handle held without `FILE_SHARE_DELETE`) even if ancestor path components are
/// replaced later.
pub struct ContainedDir {
    #[cfg(unix)]
    fd: rustix::fd::OwnedFd,
    #[cfg(windows)]
    _dir_handle: File,
    path: std::path::PathBuf,
}

impl ContainedDir {
    /// Opens an existing non-symlink directory with `O_DIRECTORY | O_NOFOLLOW` (on Unix) or a
    /// non-reparse directory handle without `FILE_SHARE_DELETE` (on Windows) so subsequent
    /// operations stay bound to this directory inode.
    pub fn open_directory(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        let fd = rustix::fs::open(
            path,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NOFOLLOW,
            rustix::fs::Mode::empty(),
        )?;
        #[cfg(windows)]
        let _dir_handle = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            const FILE_SHARE_WRITE: u32 = 0x0000_0002;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

            let handle = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            let meta = handle.metadata()?;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Directory path is a symlink or reparse point.",
                ));
            }
            if !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "Path is not a directory.",
                ));
            }
            handle
        };
        #[cfg(not(any(unix, windows)))]
        if !std::fs::symlink_metadata(path)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "Path is not a directory.",
            ));
        }
        Ok(Self {
            #[cfg(unix)]
            fd,
            #[cfg(windows)]
            _dir_handle,
            path: path.to_path_buf(),
        })
    }

    /// Pins an existing `trusted_root` directory (canonicalizing OS-level root aliases such as
    /// macOS `/var` -> `/private/var` only on `trusted_root` itself) and opens each existing
    /// single-component child in `relative_components` strictly relative to the pinned handle
    /// without following symlinks (`openat(..., O_DIRECTORY | O_NOFOLLOW)` on Unix).
    pub fn open_directory_under_root(
        trusted_root: &Path,
        relative_components: &[&str],
    ) -> io::Result<Self> {
        use std::path::Component;

        if !trusted_root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Trusted root path must be absolute.",
            ));
        }
        for seg in relative_components {
            let mut comps = Path::new(seg).components();
            match (comps.next(), comps.next()) {
                (Some(Component::Normal(name)), None) if name == std::ffi::OsStr::new(seg) => {}
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Subdirectory segment must be a single relative path component.",
                    ));
                }
            }
        }
        let canon_root = std::fs::canonicalize(trusted_root)?;
        let mut current = Self::open_directory(&canon_root)?;

        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            let mut cur_path = canon_root;
            for seg in relative_components {
                let next_fd = openat(
                    &current.fd,
                    *seg,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )?;
                cur_path.push(seg);
                current = Self {
                    fd: next_fd,
                    path: cur_path.clone(),
                };
            }
            Ok(current)
        }

        #[cfg(not(unix))]
        {
            let mut cur_path = canon_root;
            for seg in relative_components {
                cur_path.push(seg);
                current = Self::open_directory(&cur_path)?;
            }
            Ok(current)
        }
    }

    /// Pins an existing `trusted_root` directory (canonicalizing OS-level root aliases such as
    /// macOS `/var` -> `/private/var` only on `trusted_root` itself) and opens or creates each
    /// single-component child in `relative_components` strictly relative to the pinned handle
    /// without following symlinks (`mkdirat` + `openat(..., O_DIRECTORY | O_NOFOLLOW)` on Unix).
    pub fn ensure_directory_under_root(
        trusted_root: &Path,
        relative_components: &[&str],
    ) -> io::Result<Self> {
        use std::path::Component;

        if !trusted_root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Trusted root path must be absolute.",
            ));
        }
        for seg in relative_components {
            let mut comps = Path::new(seg).components();
            match (comps.next(), comps.next()) {
                (Some(Component::Normal(name)), None) if name == std::ffi::OsStr::new(seg) => {}
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Subdirectory segment must be a single relative path component.",
                    ));
                }
            }
        }
        let canon_root = std::fs::canonicalize(trusted_root)?;
        let mut current = Self::open_directory(&canon_root)?;

        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, mkdirat, openat};
            let mut cur_path = canon_root;
            for seg in relative_components {
                match mkdirat(&current.fd, *seg, Mode::from_raw_mode(0o700)) {
                    Ok(()) => {}
                    Err(err) if io::Error::from(err).kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(io::Error::from(err)),
                }
                let next_fd = openat(
                    &current.fd,
                    *seg,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )?;
                cur_path.push(seg);
                current = Self {
                    fd: next_fd,
                    path: cur_path.clone(),
                };
            }
            Ok(current)
        }

        #[cfg(not(unix))]
        {
            let mut cur_path = canon_root;
            for seg in relative_components {
                cur_path.push(seg);
                match std::fs::create_dir(&cur_path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err),
                }
                current = Self::open_directory(&cur_path)?;
            }
            Ok(current)
        }
    }

    /// Opens `path` as a non-symlink directory, creating any missing trailing directory
    /// components relative to the deepest existing ancestor handle without following symlinks.
    pub fn ensure_directory(path: &Path) -> io::Result<Self> {
        use std::path::Component;

        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Directory path must be absolute.",
            ));
        }
        match Self::open_directory(path) {
            Ok(dir) => return Ok(dir),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        // Distinguish a missing path from a dangling symlink at `path`.
        if std::fs::symlink_metadata(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Directory path is a symlink or non-directory.",
            ));
        }

        // Walk upward to the deepest existing real directory and collect the missing tail.
        let mut missing_rev = Vec::new();
        let mut cursor = path;
        let base = loop {
            match std::fs::symlink_metadata(cursor) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "Ancestor path is a symlink or non-directory.",
                        ));
                    }
                    break cursor;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    let Some(name) = cursor.file_name().and_then(|s| s.to_str()) else {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "Directory path contains an invalid component.",
                        ));
                    };
                    let mut comps = Path::new(name).components();
                    if !matches!(
                        (comps.next(), comps.next()),
                        (Some(Component::Normal(_)), None)
                    ) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "Directory path contains a non-normal component.",
                        ));
                    }
                    missing_rev.push(name);
                    let Some(parent) = cursor.parent() else {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "Could not find an existing ancestor directory.",
                        ));
                    };
                    cursor = parent;
                }
                Err(err) => return Err(err),
            }
        };
        missing_rev.reverse();
        Self::ensure_directory_under_root(base, &missing_rev)
    }

    /// Atomically creates a brand-new regular file `file_name` directly inside this pinned
    /// directory handle (`0o600` on Unix) without following symlinks and without overwriting an
    /// existing entry. Returns `ErrorKind::AlreadyExists` if `file_name` already exists.
    pub fn write_new_regular_file_atomically(
        &self,
        file_name: &str,
        content: &[u8],
    ) -> io::Result<()> {
        use std::io::Write;
        use std::path::Component;

        let mut comps = Path::new(file_name).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "File name must be a single relative path component.",
                ));
            }
        }

        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, Mode, OFlags, linkat, openat, unlinkat};
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let tmp_name = format!(".{file_name}.{}.{nanos}.tmp", std::process::id());
            let tmp_fd = openat(
                &self.fd,
                &tmp_name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )?;
            let mut file = File::from(tmp_fd);
            if let Err(err) = file.write_all(content).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = unlinkat(&self.fd, &tmp_name, AtFlags::empty());
                return Err(err);
            }
            drop(file);
            let link_res = linkat(&self.fd, &tmp_name, &self.fd, file_name, AtFlags::empty());
            let _ = unlinkat(&self.fd, &tmp_name, AtFlags::empty());
            link_res.map_err(io::Error::from)
        }

        #[cfg(not(unix))]
        {
            // Stage under a temporary filename inside the pinned directory, flush to disk, and
            // publish via no-replace hard_link so a crash never leaves a partial `.toml` at `dest`.
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let tmp_path = self
                .path
                .join(format!(".{file_name}.{}.{nanos}.tmp", std::process::id()));
            let dest = self.path.join(file_name);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            if let Err(err) = file.write_all(content).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err);
            }
            drop(file);
            let link_res = std::fs::hard_link(&tmp_path, &dest);
            let _ = std::fs::remove_file(&tmp_path);
            link_res
        }
    }

    /// Replaces `file_name` in this pinned directory with `content`.
    ///
    /// Creates the temporary file on the directory handle (`O_NOFOLLOW` on Unix, mode `0o600`),
    /// applies [`crate::storage::restrict_private_file`] before writing, and publishes with
    /// `rename` so an existing regular file is replaced.
    pub fn replace_regular_file_atomically(
        &self,
        file_name: &str,
        content: &[u8],
    ) -> io::Result<()> {
        use std::io::Write;
        use std::path::Component;
        use std::sync::atomic::{AtomicU64, Ordering};

        static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

        let mut comps = Path::new(file_name).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "File name must be a single relative path component.",
                ));
            }
        }

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{file_name}.{}.{nanos}.{seq}.tmp", std::process::id());

        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, Mode, OFlags, openat, renameat, unlinkat};
            let tmp_fd = openat(
                &self.fd,
                &tmp_name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )?;
            let mut file = File::from(tmp_fd);
            let tmp_path = self.path.join(&tmp_name);
            if let Err(err) = crate::storage::restrict_private_file(&tmp_path, &file)
                .and_then(|_| file.write_all(content))
                .and_then(|_| file.sync_all())
            {
                drop(file);
                let _ = unlinkat(&self.fd, &tmp_name, AtFlags::empty());
                return Err(err);
            }
            drop(file);
            if let Err(err) = renameat(&self.fd, &tmp_name, &self.fd, file_name) {
                let _ = unlinkat(&self.fd, &tmp_name, AtFlags::empty());
                return Err(io::Error::from(err));
            }
            Ok(())
        }

        #[cfg(not(unix))]
        {
            let tmp_path = self.path.join(&tmp_name);
            let dest = self.path.join(file_name);
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            if let Err(err) = crate::storage::restrict_private_file(&tmp_path, &file)
                .and_then(|_| file.write_all(content))
                .and_then(|_| file.sync_all())
            {
                drop(file);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err);
            }
            drop(file);
            if let Err(err) = std::fs::rename(&tmp_path, &dest) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err);
            }
            Ok(())
        }
    }

    /// Deletes the regular file `file_name` directly inside this pinned directory. Refuses
    /// symlinks, directories and paths with more than one component.
    pub fn remove_regular_file(&self, file_name: &str) -> io::Result<()> {
        if Path::new(file_name).components().count() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "File name must be a single relative path component.",
            ));
        }
        drop(self.open_regular_file(Path::new(file_name))?);
        #[cfg(unix)]
        {
            rustix::fs::unlinkat(&self.fd, file_name, rustix::fs::AtFlags::empty())
                .map_err(io::Error::from)
        }
        #[cfg(not(unix))]
        {
            std::fs::remove_file(self.path.join(file_name))
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Opens `relative` directly from this retained directory handle while enforcing `O_NOFOLLOW`
    /// on every segment and `O_NONBLOCK` + regular-file verification on the leaf descriptor.
    pub fn open_regular_file(&self, relative: &Path) -> io::Result<File> {
        use std::path::Component;

        let mut segments = Vec::new();
        for component in relative.components() {
            match component {
                Component::Normal(seg) => segments.push(seg),
                Component::CurDir => {}
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Relative path escapes allowed root.",
                    ));
                }
            }
        }
        let Some((leaf, parents)) = segments.split_last() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path does not name a file inside the allowed root.",
            ));
        };

        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            let leaf_fd = if let Some((first, rest)) = parents.split_first() {
                let mut dir_fd = openat(
                    &self.fd,
                    *first,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )?;
                for seg in rest {
                    dir_fd = openat(
                        &dir_fd,
                        *seg,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                        Mode::empty(),
                    )?;
                }
                openat(
                    &dir_fd,
                    *leaf,
                    OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )?
            } else {
                openat(
                    &self.fd,
                    *leaf,
                    OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )?
            };
            let file = File::from(leaf_fd);
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Path is not a regular file.",
                ));
            }
            Ok(file)
        }

        #[cfg(not(unix))]
        {
            let mut full = self.path.clone();
            for seg in parents {
                full.push(seg);
            }
            full.push(leaf);
            open_regular_file_nofollow(&full)
        }
    }
}

/// Opens `relative` beneath `root` while enforcing directory-handle-relative containment on
/// every path segment (`O_NOFOLLOW` + `O_DIRECTORY` for intermediate dirs and `O_NOFOLLOW` +
/// `O_NONBLOCK` for the leaf regular file on Unix).
pub fn open_contained_regular_file(root: &Path, relative: &Path) -> io::Result<File> {
    ContainedDir::open_directory(root)?.open_regular_file(relative)
}

/// Acquires a non-blocking shared `flock` on the given macOS installer lock file so
/// `scripts/macos-app.sh install` refuses to replace a running application and Quarry
/// refuses to launch while an exclusive installer lock is held.
#[cfg(target_os = "macos")]
pub fn acquire_macos_install_lock_at(path: &Path) -> io::Result<File> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Install lock path is not a regular file.",
        ));
    }
    // SAFETY: `flock` only inspects the open file descriptor owned by `file`.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
        Ok(file)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Acquires the standard per-user macOS shared installer lock at
/// `/private/tmp/{app_id}.{euid}.install.lock`.
#[cfg(target_os = "macos")]
pub fn acquire_macos_install_lock(app_id: &str) -> io::Result<File> {
    if app_id.is_empty()
        || app_id.contains("..")
        || !app_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid application identifier for macOS install lock.",
        ));
    }
    // SAFETY: `geteuid` has no preconditions and returns the calling process's effective UID.
    let user_id = unsafe { libc::geteuid() };
    acquire_macos_install_lock_at(Path::new(&format!(
        "/private/tmp/{app_id}.{user_id}.install.lock"
    )))
}

/// OS-level file identity (`(dev, ino)` on Unix, `(volume_serial, file_id)` on Windows)
/// retained by dormant tab stubs without keeping an open file descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    volume_serial: u64,
    #[cfg(windows)]
    file_id: [u8; 16],
}

impl FileIdentity {
    /// Captures file identity for an existing regular file path without keeping it open.
    pub fn from_path(path: &Path) -> io::Result<Option<Self>> {
        let file = open_regular_file(path)?;
        let stamp = SourceStamp::from_file(&file)?;
        Ok(stamp.file_identity())
    }

    #[cfg(unix)]
    pub const fn device(&self) -> u64 {
        self.device
    }

    #[cfg(unix)]
    pub const fn inode(&self) -> u64 {
        self.inode
    }
}

/// Snapshot of a source file's identity and modification metadata used to detect
/// external changes while a document tab is dormant without holding an open file handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceGuard {
    pub(crate) stamp: SourceStamp,
}

impl SourceGuard {
    pub(crate) fn from_stamp(stamp: SourceStamp) -> Self {
        Self { stamp }
    }

    /// Captures a guard for an existing regular file path and closes the descriptor immediately.
    pub fn capture_path(path: &Path) -> io::Result<Self> {
        let file = open_regular_file(path)?;
        let stamp = SourceStamp::from_file(&file)?;
        Ok(Self { stamp })
    }

    /// Returns `Ok(true)` when `path` still refers to the same unchanged regular file.
    /// Returns `Ok(false)` when the file changed, was replaced, or is missing/non-regular.
    pub fn matches_path(&self, path: &Path) -> io::Result<bool> {
        let file = match open_regular_file(path) {
            Ok(file) => file,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let observed = SourceStamp::from_file(&file)?;
        Ok(self.stamp.matches(&observed))
    }

    pub fn file_identity(&self) -> Option<FileIdentity> {
        self.stamp.file_identity()
    }

    pub fn file_size(&self) -> u64 {
        self.stamp.file_size()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceStamp {
    len: u64,
    modified: Option<SystemTime>,
    readonly: bool,
    #[cfg(windows)]
    windows: Option<WindowsVersion>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(unix)]
    uid: u32,
    #[cfg(unix)]
    gid: u32,
    #[cfg(unix)]
    changed_seconds: i64,
    #[cfg(unix)]
    changed_nanos: i64,
    #[cfg(target_os = "macos")]
    data_generation: Option<u32>,
}

impl SourceStamp {
    /// Spill ownership ignores size/time changes while its own writer appends.
    #[cfg(not(unix))]
    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        #[cfg(windows)]
        {
            self.windows.is_some()
                && self.windows.map(|v| v.identity) == other.windows.map(|v| v.identity)
        }
        #[cfg(not(windows))]
        {
            let _ = other;
            false
        }
    }

    pub(crate) fn file_size(&self) -> u64 {
        self.len
    }

    /// Returns `true` when content-bearing metadata (`len`, `modified`, or macOS
    /// `data_generation`) changed relative to `previous`. Unlike [`Self::matches`], this ignores
    /// metadata-only `ctime` updates (such as `rename()` or `chmod()`), which Live Watch handles
    /// separately via path-identity checks.
    pub(crate) fn content_version_changed(&self, previous: &Self) -> bool {
        #[cfg(target_os = "macos")]
        if let (Some(current), Some(prev)) = (self.data_generation, previous.data_generation)
            && current != 0
            && prev != 0
            && current != prev
        {
            return true;
        }
        self.len != previous.len || self.modified != previous.modified
    }

    pub(crate) fn file_identity(&self) -> Option<FileIdentity> {
        #[cfg(unix)]
        {
            Some(FileIdentity {
                device: self.device,
                inode: self.inode,
            })
        }
        #[cfg(windows)]
        {
            self.windows.map(|version| FileIdentity {
                volume_serial: version.identity.0,
                file_id: version.identity.1,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            None
        }
    }

    pub(crate) fn from_file(file: &File) -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        let before = data_generation(file);
        #[cfg(windows)]
        let before = windows_version(file)?;
        let stamp = Self::from_metadata(&file.metadata()?);
        #[cfg(target_os = "macos")]
        let stamp = Self {
            data_generation: before.filter(|_| before == data_generation(file)),
            ..stamp
        };
        #[cfg(windows)]
        let stamp = {
            let after = windows_version(file)?;
            if before != after {
                return Err(io::Error::other(
                    "The file changed while its identity was being captured.",
                ));
            }
            Self {
                windows: Some(after),
                ..stamp
            }
        };
        Ok(stamp)
    }

    fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            readonly: metadata.permissions().readonly(),
            #[cfg(windows)]
            windows: None,
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            mode: metadata.mode(),
            #[cfg(unix)]
            uid: metadata.uid(),
            #[cfg(unix)]
            gid: metadata.gid(),
            #[cfg(unix)]
            changed_seconds: metadata.ctime(),
            #[cfg(unix)]
            changed_nanos: metadata.ctime_nsec(),
            #[cfg(target_os = "macos")]
            data_generation: None,
        }
    }

    pub(crate) fn matches(&self, observed: &Self) -> bool {
        if !self.same_file_metadata(observed) {
            return false;
        }
        #[cfg(windows)]
        if self.windows.map(|version| version.changed)
            != observed.windows.map(|version| version.changed)
        {
            return false;
        }
        #[cfg(unix)]
        if (self.changed_seconds, self.changed_nanos)
            != (observed.changed_seconds, observed.changed_nanos)
        {
            // A matching data generation permits metadata-only ctime changes.
            // Unsupported filesystems and mapped files keep the stricter guard.
            #[cfg(target_os = "macos")]
            return matches!(
                (self.data_generation, observed.data_generation),
                (Some(before), Some(after)) if before != 0 && before == after
            );
            #[cfg(not(target_os = "macos"))]
            return false;
        }
        true
    }

    /// Publication can change ctime. None means that metadata-only change cannot
    /// be verified here, while false identifies a changed output, not a fallback.
    pub(crate) fn publication_match(&self, observed: &Self) -> Option<bool> {
        if self.matches(observed) {
            return Some(true);
        }
        if !self.same_file_metadata(observed) {
            return Some(false);
        }
        #[cfg(target_os = "macos")]
        if matches!(
            (self.data_generation, observed.data_generation),
            (Some(before), Some(after)) if before != 0 && after != 0
        ) {
            return Some(false);
        }
        None
    }

    /// Check the path's identity and ordinary metadata alongside matching a file
    /// descriptor. This alone does not establish that ctime changes are harmless.
    pub(crate) fn matches_metadata(&self, metadata: &Metadata) -> bool {
        let observed = Self::from_metadata(metadata);
        // Metadata alone has no stable Windows file ID. Callers must also
        // compare an opened path handle; source_matches_stamp does that.
        #[cfg(windows)]
        let observed = Self {
            windows: self.windows,
            ..observed
        };
        self.same_file_metadata(&observed)
    }

    fn same_file_metadata(&self, other: &Self) -> bool {
        if self.len != other.len
            || self.modified != other.modified
            || self.readonly != other.readonly
        {
            return false;
        }
        #[cfg(windows)]
        if self.windows.map(|version| version.identity)
            != other.windows.map(|version| version.identity)
        {
            return false;
        }
        #[cfg(unix)]
        if self.device != other.device
            || self.inode != other.inode
            || self.mode != other.mode
            || self.uid != other.uid
            || self.gid != other.gid
        {
            return false;
        }
        true
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowsVersion {
    identity: (u64, [u8; 16]),
    changed: i64,
}

#[cfg(windows)]
fn windows_version(file: &File) -> io::Result<WindowsVersion> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut id = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
    let mut basic = std::mem::MaybeUninit::<FILE_BASIC_INFO>::uninit();
    // SAFETY: the file handle is live. Each buffer matches the requested
    // information class and has the exact initialized-on-success C layout.
    unsafe {
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            id.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            basic.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let id = id.assume_init();
        let basic = basic.assume_init();
        Ok(WindowsVersion {
            identity: (id.VolumeSerialNumber, id.FileId.Identifier),
            changed: basic.ChangeTime,
        })
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn data_generation(file: &File) -> Option<u32> {
    let mut request = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS | libc::ATTR_CMN_GEN_COUNT,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // getattrlist(2): length, five returned-attribute masks, then generation.
    let mut attributes = [0_u32; 7];
    // SAFETY: the descriptor is live, attrlist is initialized, and the writable
    // buffer has the required four-byte alignment and exactly the supplied size.
    let result = unsafe {
        libc::fgetattrlist(
            file.as_raw_fd(),
            std::ptr::from_mut(&mut request).cast(),
            attributes.as_mut_ptr().cast(),
            std::mem::size_of_val(&attributes),
            libc::FSOPT_ATTR_CMN_EXTENDED,
        )
    };
    if result != 0 {
        return None;
    }
    generation_from_attributes(&attributes)
}

#[cfg(target_os = "macos")]
fn generation_from_attributes(attributes: &[u32; 7]) -> Option<u32> {
    (attributes[0] as usize == std::mem::size_of_val(attributes)
        && attributes[1] & libc::ATTR_CMN_GEN_COUNT != 0
        && attributes[6] != 0)
        .then_some(attributes[6])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_metadata_changes_remain_guarded() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let stamp = SourceStamp::from_file(file.as_file()).unwrap();
        assert!(stamp.matches(&stamp));
        assert!(stamp.matches_metadata(&file.as_file().metadata().unwrap()));
        let mut changed = stamp.clone();
        changed.len += 1;
        assert!(!stamp.matches(&changed));
        assert_eq!(stamp.publication_match(&changed), Some(false));
        changed = stamp.clone();
        changed.readonly = !changed.readonly;
        assert!(!stamp.matches(&changed));
        #[cfg(unix)]
        {
            changed = stamp.clone();
            changed.inode = changed.inode.wrapping_add(1);
            assert!(!stamp.matches(&changed));
            changed = stamp.clone();
            changed.uid = changed.uid.wrapping_add(1);
            assert!(!stamp.matches(&changed));
            changed = stamp.clone();
            changed.gid = changed.gid.wrapping_add(1);
            assert!(!stamp.matches(&changed));
        }
    }

    #[cfg(unix)]
    #[test]
    fn chmod_is_rejected_even_when_readonly_is_unchanged() {
        use std::os::unix::fs::PermissionsExt;

        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .unwrap();
        let stamp = SourceStamp::from_file(file.as_file()).unwrap();
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o640))
            .unwrap();
        let changed = SourceStamp::from_file(file.as_file()).unwrap();
        assert_eq!(stamp.readonly, changed.readonly);
        assert!(!stamp.matches(&changed));
    }

    #[cfg(unix)]
    #[test]
    fn changed_ctime_requires_valid_matching_generation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let stamp = SourceStamp::from_file(file.as_file()).unwrap();
        let mut changed = stamp.clone();
        changed.changed_nanos = changed.changed_nanos.wrapping_add(1);
        #[cfg(target_os = "macos")]
        {
            changed.data_generation = None;
            assert!(!stamp.matches(&changed));
            assert_eq!(stamp.publication_match(&changed), None);
            let stamp = SourceStamp {
                data_generation: Some(7),
                ..stamp.clone()
            };
            for (generation, expected, publication) in [
                (Some(7), true, Some(true)),
                (Some(8), false, Some(false)),
                (Some(0), false, None),
            ] {
                changed.data_generation = generation;
                assert_eq!(stamp.matches(&changed), expected);
                assert_eq!(stamp.publication_match(&changed), publication);
            }
            changed = stamp.clone();
            changed.data_generation = Some(8);
            assert!(
                stamp.matches(&changed),
                "unchanged ctime retains existing behavior"
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(!stamp.matches(&changed));
            assert_eq!(stamp.publication_match(&changed), None);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn missing_zero_or_truncated_generation_is_unavailable() {
        let mut attributes = [28, libc::ATTR_CMN_GEN_COUNT, 0, 0, 0, 0, 7];
        assert_eq!(generation_from_attributes(&attributes), Some(7));
        attributes[6] = 0;
        assert_eq!(generation_from_attributes(&attributes), None);
        attributes[6] = 7;
        attributes[1] = 0;
        assert_eq!(generation_from_attributes(&attributes), None);
        attributes[1] = libc::ATTR_CMN_GEN_COUNT;
        attributes[0] = 24;
        assert_eq!(generation_from_attributes(&attributes), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn xattr_changes_preserve_stamp_but_restored_mtime_rewrites_do_not() {
        use std::io::{Seek, SeekFrom, Write};

        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"Casey\n").unwrap();
        let stamp = SourceStamp::from_file(file.as_file()).unwrap();
        if stamp.data_generation.is_none() {
            eprintln!("metadata acceptance requires a valid macOS data generation count");
            return;
        }
        rustix::fs::fsetxattr(
            file.as_file(),
            "com.quarry.source-stamp-test",
            b"1",
            rustix::fs::XattrFlags::empty(),
        )
        .unwrap();
        let metadata_only = SourceStamp::from_file(file.as_file()).unwrap();
        assert!(stamp.matches(&metadata_only));
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(b"Other\n").unwrap();
        file.as_file()
            .set_times(std::fs::FileTimes::new().set_modified(stamp.modified.unwrap()))
            .unwrap();
        let rewritten = SourceStamp::from_file(file.as_file()).unwrap();
        assert_eq!(stamp.len, rewritten.len);
        assert_eq!(stamp.modified, rewritten.modified);
        assert!(!stamp.matches(&rewritten));
    }
    #[cfg(windows)]
    #[test]
    fn windows_identity_rejects_same_size_same_time_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.csv");
        std::fs::write(&path, b"id,name\n1,A\n").unwrap();
        let original = File::open(&path).unwrap();
        let stamp = SourceStamp::from_file(&original).unwrap();
        std::fs::rename(&path, dir.path().join("old.csv")).unwrap();
        std::fs::write(&path, b"name,id\nA,1\n").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(stamp.modified.unwrap()))
            .unwrap();
        let replacement = File::open(&path).unwrap();
        assert!(
            stamp.matches_metadata(&replacement.metadata().unwrap()),
            "ordinary length/mtime/readonly metadata does not identify the selected input"
        );
        let observed = SourceStamp::from_file(&replacement).unwrap();
        assert!(!stamp.matches(&observed));
        assert!(!crate::export::source_matches_stamp(&original, &path, &stamp).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn windows_change_time_rejects_restored_mtime_rewrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.csv");
        std::fs::write(&path, b"id,name\n1,A\n").unwrap();
        let original = File::open(&path).unwrap();
        let stamp = SourceStamp::from_file(&original).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"name,id\nA,1\n").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(stamp.modified.unwrap()))
            .unwrap();
        let observed = SourceStamp::from_file(&File::open(&path).unwrap()).unwrap();
        assert_eq!(stamp.len, observed.len);
        assert_eq!(stamp.modified, observed.modified);
        assert!(!stamp.matches(&observed));
        assert!(!crate::export::source_matches_stamp(&original, &path, &stamp).unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_install_lock_shares_between_app_instances_and_blocks_exclusive_installer() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("install.lock");

        let lock_a = acquire_macos_install_lock_at(&lock_path).unwrap();
        let lock_b = acquire_macos_install_lock_at(&lock_path).unwrap();
        drop(lock_a);
        drop(lock_b);

        // Simulate `scripts/macos-app.sh install` holding an exclusive flock.
        let installer = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        let rc = unsafe { libc::flock(installer.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(rc, 0, "installer exclusive lock should succeed");

        let blocked = acquire_macos_install_lock_at(&lock_path);
        assert!(
            blocked.is_err(),
            "shared app lock must fail while exclusive installer lock is held"
        );
        drop(installer);

        // Once installer releases lock, app lock succeeds again.
        let recovered = acquire_macos_install_lock_at(&lock_path).unwrap();
        drop(recovered);

        // Invalid app IDs are rejected.
        assert!(acquire_macos_install_lock("").is_err());
        assert!(acquire_macos_install_lock("../escape").is_err());
        assert!(acquire_macos_install_lock("a/b").is_err());
    }

    #[test]
    #[cfg(unix)]
    fn replace_regular_file_is_owner_only_overwrites_and_refuses_symlink_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let parent = ContainedDir::ensure_directory(dir.path()).unwrap();
        parent
            .replace_regular_file_atomically("prefs", b"one\n")
            .unwrap();
        parent
            .replace_regular_file_atomically("prefs", b"two\n")
            .unwrap();
        let path = dir.path().join("prefs");
        assert_eq!(std::fs::read(&path).unwrap(), b"two\n");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(ContainedDir::ensure_directory(&link).is_err());
        assert!(!real.join("prefs").exists());
    }
}
