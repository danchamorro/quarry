//! Frozen, bounded folder and glob expansion for Combine Files v2.
use std::cmp::Ordering;
use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use crate::source_stamp::FileIdentity;
#[cfg(not(unix))]
use crate::source_stamp::open_regular_file;
use crate::unicode_nfc::normalize_nfc;
use crate::{CaseSensitivity, QuarryError, SourceStamp};

/// Maximum number of input files allowed in a single combine operation.
pub const MAX_COMBINE_INPUTS: usize = 10_000;
/// Maximum number of directory entries examined during folder/glob expansion.
pub const MAX_COMBINE_EXAMINED_ENTRIES: usize = 100_000;
/// Maximum opt-in recursion depth for folder expansion (`0` = root directory only).
pub const MAX_COMBINE_RECURSION_DEPTH: usize = 16;
/// Maximum number of exclusion rows retained in [`CombineExpansionReport`].
pub const MAX_COMBINE_EXCLUSIONS_REPORTED: usize = 200;
/// Maximum glob pattern length in bytes.
pub const MAX_COMBINE_GLOB_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombineFolderOptions {
    pub root: PathBuf,
    /// Glob matched against file names (or `/` relative paths when the pattern contains `/`).
    pub glob: String,
    /// `0` searches only `root` (non-recursive default); capped at [`MAX_COMBINE_RECURSION_DEPTH`].
    pub max_depth: usize,
    /// Optional destination path checked for aliasing against matched inputs.
    pub destination: Option<PathBuf>,
}

impl Default for CombineFolderOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            glob: "*.csv".to_owned(),
            max_depth: 0,
            destination: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombineExclusionReason {
    Dotfile,
    AppleDouble,
    SymlinkDirectory,
    Compressed,
    NotRegularFile,
}

