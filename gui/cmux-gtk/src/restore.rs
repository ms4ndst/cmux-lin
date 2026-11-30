//! Bringing a session back after a reboot.
//!
//! cmux-tui keeps a session's workspaces across restarts, but its terminals
//! are processes, and a reboot ends them. When the session starts again it
//! drops the dead terminals, and with them their tabs, panes and screens,
//! leaving bare workspace names. (Upstream lists reboot restore as open.)
//!
//! So the window keeps its own snapshot of the session: every 15 seconds, a
//! background thread saves the workspaces, their screens and split layouts,
//! each tab's name, each terminal's working folder and last lines of
//! output, and each browser tab's address, together with the machine's boot
//! id (`/proc/sys/kernel/random/boot_id`). The snapshot is written
//! owner-only to `~/.local/state/cmux-lin/snapshots/<session>.json`, since
//! terminal output can be private.
//!
//! When the window opens on a different boot than the snapshot's, it offers
//! to restore. Until that's answered nothing is saved, so the emptied
//! session can't overwrite the snapshot. Restoring rebuilds every saved
//! screen with fresh shells in the same folders, each showing its old
//! output (dimmed, marked as restored) above the new prompt. Programs that
//! were running aren't started again.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::layout;

/// How often the snapshot is refreshed.
const INTERVAL: Duration = Duration::from_secs(15);
/// Lines of output kept per terminal (scrollback plus the screen).
const KEEP_LINES: usize = 200;

/// Whether the snapshot thread may save (paused until a pending restore is
/// answered).
pub type Saving = Arc<Mutex<bool>>;

pub fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").map(|s| s.trim().to_string()).unwrap_or_default()
}

fn state_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|d| d.join("cmux-lin"))
}

/// The current snapshot of `session`.
pub fn snapshot_path(session: &str) -> Option<PathBuf> {
    state_dir().map(|d| d.join("snapshots").join(format!("{session}.json")))
}

/// A snapshot from an earlier boot that wasn't restored (kept for ☰ →
/// Restore previous layout).
pub fn previous_path(session: &str) -> Option<PathBuf> {
    state_dir().map(|d| d.join("snapshots").join(format!("{session}.previous.json")))
}

