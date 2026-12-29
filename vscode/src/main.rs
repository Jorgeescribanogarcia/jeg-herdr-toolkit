//! Opens VS Code on the active pane's folder.

mod folder;

use std::env;
use std::process::{Command, ExitCode, Stdio};

type AppResult<T> = Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vscode: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> AppResult<()> {
    let herdr = env::var("HERDR_BIN_PATH").unwrap_or_else(|_| "herdr".into());
    let pane_id = env::var("HERDR_PANE_ID").map_err(|_| "herdr did not pass the active pane (HERDR_PANE_ID)")?;
    let folder = folder::folder_for_pane(&herdr, &pane_id)?;
    // `code.cmd`, not `code`: Rust's Command does not resolve PATHEXT for a bare name the way a
    // real shell does, so the bare `code` on the PATH is not found.
    //
    // No `.output()`: it pipes stdout/stderr, and those pipe handles get inherited all the way
    // down to the VS Code window it launches. Since VS Code keeps running, the pipe's write end
    // never closes, so `.output()` (which waits for EOF) never returns — herdr saw this action as
    // stuck "running" forever even after code.cmd itself had long since exited.
    let status = Command::new("code.cmd")
        .arg(&folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!("code.cmd exited with {status} opening {}", folder.display()).into());
    }
    Ok(())
}
