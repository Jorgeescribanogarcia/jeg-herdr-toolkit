//! Opening the configured profiles: one workspace (found or created) per profile, with its agent
//! started inside it. `herdr`'s own replies are JSON; shapes confirmed against a live `herdr`
//! (`workspace list`/`pane list`/`agent start`, and its `{"error":{"code","message"}}` failure shape,
//! the same one `market/src/herdr.rs::classify` already assumes).

use std::path::PathBuf;
use std::process::Command;

use common::autostart::{Agent, Mode, Profile};
use serde_json::Value;

use crate::failure::looks_failed;

/// How one profile's launch went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileResult {
    Started { workspace: String },
    Failed { workspace: String, error: String },
}

/// The trailing `AGENT_ARG`s passed to `herdr agent start <name> --kind <kind> --pane <id> -- <these>`,
/// one set per agent/mode combination. Agy only has `new` for now: any other mode is treated the same as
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
    let canonicalize = |p: &str| std::fs::canonicalize(p).ok();
    run_with(&call, &canonicalize, profiles)
}

fn run_with(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    canonicalize: &dyn Fn(&str) -> Option<PathBuf>,
    profiles: &[Profile],
) -> Vec<ProfileResult> {
    profiles
        .iter()
        .map(|profile| match launch_profile(call, canonicalize, profile) {
            Ok(_pane_id) => ProfileResult::Started { workspace: profile.workspace.clone() },
            Err(error) => ProfileResult::Failed { workspace: profile.workspace.clone(), error },
        })
        .collect()
}

/// Opens every profile like `run`, but after a `Started` result reads the pane's own output and, if it
/// looks like the agent failed, retries once with the picker in the same pane; if that also looks
/// failed, sends a desktop notification and reports the profile as failed (no further retries).
pub fn run_with_fallback(herdr: &str, profiles: &[Profile]) -> Vec<ProfileResult> {
    let herdr_for_call = herdr.to_string();
    let call = move |args: &[&str]| call_herdr(&herdr_for_call, args);
    let herdr_for_read = herdr.to_string();
    let read_pane = move |pane_id: &str| read_pane_text(&herdr_for_read, pane_id);
    let canonicalize = |p: &str| std::fs::canonicalize(p).ok();
    run_with_fallback_with(&call, &canonicalize, &read_pane, profiles)
}

fn run_with_fallback_with(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    canonicalize: &dyn Fn(&str) -> Option<PathBuf>,
    read_pane: &dyn Fn(&str) -> Result<String, String>,
    profiles: &[Profile],
) -> Vec<ProfileResult> {
    profiles.iter().map(|profile| launch_with_fallback(call, canonicalize, read_pane, profile)).collect()
}

fn launch_with_fallback(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    canonicalize: &dyn Fn(&str) -> Option<PathBuf>,
    read_pane: &dyn Fn(&str) -> Result<String, String>,
    profile: &Profile,
) -> ProfileResult {
    let pane_id = match prepare_pane(call, canonicalize, profile) {
        Ok(pane_id) => pane_id,
        Err(error) => return ProfileResult::Failed { workspace: profile.workspace.clone(), error },
    };
    match start_with_recovery(call, read_pane, profile, &pane_id) {
        Ok(()) => ProfileResult::Started { workspace: profile.workspace.clone() },
        Err(error) => ProfileResult::Failed { workspace: profile.workspace.clone(), error },
    }
}

/// Starts the agent and, if that call itself errors (e.g. a real timeout with nothing to resume) or it
/// succeeds but the pane's own text looks like the agent crashed, retries once with the picker before
/// giving up. A failed `agent start` call is itself a trigger for the retry: the call succeeding and
/// then the pane looking crashed is not the only way this shows up in practice.
///
/// herdr can also return a distinct `agent_not_ready`-style error for an agent that is only waiting on
/// a folder-trust dialog, not actually crashed — telling that apart from a genuine failure reliably
/// from the CLI's error text alone isn't straightforward here, so both are treated the same for now.
fn start_with_recovery(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    read_pane: &dyn Fn(&str) -> Result<String, String>,
    profile: &Profile,
    pane_id: &str,
) -> Result<(), String> {
    if !needs_retry(call, read_pane, profile, pane_id, agent_start_args(profile))? {
        return Ok(());
    }

    let mut picker_profile = profile.clone();
    picker_profile.mode = Mode::OpenPicker;
    if needs_retry(call, read_pane, profile, pane_id, agent_start_args(&picker_profile))? {
        let title = format!("herdr-autostart: “{}” failed to start", profile.workspace);
        call(&["notification", "show", &title])?;
        return Err(format!("“{}”'s agent still looked failed after retrying once with the picker", profile.workspace));
    }
    Ok(())
}

