//! Ending a session for good (☰ → Sessions → End this session…).
//!
//! Stopping a session (`server stop`, or the TUI's quit) only pauses it: its
//! shells keep running in their terminal hosts, and the session picks them
//! up again when it starts. Ending one closes every terminal (which ends its
//! shell and host), stops the session, and deletes what's saved about it:
//! the session's own state (`cmux session <name> reset-state`) and the
//! window's (layout snapshots, the restore folder, workspace descriptions,
//! the "reopen closed window" entry).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;

/// Run `cmux-tui <args>`; its stdout, or the last line of its error.
fn run(cmux: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(cmux)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("couldn't run {}: {e}", cmux.display()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().last().unwrap_or("cmux-tui failed").to_string())
    }
}

/// The terminal ids of a running session.
pub fn terminals(cmux: &Path, session: &str) -> Result<Vec<String>, String> {
    let text = run(cmux, &["--session", session, "--json", "terminal", "list"])?;
    let list: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("id").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// End `session`: every shell in it, the session, and its saved state.
/// Blocking (run it off the main thread). Returns how many terminals ended.
pub fn end(cmux: &Path, session: &str) -> Result<usize, String> {
    // A stopped session's shells may still be running; starting it reaches
    // them (it picks them up) so they can be closed.
    run(cmux, &["server", "ensure", "--session", session])?;
    let ids = terminals(cmux, session)?;
    let mut ended = 0;
    let mut failed = None;
    for id in &ids {
        match run(cmux, &["--session", session, "terminal", id, "close"]) {
            Ok(_) => ended += 1,
            Err(error) => failed = Some(error),
        }
    }
    if let Some(error) = failed {
        return Err(format!("ended {ended} of {} terminals: {error}", ids.len()));
    }
    // `server stop` returns before the server has exited, and the saved
    // state can only be reset once it has: wait for its process to go.
    let pid = run(cmux, &["--json", "server", "status", "--session", session])
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|status| status.get("pid").and_then(Value::as_u64));
    run(cmux, &["server", "stop", "--session", session])?;
    if let Some(pid) = pid {
        let proc_dir = PathBuf::from(format!("/proc/{pid}"));
        for _ in 0..100 {
            if !proc_dir.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let mut last_error = String::new();
    for _ in 0..10 {
        match reset_state(cmux, session) {
            Ok(()) => {
                forget_window_state(session);
                return Ok(ended);
            }
            Err(error) => last_error = error,
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(format!("ended {ended} shells and stopped it, but couldn't delete its saved state: {last_error}"))
}

/// `reset-state` previews first and hands back a token to confirm with.
fn reset_state(cmux: &Path, session: &str) -> Result<(), String> {
    let preview: Value = serde_json::from_str(&run(cmux, &["--json", "session", session, "reset-state"])?)
        .map_err(|e| format!("reset-state: {e}"))?;
    let token = preview.get("confirm_reset").and_then(Value::as_str).ok_or("reset-state gave no confirmation token")?;
    run(cmux, &["session", session, "reset-state", "--force", "--confirm-reset", token]).map(|_| ())
}

fn state_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|d| d.join("cmux-lin"))
}

/// Delete what the window keeps about `session`.
fn forget_window_state(session: &str) {
    for path in [crate::restore::snapshot_path(session), crate::restore::previous_path(session)].into_iter().flatten() {
        let _ = std::fs::remove_file(path);
    }
    let Some(dir) = state_dir() else { return };
    let _ = std::fs::remove_dir_all(dir.join("restore").join(session));
    // Workspace descriptions are kept per session in one file.
    let descriptions = dir.join("workspace-descriptions.json");
    if let Some(mut all) = std::fs::read_to_string(&descriptions).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        if all.as_object_mut().and_then(|m| m.remove(session)).is_some() {
            if let Ok(text) = serde_json::to_string_pretty(&all) {
                let _ = std::fs::write(&descriptions, format!("{text}\n"));
            }
        }
    }
    let closed = dir.join("closed-windows");
    if let Ok(text) = std::fs::read_to_string(&closed) {
        let kept: Vec<&str> = text.lines().filter(|l| l.trim() != session && !l.trim().is_empty()).collect();
        let _ = std::fs::write(&closed, if kept.is_empty() { String::new() } else { kept.join("\n") + "\n" });
    }
}
