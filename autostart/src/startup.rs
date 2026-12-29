//! The Windows Startup entry: a `.cmd` file that runs the autostart launcher on login, replacing the
//! `herdr.lnk` shortcut an older version may have left behind.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use common::fs_util::write_atomic;

const CMD_NAME: &str = "herdr-autostart.cmd";
const OLD_SHORTCUT_NAME: &str = "herdr.lnk";

/// The real Windows Startup folder (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup`), or
/// `HERDR_AUTOSTART_STARTUP_DIR` if set, so tests never touch the real folder.
pub fn startup_dir() -> PathBuf {
    if let Some(dir) = env::var_os("HERDR_AUTOSTART_STARTUP_DIR") {
        return PathBuf::from(dir);
    }
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Startup")
}

/// Removes the old `herdr.lnk` shortcut if it is still there, and writes a `.cmd` launcher that quotes
/// and runs `autostart_exe`.
pub fn enable(dir: &Path, autostart_exe: &Path) -> io::Result<()> {
    remove_if_exists(&dir.join(OLD_SHORTCUT_NAME))?;
    let line = format!("\"{}\"\r\n", autostart_exe.display());
    write_atomic(&dir.join(CMD_NAME), line.as_bytes())
}

/// Removes the `.cmd` launcher if present.
pub fn disable(dir: &Path) -> io::Result<()> {
    remove_if_exists(&dir.join(CMD_NAME))
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    fs::remove_file(path).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("herdr-toolkit-tests-autostart-startup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_enable_writes_cmd_and_removes_old_lnk() {
        let dir = temp_dir("enable");
        fs::write(dir.join(OLD_SHORTCUT_NAME), b"old shortcut").unwrap();
        let exe = Path::new(r"C:\herdr\herdr-autostart.exe");

        enable(&dir, exe).unwrap();

        assert!(!dir.join(OLD_SHORTCUT_NAME).exists());
        let content = fs::read_to_string(dir.join(CMD_NAME)).unwrap();
        assert!(content.contains(r#""C:\herdr\herdr-autostart.exe""#), "{content}");
    }

    #[test]
    fn test_disable_removes_cmd() {
        let dir = temp_dir("disable");
        fs::write(dir.join(CMD_NAME), b"\"x\"\r\n").unwrap();

        disable(&dir).unwrap();

        assert!(!dir.join(CMD_NAME).exists());
        // Calling it again with nothing there is not an error.
        disable(&dir).unwrap();
    }
}