/// Runs `agent start` with `args` in `pane_id`; whether a retry is warranted: the call itself failing
/// counts just as much as it succeeding but the pane's text then looking like the agent crashed. The
/// pane is only read when the start call itself succeeded — nothing to read if it never got that far.
fn needs_retry(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    read_pane: &dyn Fn(&str) -> Result<String, String>,
    profile: &Profile,
    pane_id: &str,
    args: Vec<String>,
) -> Result<bool, String> {
    if start_agent(call, profile, pane_id, args).is_err() {
        return Ok(true);
    }
    let text = read_pane(pane_id)?;
    Ok(looks_failed(profile.agent, &text))
}

/// `herdr pane read`'s own output is plain terminal text, not JSON like every other `herdr` subcommand
/// this module calls — confirmed live (no `--json` option on `pane read --help`), so it needs its own
/// non-JSON call path instead of going through `call_herdr`.
fn read_pane_text(herdr: &str, pane_id: &str) -> Result<String, String> {
    let output = Command::new(herdr)
        .args(["pane", "read", pane_id, "--source", "recent-unwrapped"])
        .output()
        .map_err(|e| format!("could not run herdr: {e}"))?;
    if !output.status.success() {
        return Err(error_message(&String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Opens the profile's agent and returns the pane it was started in, for a caller that needs to check
/// on it afterwards (`run_with_fallback`); `run` itself only needs whether this succeeded.
fn launch_profile(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    canonicalize: &dyn Fn(&str) -> Option<PathBuf>,
    profile: &Profile,
) -> Result<String, String> {
    let pane_id = prepare_pane(call, canonicalize, profile)?;
    start_agent(call, profile, &pane_id, agent_start_args(profile))?;
    Ok(pane_id)
}

/// Finds or creates the profile's workspace and returns the pane id of its root pane, without
/// starting an agent in it yet — shared by `launch_profile` and the picker-fallback flow, which need
/// to start the agent differently (the latter retries the `agent start` call itself).
fn prepare_pane(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    canonicalize: &dyn Fn(&str) -> Option<PathBuf>,
    profile: &Profile,
) -> Result<String, String> {
    let (workspace_id, existed) = find_or_create_workspace(call, profile)?;
    let pane = root_pane(call, &workspace_id)?;
    if existed {
        // A relabelled or reused workspace must not silently run the agent in the wrong folder,
        // especially with `skip_permissions`/`remote_control` granting it more trust than usual: a
        // mismatch (or a folder that cannot even be resolved) fails the profile instead of guessing.
        verify_folder_matches(pane.cwd.as_deref(), &profile.folder, canonicalize)?;
    }
    Ok(pane.pane_id)
}

/// Maps a workspace label onto a name herdr's `agent start` will accept: it requires a name that
/// starts with a lowercase letter, then has only lowercase letters, digits, `-` or `_`, up to 32
/// characters total. Real labels (capitals, spaces, accents) are rejected as `invalid_agent_name`
/// otherwise. Two profiles whose labels sanitize to the same name would collide; with Autostart
/// limited to a handful of hand-edited profiles this is left unhandled for now.
fn sanitize_agent_name(workspace: &str) -> String {
    const SUFFIX: &str = "-agent";
    const MAX_LEN: usize = 32;
    let mut sanitized: String = workspace
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    if !sanitized.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        sanitized.insert(0, 'a');
    }
    let max_base_len = MAX_LEN - SUFFIX.len();
    let truncated: String = sanitized.chars().take(max_base_len).collect();
    format!("{truncated}{SUFFIX}")
}

fn start_agent(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    profile: &Profile,
    pane_id: &str,
    extra: Vec<String>,
) -> Result<(), String> {
    let agent_name = sanitize_agent_name(&profile.workspace);
    let kind = kind(profile.agent);

    let mut args: Vec<&str> = vec![
        "agent",
        "start",
        &agent_name,
        "--kind",
        kind,
        "--pane",
        pane_id,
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
/// Returns whether the workspace already existed (reused) or was just created.
fn find_or_create_workspace(
    call: &dyn Fn(&[&str]) -> Result<Value, String>,
    profile: &Profile,
) -> Result<(String, bool), String> {
    let list = call(&["workspace", "list"])?;
    let workspaces = list["result"]["workspaces"].as_array().ok_or("unreadable herdr reply: no workspace list")?;
    if let Some(id) = workspaces
        .iter()
        .find(|w| w["label"].as_str() == Some(profile.workspace.as_str()))
        .and_then(|w| w["workspace_id"].as_str())
    {
        return Ok((id.to_string(), true));
    }
    let created = call(&["workspace", "create", "--cwd", &profile.folder, "--label", &profile.workspace])?;
    let id = created["result"]["workspace"]["workspace_id"]
        .as_str()
        .ok_or("unreadable herdr reply: workspace create gave no workspace_id")?;
    Ok((id.to_string(), false))
}

/// A workspace's root pane, from `herdr pane list --workspace <id>` (never from `workspace list` or
/// `workspace create`'s own output, neither of which carries a pane).
struct Pane {
    pane_id: String,
    /// The pane's live directory, if herdr reports one; used to check an existing workspace's
    /// folder against the profile's before reusing it. `foreground_cwd` (where the shell has since
    /// navigated to) takes priority over `cwd` (the pane's launch-time directory, which never
    /// updates): a shell that `cd`'d elsewhere after the pane started must not be treated as still
    /// being in its original folder.
    cwd: Option<String>,
}

fn root_pane(call: &dyn Fn(&[&str]) -> Result<Value, String>, workspace_id: &str) -> Result<Pane, String> {
    let list = call(&["pane", "list", "--workspace", workspace_id])?;
    let panes = list["result"]["panes"].as_array().ok_or("unreadable herdr reply: no pane list")?;
    let first = panes.first().ok_or_else(|| format!("workspace {workspace_id} has no pane"))?;
    let pane_id = first["pane_id"].as_str().ok_or("unreadable herdr reply: pane has no pane_id")?.to_string();
    let cwd = first["foreground_cwd"].as_str().or_else(|| first["cwd"].as_str()).map(String::from);
    Ok(Pane { pane_id, cwd })
}

/// Fails rather than guesses: a missing `cwd`, a folder that cannot be resolved (canonicalized) on
/// either side, or two folders that resolve to different paths, are all refused — reusing the
/// workspace only when its pane's folder is confirmed to be the profile's folder.
fn verify_folder_matches(
    existing_cwd: Option<&str>,
    folder: &str,
    canonicalize: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<(), String> {
    let cwd = existing_cwd.ok_or("the existing workspace's pane reports no folder to check")?;
    let canon_cwd =
        canonicalize(cwd).ok_or_else(|| format!("cannot resolve the existing workspace's folder “{cwd}”"))?;
    let canon_folder = canonicalize(folder).ok_or_else(|| format!("cannot resolve the profile's folder “{folder}”"))?;
    if canon_cwd != canon_folder {
        return Err(format!(
            "the existing workspace's folder “{}” does not match the profile's folder “{}”",
            canon_cwd.display(),
            canon_folder.display()
        ));
    }
    Ok(())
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
        {"pane_id":"w5:p2","workspace_id":"w5","tab_id":"w5:t2","cwd":"C:/work","agent":null,"agent_status":"idle","focused":false}
    ]}}"#;
    const PANE_LIST_W9: &str = r#"{"id":"cli:pane:list","result":{"type":"pane_list","panes":[
        {"pane_id":"w9:p1","workspace_id":"w9","tab_id":"w9:t1","cwd":"C:/web","agent":null,"agent_status":"idle","focused":false}
    ]}}"#;
    const PANE_LIST_WRONG_FOLDER: &str = r#"{"id":"cli:pane:list","result":{"type":"pane_list","panes":[
        {"pane_id":"w5:p2","workspace_id":"w5","tab_id":"w5:t2","cwd":"C:/other-project","agent":null,"agent_status":"idle","focused":false}
    ]}}"#;
    const AGENT_START_OK: &str = r#"{"id":"cli:agent:start","result":{"type":"ok"}}"#;
    const PANE_NOT_FOUND: &str =
        r#"{"error":{"code":"pane_not_found","message":"pane w9:p1 not found"},"id":"cli:pane:get"}"#;

    fn ok(json: &str) -> Result<Value, String> {
        serde_json::from_str(json).map_err(|e| e.to_string())
    }

    /// No real filesystem touched: a path "canonicalizes" to itself, so the existing fixtures (whose
    /// `cwd` strings do not exist on disk) still compare the way a real canonicalize would for paths
    /// that do exist and already match exactly.
    fn identity(p: &str) -> Option<PathBuf> {
        Some(PathBuf::from(p))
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

        let results = run_with(&call, &identity, &[profile(Agent::Claude, Mode::New)]);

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

        let results = run_with(&call, &identity, &[profile(Agent::Claude, Mode::New)]);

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

        let results = run_with(&call, &identity, &[profile(Agent::Claude, Mode::New)]);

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
                ["pane", "list", "--workspace", "w9"] => ok(PANE_LIST_W9),
                ["agent", "start", ..] => ok(AGENT_START_OK),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };
        let mut web = profile(Agent::Codex, Mode::New);
        web.workspace = "web".into();
        web.folder = "C:/web".into();

        let results = run_with(&call, &identity, &[profile(Agent::Claude, Mode::New), web]);

        assert_eq!(
            results,
            vec![
                ProfileResult::Failed { workspace: "dev".into(), error: "pane not found".into() },
                ProfileResult::Started { workspace: "web".into() },
            ]
        );
    }

    #[test]
    fn test_run_fails_when_an_existing_workspaces_folder_does_not_match_the_profile() {
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => ok(PANE_LIST_WRONG_FOLDER),
                // `agent start` must never be reached: a mismatch fails before it.
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };

        let results = run_with(&call, &identity, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(
            results,
            vec![ProfileResult::Failed {
                workspace: "dev".into(),
                error: "the existing workspace's folder “C:/other-project” does not match the profile's \
                        folder “C:/work”"
                    .into(),
            }]
        );
    }

    #[test]
    fn test_run_checks_the_pane_s_live_directory_not_its_launch_directory() {
        // `cwd` is the pane's launch-time directory and never changes after the shell starts;
        // `foreground_cwd` is where the shell has since `cd`'d to. A profile must not reuse a
        // workspace whose shell has navigated elsewhere, even if `cwd` still matches.
        const PANE_LIST_LIVE_MISMATCH: &str = r#"{"id":"cli:pane:list","result":{"type":"pane_list","panes":[
            {"pane_id":"w5:p2","workspace_id":"w5","tab_id":"w5:t2","cwd":"C:/work","foreground_cwd":"C:/elsewhere","agent":null,"agent_status":"idle","focused":false}
        ]}}"#;
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => ok(PANE_LIST_LIVE_MISMATCH),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };

        let results = run_with(&call, &identity, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(
            results,
            vec![ProfileResult::Failed {
                workspace: "dev".into(),
                error: "the existing workspace's folder “C:/elsewhere” does not match the profile's \
                        folder “C:/work”"
                    .into(),
            }]
        );
    }

    #[test]
    fn test_run_does_not_check_the_folder_of_a_workspace_it_just_created() {
        // A freshly created workspace was created with `--cwd <folder>`, so there is nothing to
        // mismatch; `identity` here would pass anyway, but the point is `verify_folder_matches` is
        // never even called for it (a stub pane list without `cwd` would otherwise fail it).
        const PANE_LIST_NO_CWD: &str = r#"{"result":{"panes":[{"pane_id":"w9:p1"}]}}"#;
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_EMPTY),
                ["workspace", "create", "--cwd", "C:/work", "--label", "dev"] => ok(WORKSPACE_CREATED),
                ["pane", "list", "--workspace", "w9"] => ok(PANE_LIST_NO_CWD),
                ["agent", "start", ..] => ok(AGENT_START_OK),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };

        let results = run_with(&call, &identity, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(results, vec![ProfileResult::Started { workspace: "dev".into() }]);
    }

    #[test]
    fn test_verify_folder_matches_rejects_a_missing_cwd_or_an_unresolvable_folder() {
        assert!(verify_folder_matches(None, "C:/work", &identity).is_err());
        let never = |_: &str| None;
        assert!(verify_folder_matches(Some("C:/work"), "C:/work", &never).is_err());
    }

    #[test]
    fn test_verify_folder_matches_accepts_the_same_resolved_folder() {
        assert!(verify_folder_matches(Some("C:/work"), "C:/work", &identity).is_ok());
    }

    use std::cell::Cell;

    #[test]
    fn test_run_with_fallback_retries_once_with_the_picker_and_then_succeeds() {
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => ok(PANE_LIST),
                ["agent", "start", ..] => ok(AGENT_START_OK),
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };
        let reads = Cell::new(0);
        let read_pane = |pane_id: &str| -> Result<String, String> {
            assert_eq!(pane_id, "w5:p2");
            let n = reads.get();
            reads.set(n + 1);
            Ok(if n == 0 { "No conversation found to continue.".to_string() } else { "ready> ".to_string() })
        };

        let results = run_with_fallback_with(&call, &identity, &read_pane, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(results, vec![ProfileResult::Started { workspace: "dev".into() }]);
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn test_run_with_fallback_reports_failure_and_notifies_once_when_the_retry_also_fails() {
        let notifications = Cell::new(0);
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => ok(PANE_LIST),
                ["agent", "start", ..] => ok(AGENT_START_OK),
                ["notification", "show", ..] => {
                    notifications.set(notifications.get() + 1);
                    ok(r#"{"result":{"type":"notification_show","shown":true}}"#)
                }
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };
        let read_pane =
            |_pane_id: &str| -> Result<String, String> { Ok("No conversation found to continue.".to_string()) };

        let results = run_with_fallback_with(&call, &identity, &read_pane, &[profile(Agent::Claude, Mode::New)]);

        match &results[..] {
            [ProfileResult::Failed { workspace, .. }] => assert_eq!(workspace, "dev"),
            other => panic!("expected a single Failed result, got {other:?}"),
        }
        assert_eq!(notifications.get(), 1);
    }

    #[test]
    fn test_run_with_fallback_retries_with_the_picker_when_agent_start_itself_errors() {
        let starts = Cell::new(0);
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => ok(PANE_LIST),
                ["agent", "start", ..] => {
                    let n = starts.get();
                    starts.set(n + 1);
                    if n == 0 { Err("agent start timed out".to_string()) } else { ok(AGENT_START_OK) }
                }
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };
        // The agent never actually started on the first attempt, so there is nothing to read yet.
        let read_pane = |_: &str| -> Result<String, String> { Ok("ready> ".to_string()) };

        let results = run_with_fallback_with(&call, &identity, &read_pane, &[profile(Agent::Claude, Mode::New)]);

        assert_eq!(results, vec![ProfileResult::Started { workspace: "dev".into() }]);
        assert_eq!(starts.get(), 2);
    }

    #[test]
    fn test_run_with_fallback_notifies_when_the_retry_after_a_start_error_also_errors() {
        let notifications = Cell::new(0);
        let call = |args: &[&str]| -> Result<Value, String> {
            match args {
                ["workspace", "list"] => ok(WORKSPACE_LIST_WITH_DEV),
                ["pane", "list", "--workspace", "w5"] => ok(PANE_LIST),
                ["agent", "start", ..] => Err("agent start timed out".to_string()),
                ["notification", "show", ..] => {
                    notifications.set(notifications.get() + 1);
                    ok(r#"{"result":{"type":"notification_show","shown":true}}"#)
                }
                other => panic!("unexpected herdr call: {other:?}"),
            }
        };
        let read_pane = |_: &str| -> Result<String, String> { panic!("the pane is never read after a start error") };

        let results = run_with_fallback_with(&call, &identity, &read_pane, &[profile(Agent::Claude, Mode::New)]);

        match &results[..] {
            [ProfileResult::Failed { workspace, .. }] => assert_eq!(workspace, "dev"),
            other => panic!("expected a single Failed result, got {other:?}"),
        }
        assert_eq!(notifications.get(), 1);
    }

    fn assert_valid_agent_name(name: &str) {
        assert!(name.len() <= 32, "{name}");
        let mut chars = name.chars();
        let first = chars.next().expect("a non-empty agent name");
        assert!(first.is_ascii_lowercase(), "{name}");
        assert!(chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'), "{name}");
    }

    #[test]
    fn test_sanitize_agent_name_simple_lowercase_label() {
        assert_eq!(sanitize_agent_name("dev"), "dev-agent");
    }

    #[test]
    fn test_sanitize_agent_name_capitals_and_spaces() {
        let name = sanitize_agent_name("Jorge Escribano");
        assert_eq!(name, "jorge-escribano-agent");
        assert_valid_agent_name(&name);
    }

    #[test]
    fn test_sanitize_agent_name_accented_non_ascii_label() {
        assert_valid_agent_name(&sanitize_agent_name("Café Déjà"));
    }

    #[test]
    fn test_sanitize_agent_name_very_long_label_is_truncated() {
        let long = "a".repeat(50);
        let name = sanitize_agent_name(&long);
        assert_valid_agent_name(&name);
        assert_eq!(name.len(), 32);
    }

    #[test]
    fn test_sanitize_agent_name_label_starting_with_a_digit_or_dash_gets_prefixed() {
        assert_valid_agent_name(&sanitize_agent_name("1dev"));
        assert_valid_agent_name(&sanitize_agent_name("-dev"));
        assert_valid_agent_name(&sanitize_agent_name("!!!"));
    }
}
