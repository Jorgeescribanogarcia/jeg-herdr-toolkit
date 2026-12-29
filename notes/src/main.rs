//! Per-workspace notes and todos.
//!
//!   herdr-notes         the panel (launched by herdr as a popup)
//!   herdr-notes open    the shortcut's action: opens the panel

mod model;
mod send;
mod storage;
mod ui;

use std::env;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use common::Settings;
use serde_json::Value;

type Error = Box<dyn std::error::Error>;

fn main() -> ExitCode {
    let result = match env::args().nth(1).as_deref() {
        Some("open") => open(),
        _ => panel(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("herdr-notes: {e}");
            ExitCode::FAILURE
        }
    }
}

fn plugin() -> Result<String, Error> {
    env::var("HERDR_PLUGIN_ID").map_err(|_| "HERDR_PLUGIN_ID is missing: herdr launches this".into())
}

fn herdr_bin() -> String {
    env::var("HERDR_BIN_PATH").unwrap_or_else(|_| "herdr".into())
}

fn open() -> Result<(), Error> {
    let herdr = herdr_bin();
    let pane_id = env::var("HERDR_PANE_ID").map_err(|_| "herdr did not pass the active pane (HERDR_PANE_ID)")?;
    let workspace_id = workspace_for_pane(&herdr, &pane_id)?;
    let output = Command::new(&herdr)
        .args(["plugin", "pane", "open", "--plugin", &plugin()?, "--entrypoint", "notes"])
        .args(["--placement", "popup", "--width", "70%", "--height", "70%", "--focus"])
        // The panel reads HERDR_WORKSPACE_ID to know whose notes to load; a popup pane does not
        // inherit it from the pane it was opened over, so it has to be passed explicitly, or the
        // panel exits immediately with that error (observed live: the popup flashes and closes).
        .args(["--env", &format!("HERDR_WORKSPACE_ID={workspace_id}")])
        .output()?;
    if !output.status.success() {
        return Err(format!("herdr did not open the panel: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(())
}

/// Runs `herdr pane get <pane_id>` and returns the workspace it belongs to.
fn workspace_for_pane(herdr: &str, pane_id: &str) -> Result<String, Error> {
    let output = Command::new(herdr).args(["pane", "get", pane_id]).output()?;
    if !output.status.success() {
        return Err(format!("herdr pane get {pane_id}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let v: Value = serde_json::from_slice(&output.stdout)?;
    workspace_from_pane_json(&v)
}

fn workspace_from_pane_json(v: &Value) -> Result<String, Error> {
    v["result"]["pane"]["workspace_id"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "herdr does not report the active pane's workspace".into())
}

fn panel() -> Result<(), Error> {
    let dir = env::var_os("HERDR_PLUGIN_CONFIG_DIR")
        .map(PathBuf::from)
        .ok_or("HERDR_PLUGIN_CONFIG_DIR is missing: herdr launches this")?;
    // Picks the workspace by id, not by its (renamable) label: storage keys its files by any string.
    let workspace_key =
        env::var("HERDR_WORKSPACE_ID").map_err(|_| "HERDR_WORKSPACE_ID is missing: herdr launches this")?;
    let (notes, warning) = storage::load(&dir, &workspace_key);
    if warning.is_some()
        && let Err(e) = storage::backup_before_overwrite(&dir, &workspace_key)
    {
        eprintln!("herdr-notes: could not back up the unreadable notes file: {e}");
    }
    let save = |notes: &model::WorkspaceNotes| storage::save(&dir, &workspace_key, notes).map_err(|e| e.to_string());
    let send = |todos: &[model::Todo]| {
        // Read on each send, so a header changed while the panel is open counts. A broken file would
        // silently drop the header, and a prompt cannot be taken back: better not to send.
        let (settings, warning) = Settings::load(&dir);
        if let Some(warning) = warning {
            return Err(warning);
        }
        send::send_to_workspace(&herdr_bin(), &workspace_key, &settings.notes.todo_header, todos)
    };
    ui::run(notes, warning, save, send)
}

#[cfg(test)]
mod tests {
    use super::workspace_from_pane_json;

    #[test]
    fn workspace_from_pane_json_test() {
        let with_workspace = serde_json::json!({ "result": { "pane": { "workspace_id": "w5" } } });
        assert_eq!(workspace_from_pane_json(&with_workspace).unwrap(), "w5");

        let without_workspace = serde_json::json!({ "result": { "pane": {} } });
        assert!(workspace_from_pane_json(&without_workspace).is_err());
    }
}
