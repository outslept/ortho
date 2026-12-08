use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Size at which the log is moved to `ortho.log.old` before the next line is written.
const MAX_LOG_BYTES: u64 = 512 * 1024;

/// Returns `%LOCALAPPDATA%\ortho\ortho.log`, or `None` if `LOCALAPPDATA` is not set.
fn log_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("ortho").join("ortho.log"))
}

/// Moves the log at `path` to `<path>.old` when it has reached `limit` bytes.
///
/// Best effort: if the rename fails, the log simply keeps growing.
fn rotate_if_full(path: &Path, limit: u64) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() >= limit {
        // On Windows `rename` replaces an existing destination.
        let _ = fs::rename(path, path.with_extension("log.old"));
    }
}

/// Appends `<secs> <msg>` to the log at `path`, creating its directory and rotating a log
/// that has reached `limit` bytes first.
fn append_line(path: &Path, limit: u64, secs: u64, msg: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    rotate_if_full(path, limit);
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{secs} {msg}")
}

/// Appends one timestamped line to `%LOCALAPPDATA%\ortho\ortho.log`.
/// Never panics and never blocks the hotkey thread. Does nothing if `LOCALAPPDATA` is unset.
pub fn line(msg: &str) {
    let Some(path) = log_path() else {
        return;
    };
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    // A failure to write the log has nowhere to be reported.
    let _ = append_line(&path, MAX_LOG_BYTES, secs, msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_log_is_moved_aside_before_the_next_line() {
        let dir = std::env::temp_dir().join(format!("ortho_test_log_{}", std::process::id()));
        let path = dir.join("ortho.log");
        let _ = fs::remove_dir_all(&dir);

        append_line(&path, 16, 1, "first line that is long enough").unwrap();
        append_line(&path, 16, 2, "second").unwrap();

        let old = fs::read_to_string(dir.join("ortho.log.old")).unwrap();
        let current = fs::read_to_string(&path).unwrap();
        assert_eq!(old, "1 first line that is long enough\n");
        assert_eq!(current, "2 second\n");

        let _ = fs::remove_dir_all(&dir);
    }
}
