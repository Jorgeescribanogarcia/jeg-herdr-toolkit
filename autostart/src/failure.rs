//! Detecting a crashed agent from its pane text, and the picker-fallback/notification flow built on
//! top of `launch::run`.
//!
//! `looks_failed`'s fixture strings are best-effort heuristics: picked for plausibility against each
//! agent's known failure output, not exhaustively confirmed against every way a real agent can crash.
//! They must still tell a genuine failure apart from a pane that is merely slow to start.

use common::autostart::Agent;

/// Substrings that, if present anywhere in a pane's recent text, mean the named agent has exited or
/// errored out rather than merely being slow to start. Best-effort: picked for plausibility, not
/// exhaustively confirmed against every real crash (see this module's doc comment).
fn failure_markers(agent: Agent) -> &'static [&'static str] {
    match agent {
        // Claude's actual wording when there is nothing to resume/continue says "continue", not
        // "resume" — confirmed against its real CLI output.
        Agent::Claude => &["No conversation found to continue", "Claude Code exited unexpectedly"],
        Agent::Codex => &["You must be signed in to use Codex", "Codex exited unexpectedly"],
        // No known failure text for agy yet: never flagged as failed by text alone.
        Agent::Agy => &[],
    }
}

/// Whether `pane_text` (as read by `herdr pane read --source recent-unwrapped`) shows the named agent
/// has failed. A pane that is merely still starting up (a splash screen, a spinner) must not match.
pub fn looks_failed(agent: Agent, pane_text: &str) -> bool {
    failure_markers(agent).iter().any(|marker| pane_text.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_FAILURE: &str = "\
> claude -r
No conversation found to continue.
$ ";

    const CLAUDE_STILL_STARTING: &str = "\
✻ Welcome to Claude Code!

  ⠋ Setting up your session...
";

    const CODEX_FAILURE: &str = "\
> codex resume
You must be signed in to use Codex. Run `codex login`.
$ ";

    const CODEX_STILL_STARTING: &str = "\
Codex
  Loading...
  [spinner] starting session
";

    #[test]
    fn test_looks_failed_true_for_claude_failure_output() {
        assert!(looks_failed(Agent::Claude, CLAUDE_FAILURE));
    }

    #[test]
    fn test_looks_failed_false_for_claude_still_starting_output() {
        assert!(!looks_failed(Agent::Claude, CLAUDE_STILL_STARTING));
    }

    #[test]
    fn test_looks_failed_true_for_codex_failure_output() {
        assert!(looks_failed(Agent::Codex, CODEX_FAILURE));
    }

    #[test]
    fn test_looks_failed_false_for_codex_still_starting_output() {
        assert!(!looks_failed(Agent::Codex, CODEX_STILL_STARTING));
    }

    #[test]
    fn test_looks_failed_false_for_agy_with_no_known_markers() {
        assert!(!looks_failed(Agent::Agy, "anything at all, even garbage\x1b[31m"));
    }
}