impl CombineExclusionReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dotfile => "excluded: dotfile",
            Self::AppleDouble => "excluded: AppleDouble",
            Self::SymlinkDirectory => "excluded: symlink directory",
            Self::Compressed => "excluded: compressed",
            Self::NotRegularFile => "excluded: non-regular file",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombineExclusion {
    pub path: PathBuf,
    pub relative_path: String,
    pub reason: CombineExclusionReason,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombineExpansionReport {
    pub root: PathBuf,
    pub glob: String,
    pub max_depth: usize,
    /// Naturally sorted (NFC-normalized with raw-byte tie-break) regular input files.
    pub selected: Vec<PathBuf>,
    pub entries_examined: usize,
    pub exclusions: Vec<CombineExclusion>,
    pub total_exclusions: usize,
    pub compressed_excluded: usize,
    pub symlink_dirs_skipped: usize,
    pub dotfiles_skipped: usize,
    pub apple_double_skipped: usize,
}

impl CombineExpansionReport {
    pub fn truncated_exclusions(&self) -> usize {
        self.total_exclusions.saturating_sub(self.exclusions.len())
    }
}

/// Compare two paths using natural ordering (`part2 < part10`) over Unicode NFC-normalized
/// strings, breaking any ties deterministically by NFC bytes and then raw OS path bytes.
pub fn compare_paths_naturally_nfc(a: &Path, b: &Path, relative_root: Option<&Path>) -> Ordering {
    let a_rel = relative_display(a, relative_root);
    let b_rel = relative_display(b, relative_root);
    compare_natural_nfc_strings(
        &a_rel,
        a.as_os_str().as_encoded_bytes(),
        &b_rel,
        b.as_os_str().as_encoded_bytes(),
    )
}

/// Sort a slice of combine input paths in natural NFC order with deterministic byte tie-break.
pub fn sort_combine_paths_naturally(paths: &mut [PathBuf], relative_root: Option<&Path>) {
    paths.sort_by(|a, b| compare_paths_naturally_nfc(a, b, relative_root));
}

pub(crate) fn compare_natural_nfc_strings(
    a_display: &str,
    a_raw: &[u8],
    b_display: &str,
    b_raw: &[u8],
) -> Ordering {
    let a_nfc = normalize_nfc(a_display);
    let b_nfc = normalize_nfc(b_display);
    let a_key = crate::sort::natural_key(a_nfc.as_bytes(), CaseSensitivity::Sensitive)
        .unwrap_or_else(|_| a_nfc.as_bytes().to_vec());
    let b_key = crate::sort::natural_key(b_nfc.as_bytes(), CaseSensitivity::Sensitive)
        .unwrap_or_else(|_| b_nfc.as_bytes().to_vec());
    a_key
        .cmp(&b_key)
        .then_with(|| a_nfc.as_bytes().cmp(b_nfc.as_bytes()))
        .then_with(|| a_raw.cmp(b_raw))
}

fn relative_display(path: &Path, relative_root: Option<&Path>) -> String {
    let rel = relative_root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    path_to_slash_string(rel)
}

pub(crate) fn path_to_slash_string(path: &Path) -> String {
    let mut parts = Vec::new();
    for comp in path.components() {
        let s = comp.as_os_str().to_string_lossy();
        if !s.is_empty() && s != "/" && s != "\\" {
            parts.push(s.into_owned());
        }
    }
    if parts.is_empty() {
        path.to_string_lossy().into_owned()
    } else {
        parts.join("/")
    }
}

/// Expand a folder + glob into a frozen, naturally sorted list of regular files.
///
/// Enforces bounded entry examination, bounded file selection, bounded recursion depth,
/// dotfile/AppleDouble/symlink-directory/compressed exclusions, symlink resolution with
/// duplicate `(dev, ino)` identity rejection, and destination-alias guards.
pub fn expand_combine_folder(
    options: CombineFolderOptions,
) -> Result<CombineExpansionReport, QuarryError> {
    expand_combine_folder_cancellable(options, None)?
        .ok_or(QuarryError::InvalidOption("folder expansion was cancelled"))
}

/// Cancellable variant of [`expand_combine_folder`] for background desktop expansion jobs.
/// Returns `Ok(None)` when `cancel` is signalled before completion.
pub fn expand_combine_folder_cancellable(
    options: CombineFolderOptions,
    cancel: Option<&AtomicBool>,
) -> Result<Option<CombineExpansionReport>, QuarryError> {
    let is_cancelled = || cancel.is_some_and(|c| c.load(AtomicOrdering::Acquire));
    if is_cancelled() {
        return Ok(None);
    }
    if options.max_depth > MAX_COMBINE_RECURSION_DEPTH {
        return Err(QuarryError::InvalidOption(
            "folder recursion depth exceeds the maximum limit of 16",
        ));
    }
    let glob_text = options.glob.trim().to_owned();
    let glob = GlobPattern::parse(&glob_text)?;

    let root_meta = fs::metadata(&options.root).map_err(|error| QuarryError::CombineFile {
        path: options.root.clone(),
        record: None,
        reason: format!("Could not inspect folder: {error}"),
    })?;
    if !root_meta.is_dir() {
        return Err(QuarryError::CombineFile {
            path: options.root.clone(),
            record: None,
            reason: "Select a directory to expand.".to_owned(),
        });
    }
    let canonical_root = options
        .root
        .canonicalize()
        .map_err(|error| QuarryError::CombineFile {
            path: options.root.clone(),
            record: None,
            reason: format!("Could not resolve folder path: {error}"),
        })?;

    let (dest_canonical, dest_identity) = resolve_destination_alias(options.destination.as_deref());
    if let Some(dest) = options.destination.as_deref() {
        check_destination_matches_glob(dest, &canonical_root, &glob, options.max_depth)?;
    }

    let mut visited_dirs: HashSet<DirId> = HashSet::new();
    #[cfg(unix)]
    let (root_fd, root_id) = open_root_dir_fd(&canonical_root)?;
    #[cfg(not(unix))]
    let root_id = dir_identity(&canonical_root);
    if let Some(ref id) = root_id {
        #[allow(clippy::clone_on_copy)]
        visited_dirs.insert(id.clone());
    }

    let mut queue: VecDeque<QueuedDir> = VecDeque::new();
    queue.push_back(QueuedDir {
        path: canonical_root.clone(),
        rel_components: Vec::new(),
        rel_prefix: String::new(),
        depth: 0,
        expected_id: root_id,
    });

    let mut entries_examined = 0_usize;
    let mut exclusions = Vec::new();
    let mut total_exclusions = 0_usize;
    let mut compressed_excluded = 0_usize;
    let mut symlink_dirs_skipped = 0_usize;
    let mut dotfiles_skipped = 0_usize;
    let mut apple_double_skipped = 0_usize;

    let mut seen_identities: HashSet<FileIdentity> = HashSet::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut selected_entries: Vec<(PathBuf, String)> = Vec::new();

    let mut push_exclusion =
        |path: PathBuf, relative_path: String, reason: CombineExclusionReason, detail: String| {
            total_exclusions += 1;
            match reason {
                CombineExclusionReason::Dotfile => dotfiles_skipped += 1,
                CombineExclusionReason::AppleDouble => apple_double_skipped += 1,
                CombineExclusionReason::SymlinkDirectory => symlink_dirs_skipped += 1,
                CombineExclusionReason::Compressed => compressed_excluded += 1,
                CombineExclusionReason::NotRegularFile => {}
            }
            if exclusions.len() < MAX_COMBINE_EXCLUSIONS_REPORTED {
                exclusions.push(CombineExclusion {
                    path,
                    relative_path,
                    reason,
                    detail,
                });
            }
        };

    while let Some(QueuedDir {
        path: dir_path,
        rel_components,
        rel_prefix,
        depth,
        expected_id: expected_dir_id,
    }) = queue.pop_front()
    {
        if is_cancelled() {
            return Ok(None);
        }

        // Bind enumeration directly to a verified, `O_NOFOLLOW | O_DIRECTORY` descriptor on Unix
        // so queued subdirectories cannot be swapped for symlinks before enumeration.
        #[cfg(unix)]
        let opened_sub_fd = if depth == 0 {
            None
        } else {
            match open_verified_dir_fd(&root_fd, &rel_components, expected_dir_id, &dir_path) {
                Ok(fd) => Some(fd),
                Err(DirOpenError::Excluded(reason, detail)) => {
                    push_exclusion(dir_path, rel_prefix, reason, detail);
                    continue;
                }
                Err(DirOpenError::Fatal(error)) => return Err(error),
            }
        };
        #[cfg(unix)]
        let dir_fd = opened_sub_fd
            .as_ref()
            .map_or(rustix::fd::AsFd::as_fd(&root_fd), rustix::fd::AsFd::as_fd);

        #[cfg(unix)]
        let mut dir_entries = match read_dir_entries_from_fd(
            dir_fd,
            &dir_path,
            &mut entries_examined,
            &is_cancelled,
        )? {
            Some(entries) => entries,
            None => return Ok(None),
        };

        #[cfg(not(unix))]
        let mut dir_entries = {
            if depth > 0 {
                let sym_now = match fs::symlink_metadata(&dir_path) {
                    Ok(m) => m,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        push_exclusion(
                            dir_path,
                            rel_prefix,
                            CombineExclusionReason::NotRegularFile,
                            format!("excluded: directory removed before traversal ({error})"),
                        );
                        continue;
                    }
                    Err(error) => {
                        return Err(QuarryError::CombineFile {
                            path: dir_path,
                            record: None,
                            reason: format!("Could not read directory: {error}"),
                        });
                    }
                };
                if sym_now.file_type().is_symlink() || !sym_now.is_dir() {
                    push_exclusion(
                        dir_path,
                        rel_prefix,
                        CombineExclusionReason::SymlinkDirectory,
                        "excluded: directory replaced by symlink during traversal".to_owned(),
                    );
                    continue;
                }
                if expected_dir_id.is_some() && dir_identity(&dir_path) != expected_dir_id {
                    push_exclusion(
                        dir_path,
                        rel_prefix,
                        CombineExclusionReason::SymlinkDirectory,
                        "excluded: directory identity changed during traversal".to_owned(),
                    );
                    continue;
                }
            }
            let read_dir = fs::read_dir(&dir_path).map_err(|error| QuarryError::CombineFile {
                path: dir_path.clone(),
                record: None,
                reason: format!("Could not read directory: {error}"),
            })?;
            let mut entries: Vec<(PathBuf, OsString, String)> = Vec::new();
            for entry in read_dir {
                if is_cancelled() {
                    return Ok(None);
                }
                entries_examined += 1;
                if entries_examined > MAX_COMBINE_EXAMINED_ENTRIES {
                    return Err(QuarryError::InvalidOption(
                        "folder expansion exceeded the 100,000-entry limit; narrow the folder or recursion depth",
                    ));
                }
                let entry = entry.map_err(|error| QuarryError::CombineFile {
                    path: dir_path.clone(),
                    record: None,
                    reason: format!("Could not read directory entry: {error}"),
                })?;
                let raw_name = entry.file_name();
                let name = raw_name.to_string_lossy().into_owned();
                entries.push((entry.path(), raw_name, name));
            }
            entries
        };

        // Deterministic traversal order across filesystems.
        dir_entries.sort_by(|(pa, _, na), (pb, _, nb)| {
            compare_natural_nfc_strings(
                na,
                pa.as_os_str().as_encoded_bytes(),
                nb,
                pb.as_os_str().as_encoded_bytes(),
            )
        });

        for (entry_path, raw_name, name) in dir_entries {
            let rel_path = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };

            if name.starts_with("._") {
                push_exclusion(
                    entry_path,
                    rel_path,
                    CombineExclusionReason::AppleDouble,
                    CombineExclusionReason::AppleDouble.label().to_owned(),
                );
                continue;
            }
            if name.starts_with('.') {
                push_exclusion(
                    entry_path,
                    rel_path,
                    CombineExclusionReason::Dotfile,
                    CombineExclusionReason::Dotfile.label().to_owned(),
                );
                continue;
            }

            #[cfg(unix)]
            let entry_kind = classify_dir_entry_unix(dir_fd, &raw_name);
            #[cfg(not(unix))]
            let entry_kind = classify_dir_entry_fallback(&entry_path);

            let (is_symlink, _classified_file_id) = match entry_kind {
                Err(error) => {
                    push_exclusion(
                        entry_path,
                        rel_path,
                        CombineExclusionReason::NotRegularFile,
                        format!("excluded: unreadable entry ({error})"),
                    );
                    continue;
                }
                Ok(EntryKind::Symlink) => {
                    #[cfg(unix)]
                    let target_kind = classify_symlink_target_unix(dir_fd, &raw_name);
                    #[cfg(not(unix))]
                    let target_kind = classify_symlink_target_fallback(&entry_path);
                    match target_kind {
                        Ok(EntryKind::Directory(_)) => {
                            push_exclusion(
                                entry_path,
                                rel_path,
                                CombineExclusionReason::SymlinkDirectory,
                                CombineExclusionReason::SymlinkDirectory.label().to_owned(),
                            );
                            continue;
                        }
                        Ok(EntryKind::RegularFile(id)) => (true, id),
                        Ok(_) => {
                            push_exclusion(
                                entry_path,
                                rel_path,
                                CombineExclusionReason::NotRegularFile,
                                CombineExclusionReason::NotRegularFile.label().to_owned(),
                            );
                            continue;
                        }
                        Err(error) => {
                            // Symlink loops (ELOOP) or dangling directory links must never abort
                            // traversal of sibling files or recurse infinitely.
                            let is_loop = is_symlink_loop(&error);
                            let reason = if is_loop {
                                CombineExclusionReason::SymlinkDirectory
                            } else {
                                CombineExclusionReason::NotRegularFile
                            };
                            let detail = if is_loop {
                                "excluded: symlink loop".to_owned()
                            } else {
                                format!("excluded: broken symlink ({error})")
                            };
                            push_exclusion(entry_path, rel_path, reason, detail);
                            continue;
                        }
                    }
                }
                Ok(EntryKind::Directory(dir_id)) => {
                    if depth < options.max_depth {
                        let mut child_components = rel_components.clone();
                        child_components.push(raw_name);
                        if let Some(id) = dir_id {
                            #[allow(clippy::clone_on_copy)]
                            let inserted = visited_dirs.insert(id.clone());
                            if inserted {
                                queue.push_back(QueuedDir {
                                    path: entry_path,
                                    rel_components: child_components,
                                    rel_prefix: rel_path,
                                    depth: depth + 1,
                                    expected_id: Some(id),
                                });
                            } else {
                                push_exclusion(
                                    entry_path,
                                    rel_path,
                                    CombineExclusionReason::SymlinkDirectory,
                                    "excluded: repeated directory mount/link".to_owned(),
                                );
                            }
                        } else {
                            queue.push_back(QueuedDir {
                                path: entry_path,
                                rel_components: child_components,
                                rel_prefix: rel_path,
                                depth: depth + 1,
                                expected_id: None,
                            });
                        }
                    }
                    continue;
                }
                Ok(EntryKind::RegularFile(id)) => (false, id),
                Ok(EntryKind::Other) => {
                    push_exclusion(
                        entry_path,
                        rel_path,
                        CombineExclusionReason::NotRegularFile,
                        CombineExclusionReason::NotRegularFile.label().to_owned(),
                    );
                    continue;
                }
            };

            if is_cancelled() {
                return Ok(None);
            }

            let match_target = if glob.matches_relative_path {
                normalize_nfc(&rel_path)
            } else {
                normalize_nfc(&name)
            };

            if let Some(uncompressed_stem) = strip_compressed_extension(&match_target) {
                if glob.matches(&match_target) || glob.matches(uncompressed_stem) {
                    push_exclusion(
                        entry_path,
                        rel_path,
                        CombineExclusionReason::Compressed,
                        CombineExclusionReason::Compressed.label().to_owned(),
                    );
                }
                continue;
            }

            if !glob.matches(&match_target) {
                continue;
            }

            // Open nonblocking (`O_NONBLOCK` + `fstat`) relative to the verified directory fd on
            // Unix so neither a concurrent FIFO swap nor a swapped ancestor directory can redirect
            // the open outside the verified tree.
            #[cfg(unix)]
            let mut file = match open_regular_file_at(dir_fd, &raw_name) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    push_exclusion(
                        entry_path,
                        rel_path,
                        CombineExclusionReason::NotRegularFile,
                        CombineExclusionReason::NotRegularFile.label().to_owned(),
                    );
                    continue;
                }
                Err(error) => {
                    return Err(QuarryError::CombineFile {
                        path: entry_path,
                        record: None,
                        reason: error.to_string(),
                    });
                }
            };
            #[cfg(unix)]
            if let Some(expected_dev_ino) = _classified_file_id {
                use std::os::unix::fs::MetadataExt;
                let opened_meta = file.metadata().map_err(|error| QuarryError::CombineFile {
                    path: entry_path.clone(),
                    record: None,
                    reason: error.to_string(),
                })?;
                if (opened_meta.dev(), opened_meta.ino()) != expected_dev_ino {
                    return Err(QuarryError::CombineFile {
                        path: entry_path,
                        record: None,
                        reason: "Folder structure changed during expansion (a file was replaced while scanning). Retry folder expansion.".to_owned(),
                    });
                }
            }
            #[cfg(unix)]
            let stamp = SourceStamp::from_file(&file)?;
            #[cfg(unix)]
            let identity = stamp.file_identity();
            #[cfg(unix)]
            let canonical = resolve_verified_entry_path_unix(
                &canonical_root,
                root_id,
                &rel_components,
                expected_dir_id,
                &entry_path,
                is_symlink,
                identity,
            )?;

            #[cfg(not(unix))]
            let canonical = {
                let _ = is_symlink;
                entry_path
                    .canonicalize()
                    .map_err(|error| QuarryError::CombineFile {
                        path: entry_path.clone(),
                        record: None,
                        reason: format!("Could not resolve file path: {error}"),
                    })?
            };
            #[cfg(not(unix))]
            let mut file = match open_regular_file(&canonical) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    push_exclusion(
                        entry_path,
                        rel_path,
                        CombineExclusionReason::NotRegularFile,
                        CombineExclusionReason::NotRegularFile.label().to_owned(),
                    );
                    continue;
                }
                Err(error) => {
                    return Err(QuarryError::CombineFile {
                        path: entry_path,
                        record: None,
                        reason: error.to_string(),
                    });
                }
            };
            #[cfg(not(unix))]
            let stamp = SourceStamp::from_file(&file)?;
            #[cfg(not(unix))]
            let identity = stamp.file_identity();

            // Check both the matched entry path and resolved canonical target path so a symlink
            // like `link.csv -> real.csv.gz` is excluded consistently during expansion.
            let compressed_entry =
                crate::compressed::compressed_file_problem(&mut file, &entry_path, "Combine Files")
                    .map_err(|error| QuarryError::CombineFile {
                        path: entry_path.clone(),
                        record: None,
                        reason: error.to_string(),
                    })?
                    .is_some();
            let compressed_target = !compressed_entry
                && canonical != entry_path
                && crate::compressed::compressed_file_problem(
                    &mut file,
                    &canonical,
                    "Combine Files",
                )
                .map_err(|error| QuarryError::CombineFile {
                    path: entry_path.clone(),
                    record: None,
                    reason: error.to_string(),
                })?
                .is_some();
            if compressed_entry || compressed_target {
                push_exclusion(
                    entry_path,
                    rel_path,
                    CombineExclusionReason::Compressed,
                    CombineExclusionReason::Compressed.label().to_owned(),
                );
                continue;
            }

            if dest_canonical.as_ref().is_some_and(|d| d == &canonical)
                || dest_identity
                    .zip(identity)
                    .is_some_and(|(dest_id, file_id)| dest_id == file_id)
            {
                return Err(QuarryError::CombineFile {
                    path: entry_path,
                    record: None,
                    reason: "Matched input file aliases the chosen output destination. Choose a different output path.".to_owned(),
                });
            }

            let duplicate_identity = identity.is_some_and(|id| !seen_identities.insert(id));
            let duplicate_path = !seen_paths.insert(canonical.clone());
            if duplicate_identity || duplicate_path {
                return Err(QuarryError::CombineFile {
                    path: entry_path,
                    record: None,
                    reason: "Duplicate file identity detected (a symlink or hardlink resolves to the same file as another input).".to_owned(),
                });
            }

            if selected_entries.len() >= MAX_COMBINE_INPUTS {
                return Err(QuarryError::InvalidOption(
                    "folder expansion matched more than 10,000 files; narrow the glob pattern or folder",
                ));
            }
            selected_entries.push((canonical, rel_path));
        }
    }

    selected_entries.sort_by(|(pa, ra), (pb, rb)| {
        compare_natural_nfc_strings(
            ra,
            pa.as_os_str().as_encoded_bytes(),
            rb,
            pb.as_os_str().as_encoded_bytes(),
        )
    });

    if is_cancelled() {
        return Ok(None);
    }

    Ok(Some(CombineExpansionReport {
        root: canonical_root,
        glob: glob_text,
        max_depth: options.max_depth,
        selected: selected_entries.into_iter().map(|(p, _)| p).collect(),
        entries_examined,
        exclusions,
        total_exclusions,
        compressed_excluded,
        symlink_dirs_skipped,
        dotfiles_skipped,
        apple_double_skipped,
    }))
}

