//! Sends the todo list to the workspace's agent with `herdr agent prompt`. Sending never changes the
//! list: only marking a todo done removes it.

use std::process::Command;

use serde_json::Value;

use crate::model::Todo;

#[derive(Debug, PartialEq)]
struct AgentEntry {
    /// The pane id, which `herdr agent prompt` takes as a target.
    id: String,
    focused: bool,
}

/// Sends the list to the workspace's agent: the only one, or the focused one if there are several.
pub fn send_to_workspace(herdr: &str, workspace: &str, header: &str, todos: &[Todo]) -> Result<(), String> {
    // `agent list` has no workspace filter: it lists every agent of the server.
    let reply =
        serde_json::from_slice(&run(herdr, &["agent", "list"])?).map_err(|e| format!("unreadable herdr reply: {e}"))?;
    let target = resolve_target(&agents_in_workspace(&reply, workspace)?)?;
    send_todos(herdr, &target, header, todos)
}

fn agents_in_workspace(reply: &Value, workspace: &str) -> Result<Vec<AgentEntry>, String> {
    let agents = reply["result"]["agents"].as_array().ok_or("unreadable herdr reply: no agent list")?;
    Ok(agents
        .iter()
        .filter(|a| a["workspace_id"].as_str() == Some(workspace))
        .filter_map(|a| {
            let id = a["pane_id"].as_str()?.to_string();
            Some(AgentEntry { id, focused: a["focused"].as_bool().unwrap_or(false) })
        })
        .collect())
}

fn resolve_target(agents: &[AgentEntry]) -> Result<String, String> {
    match agents {
        [] => Err("No agent running in this workspace".into()),
        [only] => Ok(only.id.clone()),
        several => {
            several.iter().find(|a| a.focused).map(|a| a.id.clone()).ok_or_else(|| "Focus an agent first".into())
        }
    }
}

/// The prompt: the header (if any) and then one todo per line.
fn build_message(header: &str, todos: &[Todo]) -> String {
    let header = (!header.is_empty()).then_some(header);
    header.into_iter().chain(todos.iter().map(|t| t.text.as_str())).collect::<Vec<_>>().join("\n")
}

/// Fire and show the error: no `--wait`, so the panel is not held while the agent works.
pub fn send_todos(herdr: &str, agent_target: &str, header: &str, todos: &[Todo]) -> Result<(), String> {
    run(herdr, &["agent", "prompt", agent_target, &build_message(header, todos)]).map(drop)
}

/// herdr's reply, or the message of its error.
fn run(herdr: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new(herdr).args(args).output().map_err(|e| format!("could not run herdr: {e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(error_message(&String::from_utf8_lossy(&output.stderr)))
    }
}

/// herdr writes its errors as JSON; the footer has one line, so only the message is kept.
fn error_message(stderr: &str) -> String {
    let message =
        serde_json::from_str::<Value>(stderr).ok().and_then(|v| v["error"]["message"].as_str().map(String::from));
    message.unwrap_or_else(|| stderr.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(id: u64, text: &str) -> Todo {
        Todo { id, text: text.into() }
    }

    #[test]
    fn test_build_message_puts_the_header_above_one_todo_per_line() {
        let todos = [todo(1, "write the test"), todo(2, "run it")];
        assert_eq!(build_message("Please do these:", &todos), "Please do these:\nwrite the test\nrun it");
    }

    #[test]
    fn test_build_message_without_a_header_has_no_leading_blank_line() {
        assert_eq!(build_message("", &[todo(1, "run it")]), "run it");
    }

    fn agent(id: &str, focused: bool) -> AgentEntry {
        AgentEntry { id: id.into(), focused }
    }

    #[test]
    fn test_resolve_target_picks_sole_agent() {
        assert_eq!(resolve_target(&[agent("w1:p1", false)]), Ok("w1:p1".into()));
    }

    #[test]
    fn test_resolve_target_picks_focused_among_several() {
        assert_eq!(resolve_target(&[agent("w1:p1", false), agent("w1:p2", true)]), Ok("w1:p2".into()));
    }

    #[test]
    fn test_resolve_target_none_or_ambiguous_is_an_error() {
        assert_eq!(resolve_target(&[]), Err("No agent running in this workspace".into()));
        let unfocused = [agent("w1:p1", false), agent("w1:p2", false)];
        assert_eq!(resolve_target(&unfocused), Err("Focus an agent first".into()));
    }

    #[test]
    fn test_agents_in_workspace_reads_only_that_workspace() {
        let reply = serde_json::json!({"result": {"type": "agent_list", "agents": [
            {"pane_id": "w1:p1", "workspace_id": "w1", "focused": false},
            {"pane_id": "w2:p1", "workspace_id": "w2", "focused": true},
        ]}});
        assert_eq!(agents_in_workspace(&reply, "w1"), Ok(vec![agent("w1:p1", false)]));
        // An unexpected reply is not the same as «no agents».
        assert!(agents_in_workspace(&serde_json::json!({"result": {}}), "w1").is_err());
    }
}
