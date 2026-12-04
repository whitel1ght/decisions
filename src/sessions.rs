//! The running sessions a prompt from the deck can reach. Each `decisions mcp` server registers
//! the session it serves under `<dir>/sessions/`; the file goes when the server exits, and a
//! reader drops one whose harness process is gone. Claude Code's own list adds names and states,
//! and any session of its that is not registered.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::store::write_atomic;

const AGENTS_WITHIN: Duration = Duration::from_secs(3);
const TTY_WITHIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// The id a card's `session` field holds, so the session picks up what is sent to it.
    pub owner: String,
    /// The harness process: the MCP server's parent.
    pub pid: u32,
    /// The MCP server that wrote this, so only it removes what it wrote.
    #[serde(default)]
    pub server: u32,
    pub client: String,
    pub cwd: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: String,
    /// Its id now, from Claude Code's list: `/clear` changes it, and `owner` stays.
    #[serde(default, skip_serializing)]
    pub current: String,
    /// Epoch ms the session started its current state; set by harnesses that report it (pi).
    #[serde(default)]
    pub since: i64,
}

impl Session {
    /// The name to show: the session's own, else its directory.
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            self.dir_name()
        } else {
            &self.name
        }
    }

    pub fn dir_name(&self) -> &str {
        Path::new(&self.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&self.cwd)
    }

    pub(crate) fn is_claude(&self) -> bool {
        self.client.contains("claude")
    }
}

fn folder(dir: &Path) -> PathBuf {
    dir.join("sessions")
}

/// One file per harness process: two processes can share an owner id, as a pi started from a
/// Claude session's shell inherits its id.
fn file(dir: &Path, pid: u32) -> PathBuf {
    folder(dir).join(format!("{pid}.json"))
}

/// A name written beside the registry file: the harness may rename itself after its MCP server
/// registered, and `register` must not overwrite it.
fn name_file(dir: &Path, pid: u32) -> PathBuf {
    folder(dir).join(format!("{pid}.name"))
}

/// Serialises writers of the registry: `register`, `unregister` and `set_state` each read and
/// write a file under it. Released when the handle drops.
fn lock(folder: &Path) -> std::io::Result<std::fs::File> {
    let f = std::fs::File::create(folder.join(".lock"))?;
    f.lock()?;
    Ok(f)
}

/// Registers `session`; returns the file to `unregister` when it ends.
pub fn register(dir: &Path, session: &Session) -> Result<PathBuf, String> {
    let path = file(dir, session.pid);
    std::fs::create_dir_all(folder(dir)).map_err(|e| e.to_string())?;
    // Without the lock the server still registers: it only guards against a racing `set_state`.
    let _lock = lock(&folder(dir));
    let text = serde_json::to_string_pretty(session).map_err(|e| e.to_string())?;
    write_atomic(&path, &text).map_err(|e| e.0)?;
    Ok(path)
}

/// Names the session beside its registry file. An empty name clears it. Works before the
/// session registers: the file waits for the server.
pub fn set_name(dir: &Path, pid: u32, name: &str) -> Result<(), String> {
    let path = name_file(dir, pid);
    let name = name.trim();
    if name.is_empty() {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    std::fs::create_dir_all(folder(dir)).map_err(|e| e.to_string())?;
    write_atomic(&path, name).map_err(|e| e.0)
}

/// Records that the harness `pid` is `working` or `idle`. `since` moves only when the state does,
/// so a harness that repeats itself keeps its first time.
pub fn set_state(dir: &Path, pid: u32, state: &str, now: i64) -> Result<(), String> {
    if !matches!(state, "working" | "idle") {
        return Err("state must be working or idle".into());
    }
    let path = file(dir, pid);
    let none = || format!("no session registered for pid {pid}");
    let _lock = match lock(&folder(dir)) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(none()),
        Err(e) => return Err(e.to_string()),
    };
    let mut session = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Session>(&t).ok())
        .ok_or_else(none)?;
    if session.state != state {
        session.state = state.into();
        session.since = now;
    }
    let text = serde_json::to_string_pretty(&session).map_err(|e| e.to_string())?;
    write_atomic(&path, &text).map_err(|e| e.0)
}