/// Rejects a chosen output destination that falls within a folder expansion's root/depth
/// and matches its glob pattern (preventing self-matching outputs on repeated or concurrent runs).
pub fn check_combine_destination_against_expansion(
    destination: &Path,
    root: &Path,
    glob: &str,
    max_depth: usize,
) -> Result<(), QuarryError> {
    if max_depth > MAX_COMBINE_RECURSION_DEPTH {
        return Err(QuarryError::InvalidOption(
            "folder recursion depth exceeds the maximum limit of 16",
        ));
    }
    let parsed_glob = GlobPattern::parse(glob.trim())?;
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    check_destination_matches_glob(destination, &canonical_root, &parsed_glob, max_depth)
}

fn check_destination_matches_glob(
    destination: &Path,
    canonical_root: &Path,
    glob: &GlobPattern,
    max_depth: usize,
) -> Result<(), QuarryError> {
    let (Some(dest_canon), _) = resolve_destination_alias(Some(destination)) else {
        return Ok(());
    };
    let Ok(rel) = dest_canon.strip_prefix(canonical_root) else {
        return Ok(());
    };
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        if let std::path::Component::Normal(os) = comp {
            parts.push(os.to_string_lossy().into_owned());
        }
    }
    if parts.is_empty() {
        return Ok(());
    }
    let depth = parts.len().saturating_sub(1);
    if depth > max_depth {
        return Ok(());
    }
    if parts.iter().any(|p| p.starts_with('.')) {
        return Ok(());
    }
    let name = parts.last().expect("non-empty parts");
    let rel_str = parts.join("/");
    let target = if glob.matches_relative_path {
        normalize_nfc(&rel_str)
    } else {
        normalize_nfc(name)
    };
    if glob.matches(&target) {
        return Err(QuarryError::CombineFile {
            path: destination.to_path_buf(),
            record: None,
            reason: "Output destination matches this folder expansion pattern. Choose a different folder or a filename that does not match the glob.".to_owned(),
        });
    }
    Ok(())
}

