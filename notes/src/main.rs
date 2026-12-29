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
    let output = Command::new(herdr_bin())
        .args(["plugin", "pane", "open", "--plugin", &plugin()?, "--entrypoint", "notes"])
        .args(["--placement", "popup", "--width", "70%", "--height", "70%"])
        .output()?;
    if !output.status.success() {
        return Err(format!("herdr did not open the panel: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(())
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
