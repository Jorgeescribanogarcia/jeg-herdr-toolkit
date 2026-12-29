//! Autostart profiles: what herdr opens by itself, one profile per workspace. Pure data and its
//! validation; nothing here starts a process.

use serde::{Deserialize, Serialize};

/// The agent a profile opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Agent {
    #[serde(rename = "claude")]
    Claude,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "agy")]
    Agy,
}

/// What the agent starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Continues the workspace's last session.
    #[serde(rename = "resume-last")]
    ResumeLast,
    /// Opens the agent's own session picker.
    #[serde(rename = "open-picker")]
    OpenPicker,
    #[serde(rename = "new")]
    New,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Label of the workspace the profile opens in; each workspace has at most one profile.
    pub workspace: String,
    /// Folder the agent starts in.
    pub folder: String,
    pub agent: Agent,
    pub mode: Mode,
    /// Claude only.
    #[serde(default)]
    pub remote_control: bool,
    /// Claude only.
    #[serde(default)]
    pub skip_permissions: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutostartSettings {
    pub enabled: bool,
    pub profiles: Vec<Profile>,
}

impl Default for AutostartSettings {
    fn default() -> AutostartSettings {
        AutostartSettings { enabled: false, profiles: Vec::new() }
    }
}

/// Checks the profiles as a set: each one on its own, and no two for the same workspace.
pub fn validate(profiles: &[Profile]) -> Result<(), String> {
    for (i, p) in profiles.iter().enumerate() {
        if p.workspace.trim().is_empty() || p.folder.trim().is_empty() {
            return Err("every autostart profile needs a workspace and a folder".into());
        }
        if profiles[..i].iter().any(|q| q.workspace == p.workspace) {
            return Err(format!("two autostart profiles use the workspace “{}”", p.workspace));
        }
        if p.agent != Agent::Claude && (p.remote_control || p.skip_permissions) {
            return Err(format!(
                "remote control and skipping permissions only exist for Claude, not for “{}” (workspace “{}”)",
                format!("{:?}", p.agent).to_lowercase(),
                p.workspace
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod validate_tests {
    use super::*;

    fn profile(workspace: &str, folder: &str, agent: Agent) -> Profile {
        Profile {
            workspace: workspace.into(),
            folder: folder.into(),
            agent,
            mode: Mode::New,
            remote_control: false,
            skip_permissions: false,
        }
    }

    #[test]
    fn test_empty_workspace_or_folder_is_rejected() {
        assert!(validate(&[profile("", "C:/work", Agent::Claude)]).is_err());
        assert!(validate(&[profile("api", "", Agent::Claude)]).is_err());
        assert!(validate(&[profile("   ", "C:/work", Agent::Claude)]).is_err());
    }

    #[test]
    fn test_duplicate_workspace_labels_rejected() {
        let profiles = [profile("api", "C:/a", Agent::Claude), profile("api", "C:/b", Agent::Codex)];
        assert!(validate(&profiles).is_err());
    }

    #[test]
    fn test_remote_control_or_skip_permissions_on_non_claude_rejected() {
        let mut codex = profile("api", "C:/a", Agent::Codex);
        codex.remote_control = true;
        assert!(validate(&[codex]).is_err());

        let mut agy = profile("web", "C:/b", Agent::Agy);
        agy.skip_permissions = true;
        assert!(validate(&[agy]).is_err());

        let mut claude = profile("docs", "C:/c", Agent::Claude);
        claude.remote_control = true;
        claude.skip_permissions = true;
        assert!(validate(&[claude]).is_ok());
    }

    #[test]
    fn test_valid_profiles_pass() {
        let profiles = [profile("api", "C:/a", Agent::Claude), profile("web", "C:/b", Agent::Codex)];
        assert_eq!(validate(&profiles), Ok(()));
        assert_eq!(validate(&[]), Ok(()));
    }
}
