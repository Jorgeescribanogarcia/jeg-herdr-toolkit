//! Opening the configured profiles: one workspace (found or created) per profile, with its agent
//! started inside it. `herdr`'s own replies are JSON; shapes confirmed against a live `herdr`
//! (`workspace list`/`pane list`/`agent start`, and its `{"error":{"code","message"}}` failure shape,
//! the same one `market/src/herdr.rs::classify` already assumes).

use std::process::Command;

use common::autostart::{Agent, Mode, Profile};
use serde_json::Value;

/// How one profile's launch went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileResult {
    Started { workspace: String },
    Failed { workspace: String, error: String },
}

/// The trailing `AGENT_ARG`s passed to `herdr agent start <name> --kind <kind> --pane <id> -- <these>`,
/// per the plan's Agent/Mode table. Agy only has `new` for now: any other mode is treated the same as
/// `new` (its resume/picker flags are unconfirmed), rather than erroring.
pub fn agent_start_args(profile: &Profile) -> Vec<String> {
    let mut args: Vec<String> = match (profile.agent, profile.mode) {
        (Agent::Claude, Mode::New) => vec![],
        (Agent::Claude, Mode::ResumeLast) => vec!["-c".into()],
        (Agent::Claude, Mode::OpenPicker) => vec!["-r".into()],
        (Agent::Codex, Mode::New) => vec![],
        (Agent::Codex, Mode::ResumeLast) => vec!["resume".into(), "--last".into()],
        (Agent::Codex, Mode::OpenPicker) => vec!["resume".into()],
        (Agent::Agy, _) => vec![],
    };
    if profile.agent == Agent::Claude && profile.skip_permissions {
        args.push("--dangerously-skip-permissions".into());
    }
    if profile.agent == Agent::Claude && profile.remote_control {
        // Confirmed against `claude --help`: `--remote-control [name]`, bare (no name needed here).
        args.push("--remote-control".into());
    }
    args
}

fn kind(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "claude",
        Agent::Codex => "codex",
        Agent::Agy => "agy",
    }
}

/// Opens every profile's workspace and agent, each independently: one profile failing does not stop
/// the rest.
pub fn run(herdr: &str, profiles: &[Profile]) -> Vec<ProfileResult> {
    let herdr = herdr.to_string();
    let call = move |args: &[&str]| call_herdr(&herdr, args);
    run_with(&call, profiles)
}

fn run_with(call: &dyn Fn(&[&str]) -> Result<Value, String>, profiles: &[Profile]) -> Vec<ProfileResult> {
    profiles
        .iter()
        .map(|profile| match launch_profile(call, profile) {
            Ok(()) => ProfileResult::Started { workspace: profile.workspace.clone() },
            Err(error) => ProfileResult::Failed { workspace: profile.workspace.clone(), error },
        })
        .collect()
}

fn launch_profile(call: &dyn Fn(&[&str]) -> Result<Value, String>, profile: &Profile) -> Result<(), String> {
    let workspace_id = find_or_create_workspace(call, profile)?;
    let pane_id = root_pane(call, &workspace_id)?;
    let agent_name = format!("{}-agent", profile.workspace);
    let kind = kind(profile.agent);
    let extra = agent_start_args(profile);

    let mut args: Vec<&str> = vec![
        "agent",
        "start",
        &agent_name,
        "--kind",
        kind,
        "--pane",
        &pane_id,
        // `agent start` waits on its own for the pane to reach its interactive shell prompt; no
        // separate `pane get`/`pane read` readiness poll is needed before calling it.
        "--timeout",
        "30000",
        "--",
    ];
    args.extend(extra.iter().map(String::as_str));
    call(&args)?;
    Ok(())
}

/// `herdr workspace list`'s `workspace` objects carry no pane id, so a matching label only gives the
/// workspace id; a fresh one is created with `workspace create` when no profile's label is found.
fn find_or_create_workspace(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    profile: &Profile,
) -> Result<String, String> {
    let list = call(&["workspace", "list"])?;
    let workspaces = list["result"]["workspaces"].as_array().ok_or("unreadable herdr reply: no workspace list")?;
    if let Some(id) = workspaces
        .iter()
        .find(|w| w["label"].as_str() == Some(profile.workspace.as_str()))
        .and_then(|w| w["workspace_id"].as_str())
    {
        return Ok(id.to_string());
    }
    let created = call(&["workspace", "create", "--cwd", &profile.folder, "--label", &profile.workspace])?;
    created["result"]["workspace"]["workspace_id"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "unreadable herdr reply: workspace create gave no workspace_id".to_string())
}

