//! File-system safety: names taken from window titles or pages are untrusted, and AIShot's own
//! data stays readable only by the current user.

use std::path::{Path, PathBuf};

/// Accept `name` only if it is a plain file name: no separators, no drive or stream colon, no
/// parent or current-dir components, no control characters.
pub fn plain_file_name(name: &str) -> Option<&str> {
    let n = name.trim();
    let bad = n.is_empty()
        || n.len() > 255
        || n == "."
        || n == ".."
        || n.contains(['/', '\\', ':', '\0'])
        || n.chars().any(char::is_control);
    (!bad).then_some(n)
}

/// Join an untrusted `name` onto `base` and return the path only if it is a plain file name and
/// the resolved file stays inside `base` (following symlinks).
pub fn join_inside(base: &Path, name: &str) -> Option<PathBuf> {
    let name = plain_file_name(name)?;
    let candidate = base.join(name);
    let real_base = std::fs::canonicalize(base).ok()?;
    let real = std::fs::canonicalize(&candidate).ok()?;
    real.starts_with(&real_base).then_some(real)
}

/// Create `dir` (and parents) readable only by the current user where the OS supports it.
/// On Windows, folders under `%APPDATA%` already inherit per-user ACLs.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_and_traversal() {
        for bad in [
            "",
            ".",
            "..",
            "../secret.txt",
            "..\\secret.txt",
            "C:\\Users\\me\\secret.txt",
            "/etc/passwd",
            "notes.txt:hidden",
            "a\0b.txt",
            "a\nb.txt",
        ] {
            assert!(plain_file_name(bad).is_none(), "{bad:?}");
        }
        assert_eq!(plain_file_name(" report.pdf "), Some("report.pdf"));
    }

    #[test]
    fn join_inside_stays_in_base() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("ok.txt"), "x").unwrap();
        assert!(join_inside(d.path(), "ok.txt").is_some());
        assert!(join_inside(d.path(), "missing.txt").is_none());
        assert!(join_inside(d.path(), "../ok.txt").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_rejected() {
        let outside = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "x").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            base.path().join("link.txt"),
        )
        .unwrap();
        assert!(join_inside(base.path(), "link.txt").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_is_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("data");
        create_private_dir(&p).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}