/// Removes `path` unless a newer server has written over it since: a restarted server can
/// register before the old one exits.
pub fn unregister(path: &Path, server: u32) {
    let _lock = path.parent().and_then(|f| lock(f).ok());
    let mine = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Session>(&t).ok())
        .is_some_and(|s| s.server == server);
    if mine {
        let _ = std::fs::remove_file(path);
    }
}

fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Every registered session whose harness still runs; the others' files are removed.
pub fn registered(dir: &Path) -> Vec<Session> {
    let Ok(entries) = std::fs::read_dir(folder(dir)) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let session = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Session>(&t).ok());
        match session {
            Some(mut s) if alive(s.pid) => {
                if s.name.is_empty() {
                    s.name = std::fs::read_to_string(name_file(dir, s.pid))
                        .map(|n| n.trim().to_string())
                        .unwrap_or_default();
                }
                list.push(s);
            }
            _ => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(folder(dir)) {
        for path in entries.flatten().map(|e| e.path()) {
            if path.extension().is_none_or(|x| x != "name") {
                continue;
            }
            if let Some(pid) = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse().ok()) {
                if !alive(pid) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    list
}

/// A row of `claude agents --json`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Agent {
    #[serde(default)]
    pub pid: u32,
    /// The session's id now; `/clear` changes it.
    #[serde(default, rename = "sessionId")]
    pub session_id: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub name: String,
    /// A background session's progress.
    #[serde(default)]
    pub state: String,
    /// All an interactive session reports.
    #[serde(default)]
    pub status: String,
}

fn state_label(a: &Agent) -> String {
    let state = if a.state.is_empty() {
        &a.status
    } else {
        &a.state
    };
    match state.as_str() {
        "done" => "idle".into(),
        "busy" => "working".into(),
        other => other.replace('_', " "),
    }
}

/// Claude Code's own list gives names and states. A registered Claude session missing from a list
/// that could be read is a headless run (`claude -p`), which nobody can talk to: it is left out.
/// A session on the list with no registration, whose MCP server is older than the registry, joins
/// under its current id, which its harness side matches.
pub fn merge(list: Vec<Session>, agents: Option<&[Agent]>) -> Vec<Session> {
    merge_keeping(list, agents, |_| false)
}

/// `merge`, but a registered Claude session missing from the list stays, with no state, when
/// `keep` says so.
fn merge_keeping(
    mut list: Vec<Session>,
    agents: Option<&[Agent]>,
    keep: impl Fn(&Session) -> bool,
) -> Vec<Session> {
    if let Some(agents) = agents {
        list.retain_mut(|s| {
            if !s.is_claude() {
                return true;
            }
            let Some(a) = agents.iter().find(|a| a.pid == s.pid) else {
                s.state.clear();
                return keep(s);
            };
            if !a.name.is_empty() {
                s.name = a.name.clone();
            }
            s.state = state_label(a);
            s.current = a.session_id.clone();
            true
        });
        for a in agents {
            if a.session_id.is_empty() || list.iter().any(|s| s.pid == a.pid) {
                continue;
            }
            list.push(Session {
                owner: a.session_id.clone(),
                pid: a.pid,
                client: "claude-code".into(),
                cwd: a.cwd.clone(),
                name: a.name.clone(),
                state: state_label(a),
                current: a.session_id.clone(),
                ..Session::default()
            });
        }
    }
    list.sort_by_key(|s| s.label().to_lowercase());
    list
}

/// What `command` prints, or None if it fails or takes longer than `limit`. The deck's list waits
/// on this, and a hung command must not keep the cards from showing.
fn output_within(mut command: Command, limit: Duration) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(limit) {
        Ok(out) => child.wait().ok()?.success().then_some(out),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

fn claude_agents() -> Option<Vec<Agent>> {
    let mut command = Command::new("claude");
    command.args(["agents", "--json"]);
    serde_json::from_slice(&output_within(command, AGENTS_WITHIN)?).ok()
}

/// The sessions a prompt can reach now.
pub fn running(dir: &Path) -> Vec<Session> {
    merge(registered(dir), claude_agents().as_deref())
}

/// The sessions the activity screen shows: `running`, plus a registered Claude session that
/// Claude's list leaves out while its process has a terminal. That is an interactive session
/// the list missed; a headless run has none and stays hidden.
pub fn active(dir: &Path) -> Vec<Session> {
    merge_keeping(registered(dir), claude_agents().as_deref(), |s| {
        has_tty(s.pid)
    })
}

fn has_tty(pid: u32) -> bool {
    let mut command = Command::new("ps");
    command.args(["-o", "tty=", "-p", &pid.to_string()]);
    output_within(command, TTY_WITHIN).is_some_and(|out| {
        let tty = String::from_utf8_lossy(&out);
        !matches!(tty.trim(), "" | "?" | "??")
    })
}

/// The session `query` names: its owner id, its name, or the only one whose name or directory
/// contains it.
pub fn resolve<'a>(list: &'a [Session], query: &str) -> Result<&'a Session, String> {
    let q = query.trim().to_lowercase();
    if let Some(s) = list.iter().find(|s| s.owner == query.trim()) {
        return Ok(s);
    }
    let named: Vec<&Session> = list
        .iter()
        .filter(|s| s.label().to_lowercase() == q)
        .collect();
    let found = if named.is_empty() {
        list.iter().filter(|s| matches(s, &q)).collect()
    } else {
        named
    };
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("no running session matches {query}")),
        many => Err(format!(
            "{query} matches {}; name one by its id",
            many.iter()
                .map(|s| format!("{} ({})", s.label(), s.owner))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// `query`, already lower case, is in the session's name or directory.
pub fn matches(s: &Session, query: &str) -> bool {
    s.label().to_lowercase().contains(query) || s.dir_name().to_lowercase().contains(query)
}

const TARGET: &str = ".prompt-target";

/// The session the last prompt went to.
pub fn last_target(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(TARGET)).ok()?;
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

pub fn save_target(dir: &Path, owner: &str) {
    let _ = std::fs::create_dir_all(dir);
    let _ = write_atomic(&dir.join(TARGET), owner);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn a_command_that_hangs_or_fails_gives_nothing() {
        let limit = Duration::from_secs(5);
        assert_eq!(output_within(sh("echo hi"), limit), Some(b"hi\n".to_vec()));
        assert_eq!(output_within(sh("exit 3"), limit), None);
        let start = std::time::Instant::now();
        assert_eq!(
            output_within(sh("exec sleep 30"), Duration::from_millis(100)),
            None
        );
        assert!(start.elapsed() < limit, "{:?}", start.elapsed());
    }

    fn dir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("decisions-sessions-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn session(owner: &str, pid: u32, client: &str, cwd: &str) -> Session {
        Session {
            owner: owner.into(),
            pid,
            client: client.into(),
            cwd: cwd.into(),
            ..Session::default()
        }
    }

    #[test]
    fn a_registered_session_is_listed_while_its_harness_runs() {
        let d = dir("alive");
        let me = session("a/b", std::process::id(), "pi", "/x/dotfiles");
        register(&d, &me).unwrap();
        assert_eq!(registered(&d), vec![me]);
    }

    #[test]
    fn two_harnesses_sharing_an_owner_id_each_keep_their_row() {
        let d = dir("shared");
        let first = session("same", std::process::id(), "claude-code", "/x");
        let second = session("same", std::os::unix::process::parent_id(), "pi", "/x");
        register(&d, &first).unwrap();
        let path = register(&d, &second).unwrap();
        assert_eq!(registered(&d).len(), 2);
        unregister(&path, second.server);
        assert_eq!(registered(&d), vec![first]);
    }

    #[test]
    fn a_server_leaves_the_file_of_the_newer_server_that_replaced_it() {
        let d = dir("restart");
        let mut old = session("o", std::process::id(), "pi", "/x");
        old.server = 111;
        let path = register(&d, &old).unwrap();
        let mut new = old.clone();
        new.server = 222;
        register(&d, &new).unwrap();
        unregister(&path, 111);
        assert_eq!(registered(&d), vec![new]);
        unregister(&path, 222);
        assert!(registered(&d).is_empty());
    }

    #[test]
    fn a_dead_harness_drops_the_session_and_its_file() {
        let d = dir("dead");
        let path = register(&d, &session("gone", 4_000_000, "pi", "/x")).unwrap();
        assert!(registered(&d).is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn set_state_rewrites_only_state_and_since() {
        let d = dir("set-state");
        let mut me = session("o", std::process::id(), "pi", "/x/dotfiles");
        me.server = 77;
        me.name = "the system".into();
        register(&d, &me).unwrap();
        set_state(&d, me.pid, "working", 1000).unwrap();
        let want = Session {
            state: "working".into(),
            since: 1000,
            ..me.clone()
        };
        assert_eq!(registered(&d), vec![want.clone()]);
        set_state(&d, me.pid, "working", 5000).unwrap();
        assert_eq!(registered(&d), vec![want], "the same state keeps its since");
        set_state(&d, me.pid, "idle", 9000).unwrap();
        let got = registered(&d);
        assert_eq!((got[0].state.as_str(), got[0].since), ("idle", 9000));
        assert_eq!(got[0].server, 77);
        let path = file(&d, me.pid);
        unregister(&path, 77);
        assert!(!path.exists(), "unregister still recognises its server");
    }

    #[test]
    fn set_state_follows_the_registry_it_is_serialised_with() {
        let d = dir("set-state-race");
        let mut a = session("o", std::process::id(), "pi", "/x");
        a.server = 1;
        let path = register(&d, &a).unwrap();
        unregister(&path, 1);
        assert_eq!(
            set_state(&d, a.pid, "idle", 1),
            Err(format!("no session registered for pid {}", a.pid))
        );
        assert!(!path.exists(), "a removed session is not written back");
        register(&d, &a).unwrap();
        let mut b = a.clone();
        b.server = 2;
        register(&d, &b).unwrap();
        set_state(&d, b.pid, "working", 5).unwrap();
        let got = registered(&d);
        assert_eq!((got[0].server, got[0].state.as_str()), (2, "working"));
        assert_eq!(
            set_state(&dir("set-state-none"), 1, "idle", 1),
            Err("no session registered for pid 1".into())
        );
    }

    #[test]
    fn set_state_refuses_unknown_pid_and_state() {
        let d = dir("set-state-refuse");
        let me = session("o", std::process::id(), "pi", "/x");
        register(&d, &me).unwrap();
        assert_eq!(
            set_state(&d, me.pid, "sleeping", 1),
            Err("state must be working or idle".into())
        );
        assert_eq!(
            set_state(&d, 4_000_001, "idle", 1),
            Err("no session registered for pid 4000001".into())
        );
        assert_eq!(registered(&d), vec![me]);
    }

    #[test]
    fn a_session_name_survives_registration_and_is_cleared() {
        let d = dir("set-name");
        let me = session("o", std::process::id(), "pi", "/x/dotfiles");
        register(&d, &me).unwrap();
        set_name(&d, me.pid, "  main  ").unwrap();
        assert_eq!(registered(&d)[0].name, "main");
        register(&d, &me).unwrap();
        assert_eq!(registered(&d)[0].name, "main", "register keeps the sidecar");
        set_name(&d, me.pid, "").unwrap();
        assert_eq!(registered(&d)[0].name, "");
    }

    #[test]
    fn a_name_written_before_registration_applies() {
        let d = dir("set-name-early");
        let me = session("o", std::process::id(), "pi", "/x/dotfiles");
        set_name(&d, me.pid, "main").unwrap();
        register(&d, &me).unwrap();
        assert_eq!(registered(&d)[0].name, "main");
    }

    #[test]
    fn merge_keeps_a_pi_sessions_state() {
        let mut pi = session("p", 12, "pi", "/x/backend");
        pi.state = "working".into();
        pi.since = 4200;
        let agents = [Agent {
            pid: 10,
            ..Agent::default()
        }];
        for got in [
            merge(vec![pi.clone()], Some(&agents)),
            merge(vec![pi.clone()], None),
        ] {
            assert_eq!((got[0].state.as_str(), got[0].since), ("working", 4200));
        }
    }

    #[test]
    fn claude_names_and_states_are_merged_and_headless_runs_hidden() {
        let list = vec![
            session("c1", 10, "claude-code", "/x/dotfiles"),
            session("c2", 11, "claude-code", "/x/headless"),
            session("p1", 12, "pi", "/x/backend"),
        ];
        let agents = [Agent {
            pid: 10,
            name: "the system".into(),
            state: "done".into(),
            ..Agent::default()
        }];
        let got = merge(list, Some(&agents));
        let rows: Vec<_> = got.iter().map(|s| (s.label(), s.state.as_str())).collect();
        assert_eq!(rows, [("backend", ""), ("the system", "idle")]);
    }

    #[test]
    fn the_activity_list_keeps_a_missing_claude_session_with_a_terminal() {
        let mut interactive = session("c2", 11, "claude-code", "/x/interactive");
        interactive.state = "working".into();
        let list = vec![
            session("c1", 10, "claude-code", "/x/dotfiles"),
            interactive,
            session("c3", 12, "claude-code", "/x/headless"),
        ];
        let agents = [Agent {
            pid: 10,
            status: "idle".into(),
            ..Agent::default()
        }];
        let got = merge_keeping(list.clone(), Some(&agents), |s| s.pid == 11);
        let rows: Vec<_> = got.iter().map(|s| (s.label(), s.state.as_str())).collect();
        assert_eq!(rows, [("dotfiles", "idle"), ("interactive", "")]);
        assert_eq!(
            merge(list, Some(&agents)).len(),
            1,
            "the prompt line hides it"
        );
    }

    #[test]
    fn a_process_that_is_gone_has_no_terminal() {
        assert!(!has_tty(4_000_002));
    }

    #[test]
    fn a_claude_session_with_no_registration_joins_under_its_current_id() {
        let agents: Vec<Agent> = serde_json::from_str(
            r#"[{"pid":72044,"id":"bf391880","cwd":"/x/projects","kind":"background",
                 "sessionId":"now-id","name":"the system","status":"busy","state":"working"},
                {"pid":9,"name":"no id yet"}]"#,
        )
        .unwrap();
        let got = merge(Vec::new(), Some(&agents));
        assert_eq!(got.len(), 1);
        assert_eq!(
            (
                got[0].owner.as_str(),
                got[0].label(),
                got[0].client.as_str(),
                got[0].dir_name(),
                got[0].state.as_str()
            ),
            ("now-id", "the system", "claude-code", "projects", "working")
        );
    }

    #[test]
    fn a_registered_session_keeps_its_owner_and_is_not_listed_twice() {
        let list = vec![session("started-as", 10, "claude-code", "/x/dotfiles")];
        let agents = [Agent {
            pid: 10,
            session_id: "after-clear".into(),
            ..Agent::default()
        }];
        let got = merge(list, Some(&agents));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].owner, "started-as");
    }

    #[test]
    fn an_interactive_session_has_only_a_status() {
        let state = |status: &str, state: &str| {
            state_label(&Agent {
                status: status.into(),
                state: state.into(),
                ..Agent::default()
            })
        };
        assert_eq!(state("busy", ""), "working");
        assert_eq!(state("idle", ""), "idle");
        assert_eq!(state("busy", "done"), "idle", "a background state wins");
        assert_eq!(state("busy", "needs_input"), "needs input");
    }

    #[test]
    fn without_claudes_list_every_session_stays() {
        let list = vec![session("c1", 10, "claude-code", "/x/dotfiles")];
        assert_eq!(merge(list, None).len(), 1);
    }

    #[test]
    fn resolve_takes_an_owner_a_name_or_one_match() {
        let mut a = session("o1", 1, "pi", "/x/dotfiles");
        a.name = "the system".into();
        let b = session("o2", 2, "pi", "/x/backend");
        let c = session("o3", 3, "pi", "/x/backend-2");
        let list = [a, b, c];
        assert_eq!(resolve(&list, "o2").unwrap().owner, "o2");
        assert_eq!(resolve(&list, "The System").unwrap().owner, "o1");
        assert_eq!(resolve(&list, "dotf").unwrap().owner, "o1");
        assert_eq!(resolve(&list, "backend").unwrap().owner, "o2");
        assert!(resolve(&list, "back").unwrap_err().contains("matches"));
        assert!(resolve(&list, "nope").unwrap_err().contains("no running"));
    }

    #[test]
    fn two_sessions_with_the_same_name_are_never_guessed_between() {
        let list = [
            session("o1", 1, "pi", "/x/dotfiles"),
            session("o2", 2, "pi", "/y/dotfiles"),
        ];
        let err = resolve(&list, "dotfiles").unwrap_err();
        assert!(err.contains("o1") && err.contains("o2"), "{err}");
        assert_eq!(resolve(&list, "o2").unwrap().owner, "o2");
    }

    #[test]
    fn the_last_target_survives_between_decks() {
        let d = dir("target");
        assert_eq!(last_target(&d), None);
        save_target(&d, "o1");
        assert_eq!(last_target(&d).as_deref(), Some("o1"));
    }
}
