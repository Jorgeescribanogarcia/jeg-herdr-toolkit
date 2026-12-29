//! `herdr-autostart`: the launcher the Windows Startup entry runs on login. Its data model and the
//! Startup/`config.toml` edits live in `common::autostart` and this crate's own library
//! (`herdr_autostart::{startup, herdr_config}`); this binary is only the entry point.
//!
//! Does nothing unless `[autostart] enabled = true` in `settings.toml`. When enabled: starts herdr
//! itself (visibly, left running after this process exits), waits for it to come up, then opens every
//! configured profile with `herdr_autostart::launch::run_with_fallback`.

use std::env;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::settings::Settings;
use herdr_autostart::launch::{self, ProfileResult};

/// How long to wait for herdr to come up before giving up, and `agent_start`'s own default pane
/// readiness wait (kept the same so there is only one timeout value to reason about).
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(500);

fn herdr_bin() -> String {
    env::var("HERDR_BIN_PATH").unwrap_or_else(|_| "herdr".into())
}

/// Where `settings.toml` is. herdr is not running yet when this launches (that is the point), so
/// nothing herdr-controlled sets `HERDR_PLUGIN_CONFIG_DIR` for this process the way it does for this
/// plugin's other binaries. Instead, `startup::enable` bakes it into the Startup `.cmd` itself (as a
/// `set HERDR_PLUGIN_CONFIG_DIR=...` line, from the directory the settings panel read it from when
/// autostart was turned on), so by the time this runs, the env var is already set and absolute. If it
/// is not (a stale `.cmd` written before that fix, or the exe run by hand), that is refused loudly
/// instead of silently loading `settings.toml` from some unrelated current directory.
fn settings_dir() -> Result<PathBuf, String> {
    resolve_config_dir(env::var_os("HERDR_PLUGIN_CONFIG_DIR").map(PathBuf::from))
}

/// Pure: whether `raw` is usable as the plugin's config directory.
fn resolve_config_dir(raw: Option<PathBuf>) -> Result<PathBuf, String> {
    match raw {
        Some(dir) if !dir.as_os_str().is_empty() && dir.is_absolute() => Ok(dir),
        _ => Err("HERDR_PLUGIN_CONFIG_DIR is missing or not an absolute path: the Startup .cmd is supposed \
             to set it before running this executable"
            .to_string()),
    }
}

fn main() -> ExitCode {
    let herdr = herdr_bin();
    let config_dir = match settings_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("herdr-autostart: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (settings, warning) = Settings::load(&config_dir);
    if let Some(warning) = warning {
        eprintln!("herdr-autostart: {warning}");
    }
    if !settings.autostart.enabled {
        return ExitCode::SUCCESS;
    }

    // Not `.output()`: herdr must keep running after this process exits. No window-hiding flags: the
    // spec calls for a visible terminal, not a hidden one.
    if let Err(e) = Command::new(&herdr).spawn() {
        eprintln!("herdr-autostart: could not start herdr: {e}");
        return ExitCode::FAILURE;
    }

    if let Err(e) = wait_for_herdr(&herdr, READY_TIMEOUT) {
        eprintln!("herdr-autostart: {e}");
        return ExitCode::FAILURE;
    }

    for result in launch::run_with_fallback(&herdr, &settings.autostart.profiles) {
        let line = match &result {
            ProfileResult::Started { workspace } => format!("started “{workspace}”"),
            ProfileResult::Failed { workspace, error } => format!("“{workspace}” failed: {error}"),
        };
        println!("herdr-autostart: {line}");
        if let Err(e) = append_log(&config_dir, &line) {
            eprintln!("herdr-autostart: could not write to autostart.log: {e}");
        }
    }
    ExitCode::SUCCESS
}

const LOG_NAME: &str = "autostart.log";

/// Appends one timestamped line to `<config_dir>/autostart.log`, so a failed login's results are
/// still visible afterwards, not only wherever herdr's own interface happens to route stdout.
fn append_log(config_dir: &Path, line: &str) -> std::io::Result<()> {
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut file = OpenOptions::new().create(true).append(true).open(config_dir.join(LOG_NAME))?;
    writeln!(file, "[{timestamp}] {line}")
}

/// What to do next while polling for herdr to be up, given whether the last probe succeeded and how
/// long has been spent waiting. Pure, so the backoff/timeout logic is tested without a real process or
/// a real clock.
#[derive(Debug, PartialEq, Eq)]
enum PollOutcome {
    Ready,
    Retry,
    TimedOut,
}

fn poll_outcome(probe_succeeded: bool, elapsed: Duration, timeout: Duration) -> PollOutcome {
    if probe_succeeded {
        PollOutcome::Ready
    } else if elapsed >= timeout {
        PollOutcome::TimedOut
    } else {
        PollOutcome::Retry
    }
}

/// Polls `herdr workspace list`'s exit code (not its output: readiness only needs to know the server
/// answers) until it succeeds or `timeout` passes.
fn wait_for_herdr(herdr: &str, timeout: Duration) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let succeeded =
            Command::new(herdr).args(["workspace", "list"]).output().map(|o| o.status.success()).unwrap_or(false);
        match poll_outcome(succeeded, started.elapsed(), timeout) {
            PollOutcome::Ready => return Ok(()),
            PollOutcome::TimedOut => {
                return Err(format!("herdr did not come up within {} s", timeout.as_secs()));
            }
            PollOutcome::Retry => std::thread::sleep(POLL_INTERVAL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_poll_outcome_ready_when_the_probe_succeeds() {
        assert_eq!(poll_outcome(true, Duration::from_secs(0), Duration::from_secs(30)), PollOutcome::Ready);
        // Even once the timeout has technically elapsed, a successful probe still wins.
        assert_eq!(poll_outcome(true, Duration::from_secs(31), Duration::from_secs(30)), PollOutcome::Ready);
    }

    #[test]
    fn test_poll_outcome_retries_before_the_timeout() {
        assert_eq!(poll_outcome(false, Duration::from_secs(5), Duration::from_secs(30)), PollOutcome::Retry);
    }

    #[test]
    fn test_poll_outcome_times_out_once_elapsed_reaches_the_limit() {
        assert_eq!(poll_outcome(false, Duration::from_secs(30), Duration::from_secs(30)), PollOutcome::TimedOut);
        assert_eq!(poll_outcome(false, Duration::from_secs(45), Duration::from_secs(30)), PollOutcome::TimedOut);
    }

    #[test]
    fn test_resolve_config_dir_accepts_an_absolute_path() {
        assert_eq!(
            resolve_config_dir(Some(PathBuf::from(r"C:\herdr\plugins\jeg"))).unwrap(),
            PathBuf::from(r"C:\herdr\plugins\jeg")
        );
    }

    #[test]
    fn test_resolve_config_dir_rejects_missing_empty_or_relative() {
        assert!(resolve_config_dir(None).is_err());
        assert!(resolve_config_dir(Some(PathBuf::new())).is_err());
        assert!(resolve_config_dir(Some(PathBuf::from("relative/path"))).is_err());
    }

    #[test]
    fn test_append_log_appends_a_timestamped_line_per_call() {
        let dir = std::env::temp_dir().join(format!("herdr-autostart-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        append_log(&dir, "started “dev”").unwrap();
        append_log(&dir, "“web” failed: pane not found").unwrap();

        let content = std::fs::read_to_string(dir.join(LOG_NAME)).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "{content}");
        assert!(lines[0].ends_with("started “dev”"), "{content}");
        assert!(lines[1].ends_with("“web” failed: pane not found"), "{content}");
        assert!(lines[0].starts_with('['), "{content}");
    }
}