fn resolve_destination_alias(
    destination: Option<&Path>,
) -> (Option<PathBuf>, Option<FileIdentity>) {
    let Some(dest) = destination else {
        return (None, None);
    };
    let identity = FileIdentity::from_path(dest).ok().flatten();
    if let Ok(canon) = dest.canonicalize() {
        return (Some(canon), identity);
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canon = parent
        .canonicalize()
        .ok()
        .and_then(|dir| dest.file_name().map(|name| dir.join(name)));
    (canon, identity)
}

fn strip_compressed_extension(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    for suffix in [".gz", ".gzip", ".zst", ".zstd"] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return Some(&name[..name.len() - suffix.len()]);
        }
    }
    None
}

fn is_symlink_loop(error: &std::io::Error) -> bool {
    #[cfg(target_os = "macos")]
    const ELOOP: i32 = 62;
    #[cfg(target_os = "linux")]
    const ELOOP: i32 = 40;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        error.raw_os_error() == Some(ELOOP)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        error
            .to_string()
            .to_ascii_lowercase()
            .contains("symbolic link")
    }
}

#[cfg(unix)]
type DirId = (u64, u64);
#[cfg(not(unix))]
type DirId = PathBuf;

struct QueuedDir {
    path: PathBuf,
    rel_components: Vec<OsString>,
    rel_prefix: String,
    depth: usize,
    expected_id: Option<DirId>,
}