pub fn load(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Workspaces and tabs in a snapshot, for the question.
pub fn summary(snapshot: &Value) -> (usize, usize) {
    fn tabs(node: &Value) -> usize {
        match node.get("pane") {
            Some(pane) => pane.get("tabs").and_then(Value::as_array).map_or(0, Vec::len),
            None => node.get("first").map_or(0, tabs) + node.get("second").map_or(0, tabs),
        }
    }
    let workspaces = snapshot.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
    let tab_count = workspaces
        .iter()
        .flat_map(|w| w.get("screens").and_then(Value::as_array).cloned().unwrap_or_default())
        .filter_map(|s| s.get("layout").map(tabs))
        .sum();
    (workspaces.len(), tab_count)
}

/// Save snapshots of the session at `socket_path` while `saving` is set.
pub fn spawn_snapshots(socket_path: PathBuf, session: String, saving: Saving) {
    std::thread::spawn(move || {
        let mut conn: Option<Conn> = None;
        loop {
            std::thread::sleep(INTERVAL);
            if !saving.lock().map(|s| *s).unwrap_or(false) {
                continue;
            }
            if conn.is_none() {
                conn = Conn::connect(&socket_path).ok();
            }
            let Some(c) = conn.as_mut() else { continue };
            match take(c) {
                // A session with nothing in it isn't worth keeping over an
                // earlier snapshot.
                Ok(snapshot) if summary(&snapshot).1 > 0 => {
                    if let Some(path) = snapshot_path(&session) {
                        let _ = write_private(&path, &snapshot);
                    }
                }
                Ok(_) => {}
                Err(_) => conn = None,
            }
        }
    });
}

/// Read the whole session into a snapshot.
fn take(conn: &mut Conn) -> Result<Value, String> {
    let tree = conn.request(json!({ "cmd": "list-workspaces" }))?;
    let mut workspaces = Vec::new();
    for ws in tree.get("workspaces").and_then(Value::as_array).into_iter().flatten() {
        let mut screens = Vec::new();
        for screen in ws.get("screens").and_then(Value::as_array).into_iter().flatten() {
            let panes: Vec<Value> = screen.get("panes").and_then(Value::as_array).cloned().unwrap_or_default();
            // Viewport columns are kept as side-by-side splits.
            let layout = match screen.get("layout").filter(|l| !l.is_null()) {
                Some(layout) => Some(layout.clone()),
                None => columns_as_splits(screen.get("columns")),
            };
            let Some(layout) = layout else { continue };
            if let Some(node) = node(conn, &layout, &panes)? {
                screens.push(json!({ "name": screen.get("name").cloned().unwrap_or(Value::Null), "layout": node }));
            }
        }
        workspaces.push(json!({
            "name": ws.get("name").and_then(Value::as_str).unwrap_or(""),
            "resource_id": ws.get("resource_id").cloned().unwrap_or(Value::Null),
            "screens": screens,
        }));
    }
    let saved_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Ok(json!({ "version": 1, "boot_id": boot_id(), "saved_at": saved_at, "workspaces": workspaces }))
}

fn columns_as_splits(columns: Option<&Value>) -> Option<Value> {
    let columns = columns?.as_array()?;
    let mut layouts: Vec<&Value> = columns.iter().filter_map(|c| c.get("layout")).collect();
    let mut node = layouts.pop()?.clone();
    while let Some(left) = layouts.pop() {
        let share = 1.0 / (layouts.len() as f64 + 2.0);
        node = json!({ "type": "split", "dir": "right", "ratio": share, "a": left, "b": node });
    }
    Some(node)
}

/// One layout node, with each pane's tabs described.
fn node(conn: &mut Conn, layout: &Value, panes: &[Value]) -> Result<Option<Value>, String> {
    match layout.get("type").and_then(Value::as_str) {
        Some("split") => {
            let (Some(a), Some(b)) = (layout.get("a"), layout.get("b")) else { return Ok(None) };
            let (first, second) = (node(conn, a, panes)?, node(conn, b, panes)?);
            Ok(match (first, second) {
                (Some(first), Some(second)) => Some(json!({
                    "right": layout.get("dir").and_then(Value::as_str) == Some("right"),
                    "ratio": layout.get("ratio").and_then(Value::as_f64).unwrap_or(0.5),
                    "first": first,
                    "second": second,
                })),
                (one, None) | (None, one) => one,
            })
        }
        _ => {
            let Some(id) = layout.get("pane").and_then(Value::as_u64) else { return Ok(None) };
            let Some(pane) = panes.iter().find(|p| p.get("id").and_then(Value::as_u64) == Some(id)) else { return Ok(None) };
            let mut tabs = Vec::new();
            for tab in pane.get("tabs").and_then(Value::as_array).into_iter().flatten() {
                if tab.get("dead").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let name = tab.get("name").cloned().unwrap_or(Value::Null);
                if tab.get("kind").and_then(Value::as_str) == Some("browser") {
                    let url = tab.get("url").and_then(Value::as_str).unwrap_or("");
                    if !url.is_empty() {
                        tabs.push(json!({ "browser": true, "name": name, "url": url }));
                    }
                    continue;
                }
                let Some(surface) = tab.get("surface").and_then(Value::as_u64) else { continue };
                let cwd = conn
                    .request(json!({ "cmd": "process-info", "surface": surface }))
                    .ok()
                    .and_then(|d| {
                        ["foreground_cwd", "cwd"]
                            .iter()
                            .find_map(|k| d.get(*k).and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string))
                    });
                tabs.push(json!({ "browser": false, "name": name, "cwd": cwd, "output": output(conn, surface) }));
            }
            if tabs.is_empty() {
                return Ok(None);
            }
            let active = pane.get("active_tab").and_then(Value::as_u64).unwrap_or(0);
            Ok(Some(json!({ "pane": { "active": active, "tabs": tabs } })))
        }
    }
}

/// The terminal's last lines: scrollback, then the screen, without the
/// trailing blank lines.
fn output(conn: &mut Conn, surface: u64) -> Vec<String> {
    let mut lines = Vec::new();
    if let Ok(page) = conn.request(json!({ "cmd": "read-scrollback", "surface": surface, "start": 0, "count": 0 })) {
        let total = page.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        let start = total.saturating_sub(KEEP_LINES);
        if let Ok(page) = conn.request(json!({ "cmd": "read-scrollback", "surface": surface, "start": start, "count": KEEP_LINES })) {
            for row in page.get("rows").and_then(Value::as_array).into_iter().flatten() {
                let text: String = row
                    .get("runs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.get("text").and_then(Value::as_str))
                    .collect();
                lines.push(text.trim_end().to_string());
            }
        }
    }
    if let Ok(screen) = conn.request(json!({ "cmd": "read-screen", "surface": surface })) {
        lines.extend(screen.get("text").and_then(Value::as_str).unwrap_or("").lines().map(|l| l.trim_end().to_string()));
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let skip = lines.len().saturating_sub(KEEP_LINES);
    lines.into_iter().skip(skip).map(|l| l.chars().take(1000).collect()).collect()
}

/// Write JSON atomically, readable only by the owner.
fn write_private(path: &Path, value: &Value) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let temporary = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
    file.write_all(value.to_string().as_bytes())?;
    file.sync_all()?;
    std::fs::rename(temporary, path)
}

/// Keep a snapshot that wasn't restored as the "previous" one.
pub fn set_aside(session: &str) {
    if let (Some(current), Some(previous)) = (snapshot_path(session), previous_path(session)) {
        let _ = std::fs::rename(current, previous);
    }
}

/// Turn a snapshot into a rebuild plan. Each terminal's saved output goes
/// to an owner-only file its new shell prints (dimmed, between markers).
pub fn plan(snapshot: &Value, session: &str) -> Vec<layout::RestoreWorkspace> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let output_dir = state_dir().map(|d| d.join("restore").join(session));
    if let Some(dir) = &output_dir {
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    }
    let when = snapshot.get("saved_at").and_then(Value::as_u64).unwrap_or(0);
    let when = gtk::glib::DateTime::from_unix_local(when as i64)
        .ok()
        .and_then(|t| t.format("%Y-%m-%d %H:%M").ok())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let mut counter = 0;
    let mut convert = |node: &Value| convert(node, &home, output_dir.as_deref(), &when, &mut counter);
    snapshot
        .get("workspaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|ws| {
            let screens: Vec<(Option<String>, layout::Node)> = ws
                .get("screens")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let name = s.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).map(str::to_string);
                    Some((name, convert(s.get("layout")?)?))
                })
                .collect();
            if screens.is_empty() {
                return None;
            }
            Some(layout::RestoreWorkspace { name: ws.get("name").and_then(Value::as_str).unwrap_or("").to_string(), screens })
        })
        .collect()
}

