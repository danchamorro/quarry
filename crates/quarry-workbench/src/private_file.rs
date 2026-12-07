use std::io;
use std::path::Path;

pub(crate) fn write_private_preferences(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| io::Error::other("Invalid preference location"))?;
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(io::Error::other("Invalid preference file name"));
    };
    let dir = quarry_core::ContainedDir::ensure_directory(parent)?;
    dir.replace_regular_file_atomically(file_name, bytes)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn preference_writes_go_through_contained_replace() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        collect_offenders(&root, &mut offenders);
        assert!(
            offenders.is_empty(),
            "write preference bytes with private_file::write_private_preferences (ContainedDir::replace_regular_file_atomically). Hand-rolled NamedTempFile or .tmp publishers: {offenders:?}"
        );
    }

    fn collect_offenders(dir: &Path, offenders: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_offenders(&path, offenders);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            if path.file_name().and_then(|name| name.to_str()) == Some("private_file.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (line_no, line) in text.lines().enumerate() {
                if line.contains("NamedTempFile") || line.contains(".{file_name}.") {
                    offenders.push(format!(
                        "{}:{}",
                        path.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")))
                            .unwrap_or(&path)
                            .display(),
                        line_no + 1
                    ));
                }
            }
        }
    }
}