#[cfg(unix)]
type DirEntryItem = (PathBuf, OsString, String);

enum EntryKind {
    Symlink,
    Directory(Option<DirId>),
    RegularFile(Option<DirId>),
    Other,
}

#[cfg(unix)]
enum DirOpenError {
    Excluded(CombineExclusionReason, String),
    Fatal(QuarryError),
}

#[cfg(unix)]
fn open_root_dir_fd(
    canonical_root: &Path,
) -> Result<(rustix::fd::OwnedFd, Option<DirId>), QuarryError> {
    use rustix::fs::{Mode, OFlags, fstat, open};
    let fd = open(
        canonical_root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| {
        let error = std::io::Error::from(err);
        QuarryError::CombineFile {
            path: canonical_root.to_path_buf(),
            record: None,
            reason: format!("Could not open folder: {error}"),
        }
    })?;
    let id = fstat(&fd).ok().map(|stat| {
        #[allow(clippy::unnecessary_cast)]
        (stat.st_dev as u64, stat.st_ino as u64)
    });
    Ok((fd, id))
}

#[cfg(unix)]
fn open_verified_dir_fd(
    root_fd: &rustix::fd::OwnedFd,
    rel_components: &[OsString],
    expected_dir_id: Option<DirId>,
    dir_path: &Path,
) -> Result<rustix::fd::OwnedFd, DirOpenError> {
    use rustix::fd::AsFd;
    use rustix::fs::{Mode, OFlags, fstat, openat};
    let mut current: Option<rustix::fd::OwnedFd> = None;
    for comp in rel_components {
        let parent_fd = current.as_ref().map_or(root_fd.as_fd(), AsFd::as_fd);
        match openat(
            parent_fd,
            comp.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(next) => current = Some(next),
            Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
                return Err(DirOpenError::Excluded(
                    CombineExclusionReason::SymlinkDirectory,
                    "excluded: directory replaced by symlink during traversal".to_owned(),
                ));
            }
            Err(rustix::io::Errno::NOENT) => {
                return Err(DirOpenError::Excluded(
                    CombineExclusionReason::NotRegularFile,
                    "excluded: directory removed before traversal".to_owned(),
                ));
            }
            Err(err) => {
                let io_err = std::io::Error::from(err);
                return Err(DirOpenError::Fatal(QuarryError::CombineFile {
                    path: dir_path.to_path_buf(),
                    record: None,
                    reason: format!("Could not read directory: {io_err}"),
                }));
            }
        }
    }
    let dir_fd = current.expect("depth > 0 has non-empty rel_components");
    let stat = fstat(&dir_fd).map_err(|err| {
        let io_err = std::io::Error::from(err);
        DirOpenError::Fatal(QuarryError::CombineFile {
            path: dir_path.to_path_buf(),
            record: None,
            reason: format!("Could not inspect directory: {io_err}"),
        })
    })?;
    #[allow(clippy::unnecessary_cast)]
    let actual_id = (stat.st_dev as u64, stat.st_ino as u64);
    if let Some(expected) = expected_dir_id
        && actual_id != expected
    {
        return Err(DirOpenError::Excluded(
            CombineExclusionReason::SymlinkDirectory,
            "excluded: directory identity changed during traversal".to_owned(),
        ));
    }
    Ok(dir_fd)
}

#[cfg(unix)]
fn read_dir_entries_from_fd(
    dir_fd: rustix::fd::BorrowedFd<'_>,
    dir_path: &Path,
    entries_examined: &mut usize,
    is_cancelled: &impl Fn() -> bool,
) -> Result<Option<Vec<DirEntryItem>>, QuarryError> {
    use std::os::unix::ffi::OsStringExt;
    let mut dir = rustix::fs::Dir::read_from(dir_fd).map_err(|err| {
        let error = std::io::Error::from(err);
        QuarryError::CombineFile {
            path: dir_path.to_path_buf(),
            record: None,
            reason: format!("Could not read directory: {error}"),
        }
    })?;
    let mut entries = Vec::new();
    while let Some(entry) = dir.read() {
        if is_cancelled() {
            return Ok(None);
        }
        let entry = entry.map_err(|err| {
            let error = std::io::Error::from(err);
            QuarryError::CombineFile {
                path: dir_path.to_path_buf(),
                record: None,
                reason: format!("Could not read directory entry: {error}"),
            }
        })?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        *entries_examined += 1;
        if *entries_examined > MAX_COMBINE_EXAMINED_ENTRIES {
            return Err(QuarryError::InvalidOption(
                "folder expansion exceeded the 100,000-entry limit; narrow the folder or recursion depth",
            ));
        }
        let raw_name = OsString::from_vec(bytes.to_vec());
        let name = raw_name.to_string_lossy().into_owned();
        entries.push((dir_path.join(&raw_name), raw_name, name));
    }
    Ok(Some(entries))
}

#[cfg(unix)]
fn classify_dir_entry_unix(
    dir_fd: rustix::fd::BorrowedFd<'_>,
    raw_name: &OsString,
) -> Result<EntryKind, std::io::Error> {
    use rustix::fs::{AtFlags, FileType, statat};
    let stat = statat(dir_fd, raw_name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
        .map_err(std::io::Error::from)?;
    Ok(match FileType::from_raw_mode(stat.st_mode) {
        FileType::Symlink => EntryKind::Symlink,
        FileType::Directory => {
            #[allow(clippy::unnecessary_cast)]
            let id = (stat.st_dev as u64, stat.st_ino as u64);
            EntryKind::Directory(Some(id))
        }
        FileType::RegularFile => {
            #[allow(clippy::unnecessary_cast)]
            let id = (stat.st_dev as u64, stat.st_ino as u64);
            EntryKind::RegularFile(Some(id))
        }
        _ => EntryKind::Other,
    })
}

#[cfg(unix)]
fn classify_symlink_target_unix(
    dir_fd: rustix::fd::BorrowedFd<'_>,
    raw_name: &OsString,
) -> Result<EntryKind, std::io::Error> {
    use rustix::fs::{AtFlags, FileType, statat};
    let stat =
        statat(dir_fd, raw_name.as_os_str(), AtFlags::empty()).map_err(std::io::Error::from)?;
    Ok(match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => EntryKind::Directory(None),
        FileType::RegularFile => {
            #[allow(clippy::unnecessary_cast)]
            let id = (stat.st_dev as u64, stat.st_ino as u64);
            EntryKind::RegularFile(Some(id))
        }
        _ => EntryKind::Other,
    })
}

