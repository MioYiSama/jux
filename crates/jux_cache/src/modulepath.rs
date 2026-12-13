use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use jux_base::{Sha256Digest, Sha256Hasher};

/// Exposes a CAS archive under the filename JPMS uses to derive its automatic name.
///
/// # Errors
/// Rejects path-like filenames and returns I/O errors or an existing-entry mismatch.
pub fn materialize_modulepath_jar(
    cas_jar: &Path,
    staging_root: &Path,
    digest: Sha256Digest,
    logical_filename: &str,
) -> io::Result<PathBuf> {
    if Path::new(logical_filename)
        .extension()
        .is_none_or(|ext| ext != "jar")
        || logical_filename.contains("..")
        || logical_filename.contains(['/', '\\', ':', '\0'])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid logical JAR filename",
        ));
    }
    let hex = digest.to_hex();
    let parent = staging_root.join(&hex[..16]);
    fs::create_dir_all(&parent)?;
    let target = parent.join(logical_filename);
    match crate::materialize_executable_link(cas_jar, &target) {
        Ok(()) => Ok(target),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if same_file::is_same_file(cas_jar, &target)? || verify_copy(&target, digest)? {
                Ok(target)
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

fn verify_copy(path: &Path, digest: Sha256Digest) -> io::Result<bool> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    let mut buffer = [0; 16 * 1024];
    let mut hasher = Sha256Hasher::new();
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hasher.finalize() == digest);
        }
        hasher.update(&buffer[..count]);
    }
}