/// A workspace's panes come only from `herdr pane list --workspace <id>` (never from `workspace list`
/// or `workspace create`'s own output); the first pane is the root pane `agent start` runs in.
fn root_pane(call: &dyn Fn(&[&str]) -> Result<Value, String>, workspace_id: &str) -> Result<String, String> {
    let list = call(&["pane", "list", "--workspace", workspace_id])?;
    let panes = list["result"]["panes"].as_array().ok_or("unreadable herdr reply: no pane list")?;
    panes
        .first()
        .and_then(|p| p["pane_id"].as_str())
        .map(String::from)
        .ok_or_else(|| format!("workspace {workspace_id} has no pane"))
}

/// herdr's reply, parsed as JSON; a non-zero exit reports `error.message` from whichever of
/// stdout/stderr carries the `{"error":{"code","message"}}` shape (confirmed live: `pane get` on a
/// missing pane prints it on stdout with exit 1), falling back to the raw text if neither parses.
fn call_herdr(herdr: &str, args: &[&str]) -> Result<Value, String> {
    let output = Command::new(herdr).args(args).output().map_err(|e| format!("could not run herdr: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(error_message(&stdout, &stderr));
    }
    serde_json::from_str(&stdout).map_err(|e| format!("unreadable herdr reply: {e}"))
}

fn error_message(stdout: &str, stderr: &str) -> String {
    [stdout, stderr]
        .iter()
        .filter_map(|s| serde_json::from_str::<Value>(s.trim()).ok())
        .find_map(|v| v["error"]["message"].as_str().map(String::from))
        .unwrap_or_else(
            || if !stderr.trim().is_empty() { stderr.trim().to_string() } else { stdout.trim().to_string() },
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(agent: Agent, mode: Mode) -> Profile {
        Profile {
            workspace: "dev".into(),
            folder: "C:/work".into(),
            agent,
            mode,
            remote_control: false,
            skip_permissions: false,
        }
    }

    #[test]
    fn test_agent_start_args_claude() {
        assert_eq!(agent_start_args(&profile(Agent::Claude, Mode::New)), Vec::<String>::new());
        assert_eq!(agent_start_args(&profile(Agent::Claude, Mode::ResumeLast)), vec!["-c"]);
        assert_eq!(agent_start_args(&profile(Agent::Claude, Mode::OpenPicker)), vec!["-r"]);
    }

    #[test]
    fn test_agent_start_args_codex() {
        assert_eq!(agent_start_args(&profile(Agent::Codex, Mode::New)), Vec::<String>::new());
        assert_eq!(agent_start_args(&profile(Agent::Codex, Mode::ResumeLast)), vec!["resume", "--last"]);
        assert_eq!(agent_start_args(&profile(Agent::Codex, Mode::OpenPicker)), vec!["resume"]);
    }

    #[test]
    fn test_agent_start_args_agy_is_always_new() {
        assert_eq!(agent_start_args(&profile(Agent::Agy, Mode::New)), Vec::<String>::new());
        // Resume/picker flags for agy are unconfirmed: treated the same as `new`, not an error.
        assert_eq!(agent_start_args(&profile(Agent::Agy, Mode::ResumeLast)), Vec::<String>::new());
        assert_eq!(agent_start_args(&profile(Agent::Agy, Mode::OpenPicker)), Vec::<String>::new());
    }

    #[test]
    fn test_agent_start_args_skip_permissions_appends_to_any_mode() {
        let mut p = profile(Agent::Claude, Mode::OpenPicker);
        p.skip_permissions = true;
        assert_eq!(agent_start_args(&p), vec!["-r", "--dangerously-skip-permissions"]);
    }

    #[test]
    fn test_agent_start_args_remote_control_appends_after_skip_permissions() {
        let mut p = profile(Agent::Claude, Mode::New);
        p.remote_control = true;
        assert_eq!(agent_start_args(&p), vec!["--remote-control"]);

        p.skip_permissions = true;
        assert_eq!(agent_start_args(&p), vec!["--dangerously-skip-permissions", "--remote-control"]);
    }

    #[test]
    fn test_agent_start_args_remote_control_and_skip_permissions_only_apply_to_claude() {
        let mut codex = profile(Agent::Codex, Mode::New);
        codex.skip_permissions = true;
        codex.remote_control = true;
        assert_eq!(agent_start_args(&codex), Vec::<String>::new());
    }

    const WORKSPACE_LIST_WITH_DEV: &str = r#"{"id":"cli:workspace:list","result":{"type":"workspace_list","workspaces":[
        {"workspace_id":"w5","label":"dev","pane_count":1,"tab_count":1,"agent_status":"working","focused":false}
    ]}}"#;
    const WORKSPACE_LIST_EMPTY: &str =
        r#"{"id":"cli:workspace:list","result":{"type":"workspace_list","workspaces":[]}}"#;
    const WORKSPACE_CREATED: &str = r#"{"id":"cli:workspace:create","result":{"type":"workspace_info","workspace":
        {"workspace_id":"w9","label":"dev"}
    }}"#;
    const PANE_LIST: &str = r#"{"id":"cli:pane:list","result":{"type":"pane_list","panes":[
        {"pane_id":"w5:p2","workspace_id":"w5","tab_id":"w5:t2","agent":null,"agent_status":"idle","focused":false}
    ]}}"#;
    const AGENT_START_OK: &str = r#"{"id":"cli:agent:start","result":{"type":"ok"}}"#;
    const PANE_NOT_FOUND: &str =
        r#"{"error":{"code":"pane_not_found","message":"pane w9:p1 not found"},"id":"cli:pane:get"}"#;

    fn ok(json: &str) -> Result<Value, String> {
        serde_json::from_str(json).map_err(|e| e.to_string())
    }

    #[test]
    fn test_run_reports_started_for_an_existing_workspace() {
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => ok(PANE_LIST),
                ["agent", "start", ..] => ok(AGENT_START_OK),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };

        let results = run_with(&call, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(results, vec![ProfileResult::Started { workspace: "dev".into() }]);
    }

    #[test]
    fn test_run_creates_the_workspace_when_no_label_matches() {
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_EMPTY),
                ["workspace", "create", "--cwd", "C:/work", "--label", "dev"] => ok(WORKSPACE_CREATED),
                ["pane", "list", "--workspace", "w9"] => ok(PANE_LIST),
                ["agent", "start", ..] => ok(AGENT_START_OK),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };

        let results = run_with(&call, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(results, vec![ProfileResult::Started { workspace: "dev".into() }]);
    }

    #[test]
    fn test_run_reports_failed_with_the_stub_error_message() {
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => Err("pane w9:p1 not found".to_string()),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };

        let results = run_with(&call, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(
            results,
            vec![ProfileResult::Failed { workspace: "dev".into(), error: "pane w9:p1 not found".into() }]
        );
    }

    #[test]
    fn test_error_message_prefers_the_json_error_message() {
        assert_eq!(error_message(PANE_NOT_FOUND, ""), "pane w9:p1 not found");
        assert_eq!(error_message("", PANE_NOT_FOUND), "pane w9:p1 not found");
        assert_eq!(error_message("", "plain failure"), "plain failure");
        assert_eq!(error_message("plain stdout failure", ""), "plain stdout failure");
    }

    #[test]
    fn test_one_profile_failing_does_not_stop_the_others() {
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] if true => {
                    // The second profile ("web") is not in the stub's workspace list, so it is
                    // created, while the first ("dev") already exists and fails at the pane step.
                    Err("pane not found".to_string())
                }
                ["workspace", "create", "--cwd", "C:/web", "--label", "web"] => ok(WORKSPACE_CREATED),
                ["pane", "list", "--workspace", "w9"] => ok(PANE_LIST),
                ["agent", "start", ..] => ok(AGENT_START_OK),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };
        let mut web = profile(Agent::Codex, Mode::New);
        web.workspace = "web".into();
        web.folder = "C:/web".into();

        let results = run_with(&call, &[profile(Agent::Claude, Mode::New), web]);

        assert_eq!(
            results,
            vec![
                ProfileResult::Failed { workspace: "dev".into(), error: "pane not found".into() },
                ProfileResult::Started { workspace: "web".into() },
            ]
        );
    }
}
