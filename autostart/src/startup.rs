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

/// Removes the old `herdr.lnk` shortcut if it is still there, and writes a `.cmd` launcher that sets
/// `HERDR_PLUGIN_CONFIG_DIR` (so `herdr-autostart`, started by Windows before herdr itself is running,
/// still knows where `settings.toml` is — the same directory this process read it from, since this
/// function only ever runs from a process herdr already launched with that env var set) and then
/// quotes and runs `autostart_exe`.
pub fn enable(dir: &Path, autostart_exe: &Path, config_dir: &Path) -> io::Result<()> {
    remove_if_exists(&dir.join(OLD_SHORTCUT_NAME))?;
    let content = format!(
        // `chcp 65001` first: `cmd.exe` otherwise reads the file using the console's active code page
        // (often not UTF-8), which garbles a non-ASCII path (confirmed to fail under code page 850,
        // fixed by switching to 65001, for a path containing "José" — untested live against this exact
        // `.cmd`, same caveat as other steps here that need a real Windows login to exercise). The
        // quoted `set "VAR=value"` form, rather than bare `set VAR=value`, keeps a `&` or other batch
        // metacharacter in the path from being parsed as part of the command line.
        "@echo off\r\nchcp 65001 >nul\r\nset \"HERDR_PLUGIN_CONFIG_DIR={}\"\r\n\"{}\"\r\n",
        config_dir.display(),
        autostart_exe.display()
    );
    write_atomic(&dir.join(CMD_NAME), content.as_bytes())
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
        let config_dir = Path::new(r"C:\Users\jorge\AppData\Roaming\herdr\plugins\jeg-herdr-toolkit");

        enable(&dir, exe, config_dir).unwrap();

        assert!(!dir.join(OLD_SHORTCUT_NAME).exists());
        let content = fs::read_to_string(dir.join(CMD_NAME)).unwrap();
        assert!(content.contains(r#""C:\herdr\herdr-autostart.exe""#), "{content}");
        assert!(content.contains("chcp 65001 >nul"), "{content}");
        assert!(
            content.contains(
                r#"set "HERDR_PLUGIN_CONFIG_DIR=C:\Users\jorge\AppData\Roaming\herdr\plugins\jeg-herdr-toolkit""#
            ),
            "{content}"
        );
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
