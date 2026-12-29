//! Looks up the folder VS Code should open: the active pane's actual working directory, no
//! git-root resolution (unlike `viewer/src/open.rs`, VS Code should open exactly where the pane is).

use std::process::Command;

use serde_json::Value;

/// Runs `herdr pane get <pane_id>` and returns the folder it should open VS Code on.
pub fn folder_for_pane(herdr: &str, pane_id: &str) -> Result<std::path::PathBuf, String> {
    let output = Command::new(herdr)
        .args(["pane", "get", pane_id])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("herdr pane get {pane_id}: {}", String::from_utf8_lossy(&output.stderr)));
    }
    let v: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    folder_from_pane_json(&v)
}

/// `foreground_cwd` follows the `cd` of the foreground program; `cwd` is the one the pane started
/// with. Same fallback as `viewer/src/open.rs`.
fn folder_from_pane_json(v: &Value) -> Result<std::path::PathBuf, String> {
    let pane = &v["result"]["pane"];
    pane["foreground_cwd"]
        .as_str()
        .or(pane["cwd"].as_str())
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "herdr does not report the active pane's folder".into())
}

#[cfg(test)]
mod tests {
    use super::folder_from_pane_json;

    #[test]
    fn folder_from_pane_json_test() {
        let with_foreground = serde_json::json!({
            "result": { "pane": { "cwd": "C:\\repo", "foreground_cwd": "C:\\repo\\sub" } }
        });
        assert_eq!(folder_from_pane_json(&with_foreground).unwrap(), std::path::PathBuf::from("C:\\repo\\sub"));

        let without_foreground = serde_json::json!({
            "result": { "pane": { "cwd": "C:\\repo", "foreground_cwd": null } }
        });
        assert_eq!(folder_from_pane_json(&without_foreground).unwrap(), std::path::PathBuf::from("C:\\repo"));
    }
}