#[cfg(unix)]
fn open_regular_file_at(
    dir_fd: rustix::fd::BorrowedFd<'_>,
    raw_name: &OsString,
) -> std::io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, openat};
    let fd = openat(
        dir_fd,
        raw_name.as_os_str(),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(std::io::Error::from)?;
    let file = fs::File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(unix)]
fn resolve_verified_entry_path_unix(
    canonical_root: &Path,
    root_id: Option<DirId>,
    rel_components: &[OsString],
    expected_dir_id: Option<DirId>,
    entry_path: &Path,
    is_symlink: bool,
    opened_identity: Option<FileIdentity>,
) -> Result<PathBuf, QuarryError> {
    use rustix::fs::{Mode, OFlags, fstat, open};
    let changed_err = || {
        QuarryError::CombineFile {
        path: entry_path.to_path_buf(),
        record: None,
        reason: "Folder structure changed during expansion (a directory or ancestor was replaced). Retry folder expansion.".to_owned(),
    }
    };
    if canonical_root.canonicalize().ok().as_deref() != Some(canonical_root) {
        return Err(changed_err());
    }
    let fresh_root = open(
        canonical_root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| changed_err())?;
    let root_stat = fstat(&fresh_root).map_err(|_| changed_err())?;
    #[allow(clippy::unnecessary_cast)]
    let fresh_root_id = (root_stat.st_dev as u64, root_stat.st_ino as u64);
    if let Some(expected_root) = root_id
        && fresh_root_id != expected_root
    {
        return Err(changed_err());
    }
    if !rel_components.is_empty() {
        open_verified_dir_fd(&fresh_root, rel_components, expected_dir_id, entry_path)
            .map_err(|_| changed_err())?;
    }
    let canonical = entry_path
        .canonicalize()
        .map_err(|error| QuarryError::CombineFile {
            path: entry_path.to_path_buf(),
            record: None,
            reason: format!("Could not resolve file path: {error}"),
        })?;
    if !is_symlink && let Some(expected_dir) = expected_dir_id {
        let parent_id = canonical.parent().and_then(|parent| {
            use std::os::unix::fs::MetadataExt;
            fs::symlink_metadata(parent)
                .ok()
                .map(|m| (m.dev(), m.ino()))
        });
        if parent_id != Some(expected_dir) {
            return Err(changed_err());
        }
    }
    if let Some(expected_file_id) = opened_identity {
        let canonical_id = FileIdentity::from_path(&canonical).ok().flatten();
        if canonical_id != Some(expected_file_id) {
            return Err(changed_err());
        }
    }
    Ok(canonical)
}

#[cfg(not(unix))]
fn classify_dir_entry_fallback(entry_path: &Path) -> Result<EntryKind, std::io::Error> {
    let sym_meta = fs::symlink_metadata(entry_path)?;
    Ok(if sym_meta.file_type().is_symlink() {
        EntryKind::Symlink
    } else if sym_meta.is_dir() {
        EntryKind::Directory(dir_identity(entry_path))
    } else if sym_meta.is_file() {
        EntryKind::RegularFile(None)
    } else {
        EntryKind::Other
    })
}

#[cfg(not(unix))]
fn classify_symlink_target_fallback(entry_path: &Path) -> Result<EntryKind, std::io::Error> {
    let target_meta = fs::metadata(entry_path)?;
    Ok(if target_meta.is_dir() {
        EntryKind::Directory(None)
    } else if target_meta.is_file() {
        EntryKind::RegularFile(None)
    } else {
        EntryKind::Other
    })
}

#[cfg(not(unix))]
fn dir_identity(path: &Path) -> Option<DirId> {
    path.canonicalize().ok()
}

// =============================================================================
// Bounded zero-dependency glob matcher
// =============================================================================

