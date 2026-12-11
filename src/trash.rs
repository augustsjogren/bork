//! Instant removal of big directory trees (a worktree's `node_modules`).
//!
//! Deleting hundreds of thousands of files in one burst makes macOS's file
//! event and indexing services spike for minutes. A rename on the same volume
//! is a single event, so the tree is moved aside at once and then deleted at
//! background priority.

use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Rename `path` into `$TMPDIR/bork-trash/`. Fails, leaving `path` in place,
/// when the temp dir is on another volume.
pub fn move_aside(path: &Path) -> io::Result<PathBuf> {
    let trash = std::env::temp_dir().join("bork-trash");
    fs::create_dir_all(&trash)?;
    let name = path
        .file_name()
        .map_or_else(|| "dir".into(), |name| name.to_string_lossy());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let target = trash.join(format!("{name}-{}-{nanos}", std::process::id()));
    fs::rename(path, &target)?;
    Ok(target)
}

/// Delete `path` in a detached `rm -rf` at background priority. It runs in
/// its own process group so it outlives bork and the terminal. A delete that
/// is interrupted leaves the tree in the temp dir for macOS to clear.
pub fn delete_in_background(path: &Path) {
    let spawn = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
    };
    // `taskpolicy -b` is macOS's background QoS: throttled CPU and disk.
    let child = spawn("taskpolicy", &["-b", "rm", "-rf"])
        .or_else(|_| spawn("nice", &["-n", "19", "rm", "-rf"]));
    if let Ok(mut child) = child {
        // Reap it, so a long-running TUI collects no zombies.
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_aside_takes_the_tree_out_of_its_folder() {
        let dir = std::env::temp_dir().join(format!("bork-trash-test-{}", std::process::id()));
        fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        fs::write(dir.join("node_modules/pkg/index.js"), "x").unwrap();

        let moved = move_aside(&dir).unwrap();

        assert!(!dir.exists());
        assert!(moved.join("node_modules/pkg/index.js").exists());
        let _ = fs::remove_dir_all(&moved);
    }
}