fn convert(node: &Value, home: &Path, output_dir: Option<&Path>, when: &str, counter: &mut usize) -> Option<layout::Node> {
    if let Some(pane) = node.get("pane") {
        let active = pane.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
        let surfaces: Vec<layout::Surface> = pane
            .get("tabs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, tab)| {
                let browser = tab.get("browser").and_then(Value::as_bool).unwrap_or(false);
                let cwd = tab
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| home.to_path_buf());
                let lines: Vec<&str> = tab.get("output").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                let scrollback = (!browser && !lines.is_empty())
                    .then(|| output_dir.and_then(|dir| write_output(dir, *counter, &lines, when)))
                    .flatten();
                *counter += 1;
                layout::Surface {
                    browser,
                    name: tab.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).map(str::to_string),
                    focus: index == active,
                    command: None,
                    url: tab.get("url").and_then(Value::as_str).map(str::to_string),
                    cwd,
                    env: Vec::new(),
                    scrollback,
                }
            })
            .collect();
        return (!surfaces.is_empty()).then_some(layout::Node::Pane(surfaces));
    }
    let first = convert(node.get("first")?, home, output_dir, when, counter);
    let second = convert(node.get("second")?, home, output_dir, when, counter);
    match (first, second) {
        (Some(first), Some(second)) => Some(layout::Node::Split {
            right: node.get("right").and_then(Value::as_bool).unwrap_or(true),
            ratio: node.get("ratio").and_then(Value::as_f64).unwrap_or(0.5).clamp(0.1, 0.9),
            first: Box::new(first),
            second: Box::new(second),
        }),
        (one, None) | (None, one) => one,
    }
}

/// The saved output as a dimmed block between markers.
fn write_output(dir: &Path, n: usize, lines: &[&str], when: &str) -> Option<PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = dir.join(format!("{n}.txt"));
    let mut text = format!("\x1b[2m── restored output from {when} ──\x1b[0m\r\n\x1b[2m");
    for line in lines {
        // No escape sequences from the old output: it's shown as text.
        let clean: String = line.chars().filter(|c| !c.is_control()).collect();
        text.push_str(&clean);
        text.push_str("\r\n");
    }
    text.push_str("\x1b[0m\x1b[2m── end of restored output ──\x1b[0m\r\n");
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).ok()?;
    file.write_all(text.as_bytes()).ok()?;
    Some(path)
}

/// A plain protocol connection: one request at a time.
struct Conn {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next: u64,
}

impl Conn {
    fn connect(path: &Path) -> Result<Self, String> {
        let writer = UnixStream::connect(path).map_err(|e| e.to_string())?;
        writer.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
        let reader = BufReader::new(writer.try_clone().map_err(|e| e.to_string())?);
        Ok(Self { reader, writer, next: 0 })
    }

    fn request(&mut self, mut request: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        request["id"] = json!(id);
        let mut line = request.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
        loop {
            let mut reply = String::new();
            if self.reader.read_line(&mut reply).map_err(|e| e.to_string())? == 0 {
                return Err("connection closed".into());
            }
            let Ok(reply) = serde_json::from_str::<Value>(&reply) else { continue };
            if reply.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if reply.get("ok").and_then(Value::as_bool) == Some(true) {
                return Ok(reply.get("data").cloned().unwrap_or(Value::Null));
            }
            return Err(reply.get("error").and_then(Value::as_str).unwrap_or("failed").to_string());
        }
    }
}
