//! One TOML file per workspace, at `<dir>/notes/<workspace_key>.toml`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::WorkspaceNotes;

/// The file for a workspace. The key becomes a file name, so a key that would leave `notes/`
/// (separators, `..`, a drive colon) is refused instead of written somewhere else.
fn file_for(dir: &Path, workspace_key: &str) -> io::Result<PathBuf> {
    let unsafe_key = workspace_key.is_empty()
        || workspace_key == "."
        || workspace_key == ".."
        || workspace_key.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c));
    if unsafe_key {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("unusable workspace key {workspace_key:?}")));
    }
    Ok(dir.join("notes").join(format!("{workspace_key}.toml")))
}

/// If the file does not exist: empty notes, no warning. If it cannot be read or parsed, or the key is
/// unusable: empty notes plus a warning, so the workspace still opens and says what went wrong.
pub fn load(dir: &Path, workspace_key: &str) -> (WorkspaceNotes, Option<String>) {
    let path = match file_for(dir, workspace_key) {
        Ok(path) => path,
        Err(e) => return (WorkspaceNotes::default(), Some(e.to_string())),
    };
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (WorkspaceNotes::default(), None),
        Err(e) => return (WorkspaceNotes::default(), Some(format!("could not read {}: {e}", path.display()))),
    };
    match toml::from_str::<WorkspaceNotes>(&text) {
        Ok(notes) => (notes, None),
        Err(e) => (WorkspaceNotes::default(), Some(format!("{} is malformed: {e}", path.display()))),
    }
}

pub fn save(dir: &Path, workspace_key: &str, notes: &WorkspaceNotes) -> io::Result<()> {
    let path = file_for(dir, workspace_key)?;
    fs::create_dir_all(dir.join("notes"))?;
    let text = toml::to_string_pretty(notes).map_err(io::Error::other)?;
    common::fs_util::write_atomic(&path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Note, Todo};
    use std::fs;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("herdr-toolkit-tests-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_save_then_load_round_trips_notes_and_todos() {
        let dir = folder("notes-round-trip");
        let notes = WorkspaceNotes {
            notes: vec![Note { id: 1, text: "remember the migration".into() }],
            todos: vec![Todo { id: 2, text: "write the test".into() }],
        };
        save(&dir, "workspace-a", &notes).unwrap();
        assert_eq!(load(&dir, "workspace-a"), (notes, None));
    }

    #[test]
    fn test_load_missing_file_returns_empty() {
        let dir = folder("notes-missing");
        assert_eq!(load(&dir, "workspace-a"), (WorkspaceNotes::default(), None));
    }

    #[test]
    fn test_load_corrupt_file_returns_empty_with_warning() {
        let dir = folder("notes-corrupt");
        fs::create_dir_all(dir.join("notes")).unwrap();
        fs::write(dir.join("notes").join("workspace-a.toml"), [0xff, 0x00, 0x13, 0x37, b'=', b'[']).unwrap();
        let (notes, warning) = load(&dir, "workspace-a");
        assert_eq!(notes, WorkspaceNotes::default());
        assert!(warning.is_some());
    }

    #[test]
    fn test_load_malformed_toml_returns_empty_with_warning() {
        let dir = folder("notes-malformed-toml");
        fs::create_dir_all(dir.join("notes")).unwrap();
        // Valid UTF-8, cut off mid-array: exercises the TOML parse-error branch, not the read-error one.
        fs::write(dir.join("notes").join("workspace-a.toml"), b"notes = [{id = 1").unwrap();
        let (notes, warning) = load(&dir, "workspace-a");
        assert_eq!(notes, WorkspaceNotes::default());
        let warning = warning.expect("a malformed file must warn");
        assert!(warning.contains("malformed"), "wrong branch: {warning}");
    }

    #[test]
    fn test_unsafe_workspace_key_is_refused() {
        let dir = folder("notes-unsafe-key");
        let notes = WorkspaceNotes { notes: vec![Note { id: 1, text: "x".into() }], todos: vec![] };
        for key in ["", ".", "..", "a/b", "..\\escape", "C:evil", "tab\there"] {
            assert!(save(&dir, key, &notes).is_err(), "{key:?} should be refused");
            let (loaded, warning) = load(&dir, key);
            assert_eq!(loaded, WorkspaceNotes::default(), "{key:?}");
            assert!(warning.is_some(), "{key:?}");
        }
        assert!(!dir.join("notes").exists());
    }
}