#[derive(Clone, Debug)]
enum GlobToken {
    /// Matches any characters except `/` (or any characters for basename globs).
    Star,
    /// Matches any characters including `/`.
    DoubleStar,
    /// `**/` path segment: matches zero directory segments or any prefix ending with `/`.
    DoubleStarSlash,
    /// Matches any single character except `/`.
    Question,
    /// Exact Unicode scalar value.
    Literal(char),
    /// Bracket character class `[abc]`, `[a-z]`, `[!a-z]`.
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

#[derive(Clone, Debug)]
struct GlobPattern {
    tokens: Vec<GlobToken>,
    matches_relative_path: bool,
}

impl GlobPattern {
    fn parse(raw: &str) -> Result<Self, QuarryError> {
        if raw.is_empty() {
            return Err(QuarryError::InvalidOption("glob pattern cannot be empty"));
        }
        if raw.len() > MAX_COMBINE_GLOB_BYTES {
            return Err(QuarryError::InvalidOption(
                "glob pattern exceeds the 256-byte limit",
            ));
        }
        let normalized = normalize_nfc(raw).replace('\\', "/");
        let matches_relative_path = normalized.contains('/');
        let chars: Vec<char> = normalized.chars().collect();
        let mut tokens = Vec::with_capacity(chars.len());
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '*' => {
                    if i + 1 < chars.len() && chars[i + 1] == '*' {
                        let at_segment_start = i == 0 || chars[i - 1] == '/';
                        while i + 1 < chars.len() && chars[i + 1] == '*' {
                            i += 1;
                        }
                        if at_segment_start && i + 1 < chars.len() && chars[i + 1] == '/' {
                            i += 1; // consume '/'
                            if !matches!(tokens.last(), Some(GlobToken::DoubleStarSlash)) {
                                tokens.push(GlobToken::DoubleStarSlash);
                            }
                        } else if !matches!(tokens.last(), Some(GlobToken::DoubleStar)) {
                            tokens.push(GlobToken::DoubleStar);
                        }
                    } else if !matches!(
                        tokens.last(),
                        Some(GlobToken::Star | GlobToken::DoubleStar)
                    ) {
                        tokens.push(GlobToken::Star);
                    }
                    i += 1;
                }
                '?' => {
                    tokens.push(GlobToken::Question);
                    i += 1;
                }
                '[' => {
                    i += 1;
                    let mut negated = false;
                    if i < chars.len() && (chars[i] == '!' || chars[i] == '^') {
                        negated = true;
                        i += 1;
                    }
                    let mut ranges = Vec::new();
                    let mut closed = false;
                    while i < chars.len() {
                        if chars[i] == ']' && !ranges.is_empty() {
                            closed = true;
                            i += 1;
                            break;
                        }
                        let start = chars[i];
                        i += 1;
                        if i + 1 < chars.len() && chars[i] == '-' && chars[i + 1] != ']' {
                            let end = chars[i + 1];
                            if start > end {
                                return Err(QuarryError::InvalidOption(
                                    "glob character range start exceeds end",
                                ));
                            }
                            ranges.push((start, end));
                            i += 2;
                        } else {
                            ranges.push((start, start));
                        }
                    }
                    if !closed {
                        return Err(QuarryError::InvalidOption(
                            "unclosed '[' character class in glob pattern",
                        ));
                    }
                    tokens.push(GlobToken::Class { negated, ranges });
                }
                ch => {
                    tokens.push(GlobToken::Literal(ch));
                    i += 1;
                }
            }
        }
        Ok(Self {
            tokens,
            matches_relative_path,
        })
    }

    /// Iterative O(tokens * chars) DP match — immune to catastrophic backtracking.
    fn matches(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let m = self.tokens.len();
        let n = chars.len();
        let mut prev = vec![false; n + 1];
        let mut curr = vec![false; n + 1];
        prev[0] = true;

        for token in &self.tokens {
            curr.fill(false);
            match token {
                GlobToken::DoubleStar => {
                    let mut seen_true = false;
                    for j in 0..=n {
                        if prev[j] {
                            seen_true = true;
                        }
                        curr[j] = seen_true;
                    }
                }
                GlobToken::DoubleStarSlash => {
                    let mut seen_true = false;
                    for j in 0..=n {
                        if prev[j] {
                            curr[j] = true;
                            seen_true = true;
                        }
                        if j > 0 && chars[j - 1] == '/' && seen_true {
                            curr[j] = true;
                        }
                    }
                }
                GlobToken::Star => {
                    let mut run_true = false;
                    for j in 0..=n {
                        if j > 0 && self.matches_relative_path && chars[j - 1] == '/' {
                            run_true = false;
                        }
                        if prev[j] {
                            run_true = true;
                        }
                        curr[j] = run_true;
                    }
                }
                GlobToken::Question => {
                    for j in 1..=n {
                        if prev[j - 1] && (!self.matches_relative_path || chars[j - 1] != '/') {
                            curr[j] = true;
                        }
                    }
                }
                GlobToken::Literal(expected) => {
                    for j in 1..=n {
                        if prev[j - 1] && chars[j - 1] == *expected {
                            curr[j] = true;
                        }
                    }
                }
                GlobToken::Class { negated, ranges } => {
                    for j in 1..=n {
                        if !prev[j - 1] {
                            continue;
                        }
                        let c = chars[j - 1];
                        if self.matches_relative_path && c == '/' {
                            continue;
                        }
                        let in_set = ranges.iter().any(|&(lo, hi)| c >= lo && c <= hi);
                        if in_set != *negated {
                            curr[j] = true;
                        }
                    }
                }
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        let _ = m;
        prev[n]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn nfc_normalizes_latin_hangul_and_multi_mark_sequences() {
        // NFD "cafe\u{0301}" -> NFC "caf\u{00E9}"
        assert_eq!(normalize_nfc("cafe\u{0301}_2.csv"), "caf\u{00E9}_2.csv");
        // Multi combining marks in different orders normalize identically
        assert_eq!(
            normalize_nfc("a\u{0323}\u{0302}"),
            normalize_nfc("a\u{0302}\u{0323}")
        );
        // Hangul Jamo L+V+T -> precomposed syllable
        assert_eq!(normalize_nfc("\u{1112}\u{1161}\u{11AB}"), "\u{D55C}");
        // Singleton decomposition: Angstrom sign -> A with ring above
        assert_eq!(normalize_nfc("\u{212B}"), "\u{00C5}");
    }

    #[test]
    fn natural_nfc_order_sorts_numbers_and_nfd_names() {
        let mut names = vec![
            PathBuf::from("part10.csv"),
            PathBuf::from("part2.csv"),
            PathBuf::from("part1.csv"),
            PathBuf::from("cafe\u{0301}_10.csv"),
            PathBuf::from("caf\u{00E9}_2.csv"),
        ];
        sort_combine_paths_naturally(&mut names, None);
        let rendered: Vec<String> = names
            .iter()
            .map(|p| normalize_nfc(&p.to_string_lossy()))
            .collect();
        assert_eq!(
            rendered,
            vec![
                "caf\u{00E9}_2.csv",
                "caf\u{00E9}_10.csv",
                "part1.csv",
                "part2.csv",
                "part10.csv",
            ]
        );
    }

    #[test]
    fn glob_matches_patterns_and_rejects_invalid() {
        let g = GlobPattern::parse("sales_[0-9]?.csv").unwrap();
        assert!(g.matches("sales_01.csv"));
        assert!(!g.matches("sales_001.csv"));
        assert!(!g.matches("sales_a1.csv"));

        let nested = GlobPattern::parse("202?/*.csv").unwrap();
        assert!(nested.matches("2025/a.csv"));
        assert!(!nested.matches("2025/sub/a.csv"));

        let deep = GlobPattern::parse("**/*.csv").unwrap();
        assert!(deep.matches("a.csv"));
        assert!(deep.matches("2025/a.csv"));
        assert!(deep.matches("2025/sub/a.csv"));
        assert!(!deep.matches("2025/sub/a.tsv"));

        let mid = GlobPattern::parse("data/**/part.csv").unwrap();
        assert!(mid.matches("data/part.csv"));
        assert!(mid.matches("data/a/part.csv"));
        assert!(mid.matches("data/a/b/part.csv"));
        assert!(!mid.matches("datapart.csv"));

        assert!(GlobPattern::parse("").is_err());
        assert!(GlobPattern::parse("[unclosed").is_err());
        assert!(GlobPattern::parse("[z-a]").is_err());
    }

    #[test]
    fn expand_folder_excludes_dotfiles_appledouble_compressed_and_sorts_naturally() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("part10.csv"), "a,b\n10,x\n").unwrap();
        fs::write(dir.path().join("part2.csv"), "a,b\n2,y\n").unwrap();
        fs::write(dir.path().join("._part2.csv"), "appledouble").unwrap();
        fs::write(dir.path().join(".DS_Store"), "ds").unwrap();
        fs::write(dir.path().join(".hidden.csv"), "a,b\n0,z\n").unwrap();
        fs::write(dir.path().join("part3.csv.gz"), b"\x1f\x8b\x08\x00").unwrap();
        fs::write(dir.path().join("part4.csv.zst"), b"\x28\xb5\x2f\xfd").unwrap();
        fs::write(dir.path().join("notes.txt"), "ignore me").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/part1.csv"), "a,b\n1,s\n").unwrap();

        let report = expand_combine_folder(CombineFolderOptions {
            root: dir.path().to_path_buf(),
            glob: "*.csv".to_owned(),
            max_depth: 0,
            destination: None,
        })
        .unwrap();

        let names: Vec<String> = report
            .selected
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["part2.csv", "part10.csv"]);
        assert_eq!(report.apple_double_skipped, 1);
        assert_eq!(report.dotfiles_skipped, 2);
        assert_eq!(report.compressed_excluded, 2);
        assert!(
            report
                .exclusions
                .iter()
                .any(|e| e.relative_path == "part3.csv.gz"
                    && e.reason == CombineExclusionReason::Compressed
                    && e.detail == "excluded: compressed")
        );
        assert!(
            report
                .exclusions
                .iter()
                .any(|e| e.relative_path == "part4.csv.zst"
                    && e.reason == CombineExclusionReason::Compressed)
        );
    }

    #[cfg(unix)]
    #[test]
    fn expand_folder_skips_symlink_dir_loops_and_rejects_duplicate_file_identity() {
        use std::os::unix::fs::symlink;

        let dir = tempdir().unwrap();
        let a = dir.path().join("a.csv");
        let b = dir.path().join("b.csv");
        fs::write(&a, "id\n1\n").unwrap();
        fs::write(&b, "id\n2\n").unwrap();
        // Symlink directory loop back to root
        symlink(dir.path(), dir.path().join("loop_dir")).unwrap();

        let ok = expand_combine_folder(CombineFolderOptions {
            root: dir.path().to_path_buf(),
            glob: "*.csv".to_owned(),
            max_depth: 4,
            destination: None,
        })
        .unwrap();
        assert_eq!(ok.selected.len(), 2);
        assert_eq!(ok.symlink_dirs_skipped, 1);

        // Symlinked file aliasing a.csv -> must be rejected as duplicate (dev, ino)
        symlink(&a, dir.path().join("a_link.csv")).unwrap();
        let err = expand_combine_folder(CombineFolderOptions {
            root: dir.path().to_path_buf(),
            glob: "*.csv".to_owned(),
            max_depth: 0,
            destination: None,
        })
        .unwrap_err();
        assert!(
            err.to_string().contains("Duplicate file identity"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn expand_folder_rejects_destination_matching_glob() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.csv");
        let b = dir.path().join("b.csv");
        fs::write(&a, "id\n1\n").unwrap();
        fs::write(&b, "id\n2\n").unwrap();

        // Non-existent destination inside root matching `*.csv` is rejected.
        let new_matching = dir.path().join("combined.csv");
        let err = expand_combine_folder(CombineFolderOptions {
            root: dir.path().to_path_buf(),
            glob: "*.csv".to_owned(),
            max_depth: 0,
            destination: Some(new_matching.clone()),
        })
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("matches this folder expansion pattern"),
            "unexpected error: {err}"
        );

        // Post-expansion helper rejects the same path, while non-matching extension or sibling folder succeeds.
        assert!(
            check_combine_destination_against_expansion(&new_matching, dir.path(), "*.csv", 0)
                .is_err()
        );
        assert!(
            check_combine_destination_against_expansion(
                &dir.path().join("combined.tsv"),
                dir.path(),
                "*.csv",
                0
            )
            .is_ok()
        );
        let sibling = tempdir().unwrap();
        assert!(
            check_combine_destination_against_expansion(
                &sibling.path().join("combined.csv"),
                dir.path(),
                "*.csv",
                0
            )
            .is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn expand_folder_excludes_symlink_pointing_to_compressed_extension_file() {
        use std::os::unix::fs::symlink;
        let dir = tempdir().unwrap();
        let target_dir = tempdir().unwrap();
        let good = dir.path().join("good.csv");
        let fake_gz = target_dir.path().join("archive.csv.gz");
        fs::write(&good, "id\n1\n").unwrap();
        // Plain bytes with a `.gz` target name: `compressed_file_problem` rejects `.gz` targets.
        fs::write(&fake_gz, "id\n2\n").unwrap();
        symlink(&fake_gz, dir.path().join("alias.csv")).unwrap();

        let report = expand_combine_folder(CombineFolderOptions {
            root: dir.path().to_path_buf(),
            glob: "*.csv".to_owned(),
            max_depth: 0,
            destination: None,
        })
        .unwrap();
        assert_eq!(report.selected.len(), 1);
        assert!(report.selected[0].ends_with("good.csv"));
        assert_eq!(report.compressed_excluded, 1);
        assert!(report.exclusions.iter().any(|e| {
            e.relative_path == "alias.csv" && e.reason == CombineExclusionReason::Compressed
        }));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_verified_entry_path_rejects_root_replaced_by_symlink() {
        use std::os::unix::fs::symlink;
        let base = tempdir().unwrap();
        let root = base.path().join("root");
        let outside = base.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(root.join("a.csv"), "id\n1\n").unwrap();
        fs::write(outside.join("a.csv"), "id\n999\n").unwrap();

        let canonical_root = root.canonicalize().unwrap();
        let (root_fd, root_id) = open_root_dir_fd(&canonical_root).unwrap();
        let raw_name = OsString::from("a.csv");
        let entry_path = canonical_root.join(&raw_name);

        // Simulate attacker renaming `root` and replacing it with a symlink to `outside`
        // after `root_fd` was opened.
        let moved = base.path().join("root_old");
        fs::rename(&canonical_root, &moved).unwrap();
        symlink(&outside, &canonical_root).unwrap();

        let file = open_regular_file_at(rustix::fd::AsFd::as_fd(&root_fd), &raw_name).unwrap();
        let identity = SourceStamp::from_file(&file).unwrap().file_identity();
        let err = resolve_verified_entry_path_unix(
            &canonical_root,
            root_id,
            &[],
            root_id,
            &entry_path,
            false,
            identity,
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("Folder structure changed during expansion"),
            "expected changed-ancestor rejection, got: {err}"
        );
    }
}
