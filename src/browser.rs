use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Sender};

use serde_json::Value;

use crate::event::AppEvent;
use crate::external::{find_in_path, spawn_open};
use crate::status::{OpenReport, Phase};

/// Encodes `path` as a `file://` URL, escaping spaces, `%`, `#`, and `?`.
pub fn file_url(path: &Path) -> String {
    let mut out = String::from("file://");
    for ch in path.to_string_lossy().chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            _ => out.push(ch),
        }
    }
    out
}

/// Returns true when `path` has an `.html` or `.htm` extension (case-insensitive).
pub fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// Abstracts running `terminal-browser` (or the `--terminal-browser` command) for testing.
pub trait Run {
    fn run(&mut self, args: &[String]) -> Result<String, String>;
}

/// Runs the real `terminal-browser` executable, or the one given in its place.
pub struct TbRun {
    pub exe: PathBuf,
}

impl Run for TbRun {
    fn run(&mut self, args: &[String]) -> Result<String, String> {
        let out = Command::new(&self.exe)
            .args(args)
            .env_remove("TERM_PROGRAM")
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let line = stderr.lines().next().unwrap_or("").trim().to_string();
            return Err(if line.is_empty() {
                format!("exit {}", out.status)
            } else {
                line
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Tracks one `terminal-browser` tab per state tab and dispatches `open` / `follow`.
pub struct Controller<R: Run> {
    run: R,
    tabs: HashMap<Option<String>, (String, u64)>,
}

impl<R: Run> Controller<R> {
    pub fn new(run: R) -> Self {
        Self {
            run,
            tabs: HashMap::new(),
        }
    }

    /// Opens `url` in the browser tab associated with `tab`, creating one if
    /// needed. Returns false, doing nothing, when no browser is running.
    pub fn open(&mut self, tab: Option<String>, url: &str) -> Result<bool, String> {
        let Some((key, ids)) = self.ls()? else {
            return Ok(false);
        };
        let existing = self
            .tabs
            .get(&tab)
            .filter(|(k, id)| *k == key && ids.contains(id))
            .map(|(_, id)| *id);

        let result = if let Some(id) = existing {
            let id_str = id.to_string();
            self.run
                .run(&str_args(&[
                    "action",
                    "--browser",
                    &key,
                    "--tab",
                    &id_str,
                    "--follow",
                    "--",
                    "goto",
                    url,
                ]))
                .map(|_| ())
        } else {
            self.run
                .run(&str_args(&["action", "--browser", &key, "--", "open", url]))
                .map(|reply| {
                    if let Some(id) = parse_opened_tab(&reply) {
                        self.tabs.insert(tab, (key.clone(), id));
                    }
                })
        };

        let _ = self
            .run
            .run(&str_args(&["action", "--browser", &key, "done"]));
        result.map(|()| true)
    }

    /// Brings the remembered browser tab for `tab` forward, or discards it if gone.
    pub fn follow(&mut self, tab: Option<String>) {
        let Some((saved_key, saved_id)) = self.tabs.get(&tab).cloned() else {
            return;
        };
        let Ok(Some((key, ids))) = self.ls() else {
            return;
        };
        if key == saved_key && ids.contains(&saved_id) {
            let id_str = saved_id.to_string();
            let _ = self.run.run(&str_args(&[
                "action",
                "--browser",
                &key,
                "--tab",
                &id_str,
                "--follow",
                "--",
                "get",
                "url",
            ]));
            let _ = self
                .run
                .run(&str_args(&["action", "--browser", &key, "done"]));
        } else {
            self.tabs.remove(&tab);
        }
    }

    /// The first running browser's key and tab ids; `None` when none runs.
    fn ls(&mut self) -> Result<Option<(String, Vec<u64>)>, String> {
        let raw = self.run.run(&str_args(&["ls", "--all", "--json"]))?;
        let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let Some(browser) = v
            .get("browsers")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        else {
            return Ok(None);
        };
        let key = browser
            .get("key")
            .and_then(Value::as_str)
            .ok_or_else(|| String::from("browser without key"))?
            .to_string();
        let ids = browser
            .get("tabs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.get("id").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Some((key, ids)))
    }
}

fn str_args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn parse_opened_tab(reply: &str) -> Option<u64> {
    serde_json::from_str::<Value>(reply)
        .ok()
        .and_then(|v| v.get("openedTab").and_then(Value::as_u64))
}

/// Commands sent to the background `browser` thread.
pub enum BrowserCmd {
    /// Show `path` (as `url`); `id` is the open request's, `None` for a key.
    Open {
        tab: Option<String>,
        path: PathBuf,
        url: String,
        id: Option<u64>,
    },
    Follow {
        tab: Option<String>,
    },
}

/// The executable for `cmd`: a path when it has a `/`, else looked up on `PATH`.
pub fn resolve_exe(cmd: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if cmd.contains('/') {
        let p = PathBuf::from(cmd);
        return p.is_file().then_some(p);
    }
    find_in_path(cmd, path_var)
}

/// Hands `path` to `open` because no browser runs.
fn open_instead(path: &Path, id: Option<u64>) -> OpenReport {
    match spawn_open(path) {
        Ok(()) => OpenReport::new(id, Phase::External),
        Err(e) => OpenReport::failed(id, e),
    }
}

/// Spawns the `browser` worker thread and returns its command sender.
/// `cmd` is called in place of `terminal-browser`; every open is answered
/// with an `AppEvent::Opened`.
pub fn start(
    path_var: Option<OsString>,
    cmd: String,
    events: Sender<AppEvent>,
) -> Sender<BrowserCmd> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name(String::from("browser"))
        .spawn(move || {
            // Without the program no browser can be running.
            let mut ctrl =
                resolve_exe(&cmd, path_var.as_deref()).map(|exe| Controller::new(TbRun { exe }));
            while let Ok(c) = rx.recv() {
                match c {
                    BrowserCmd::Open { tab, path, url, id } => {
                        let report = match ctrl.as_mut().map(|c| c.open(tab, &url)) {
                            Some(Ok(true)) => OpenReport::new(id, Phase::Browsed),
                            Some(Ok(false)) | None => open_instead(&path, id),
                            Some(Err(e)) => OpenReport::failed(id, e),
                        };
                        let _ = events.send(AppEvent::Opened(report));
                    }
                    BrowserCmd::Follow { tab } => {
                        if let Some(c) = ctrl.as_mut() {
                            c.follow(tab);
                        }
                    }
                }
            }
        });
    tx
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::path::Path;

    use super::*;

    struct Fake {
        calls: Vec<Vec<String>>,
        replies: VecDeque<Result<String, String>>,
    }

    impl Fake {
        fn new(replies: impl IntoIterator<Item = Result<&'static str, &'static str>>) -> Self {
            Self {
                calls: Vec::new(),
                replies: replies
                    .into_iter()
                    .map(|r| r.map(str::to_string).map_err(str::to_string))
                    .collect(),
            }
        }
    }

    impl Run for Fake {
        fn run(&mut self, args: &[String]) -> Result<String, String> {
            self.calls.push(args.to_vec());
            self.replies
                .pop_front()
                .expect("unexpected call in Fake::run")
        }
    }

    const LS: &str =
        r#"{"self":null,"browsers":[{"key":"9-1","tabs":[{"id":2,"url":"a","active":true}]}]}"#;
    const LS_WITH_5: &str = r#"{"self":null,"browsers":[{"key":"9-1","tabs":[{"id":2,"url":"a","active":true},{"id":5,"url":"file:///x.html","active":true}]}]}"#;

    #[test]
    fn first_open_creates_a_tab_and_remembers_it() {
        let fake = Fake::new([Ok(LS), Ok(r#"{"openedTab":5}"#), Ok("{}")]);
        let mut ctrl = Controller::new(fake);
        assert!(ctrl.open(None, "file:///x.html").unwrap());
        assert_eq!(
            ctrl.run.calls,
            vec![
                vec!["ls", "--all", "--json"],
                vec!["action", "--browser", "9-1", "--", "open", "file:///x.html"],
                vec!["action", "--browser", "9-1", "done"],
            ]
        );
    }

    #[test]
    fn second_open_reuses_the_tab_with_follow() {
        let fake = Fake::new([
            Ok(LS),
            Ok(r#"{"openedTab":5}"#),
            Ok("{}"),
            Ok(LS_WITH_5),
            Ok("{}"),
            Ok("{}"),
        ]);
        let mut ctrl = Controller::new(fake);
        ctrl.open(None, "file:///x.html").unwrap();
        ctrl.run.calls.clear();
        ctrl.open(None, "https://e").unwrap();
        assert_eq!(
            ctrl.run.calls,
            vec![
                vec!["ls", "--all", "--json"],
                vec![
                    "action",
                    "--browser",
                    "9-1",
                    "--tab",
                    "5",
                    "--follow",
                    "--",
                    "goto",
                    "https://e"
                ],
                vec!["action", "--browser", "9-1", "done"],
            ]
        );
    }

    #[test]
    fn a_closed_tab_is_made_again() {
        let fake = Fake::new([
            Ok(LS),
            Ok(r#"{"openedTab":5}"#),
            Ok("{}"),
            Ok(LS),
            Ok(r#"{"openedTab":6}"#),
            Ok("{}"),
        ]);
        let mut ctrl = Controller::new(fake);
        ctrl.open(None, "file:///x.html").unwrap();
        ctrl.run.calls.clear();
        ctrl.open(None, "https://e").unwrap();
        assert_eq!(
            ctrl.run.calls[1],
            vec!["action", "--browser", "9-1", "--", "open", "https://e"]
        );
    }

    #[test]
    fn tabs_are_per_state_tab() {
        let fake = Fake::new([
            Ok(LS),
            Ok(r#"{"openedTab":5}"#),
            Ok("{}"),
            Ok(LS_WITH_5),
            Ok(r#"{"openedTab":6}"#),
            Ok("{}"),
        ]);
        let mut ctrl = Controller::new(fake);
        ctrl.open(Some("1".into()), "file:///a.html").unwrap();
        ctrl.open(Some("2".into()), "file:///b.html").unwrap();
        assert_eq!(
            ctrl.run.calls[1],
            vec!["action", "--browser", "9-1", "--", "open", "file:///a.html"]
        );
        assert_eq!(
            ctrl.run.calls[4],
            vec!["action", "--browser", "9-1", "--", "open", "file:///b.html"]
        );
    }

    #[test]
    fn follow_brings_the_tab_forward_or_does_nothing() {
        let fake = Fake::new([
            Ok(LS),
            Ok(r#"{"openedTab":5}"#),
            Ok("{}"),
            Ok(LS_WITH_5),
            Ok("{}"),
            Ok("{}"),
        ]);
        let mut ctrl = Controller::new(fake);
        ctrl.follow(Some("1".into()));
        assert!(ctrl.run.calls.is_empty());

        ctrl.open(Some("1".into()), "file:///x.html").unwrap();
        ctrl.run.calls.clear();
        ctrl.follow(Some("1".into()));
        assert_eq!(
            ctrl.run.calls,
            vec![
                vec!["ls", "--all", "--json"],
                vec![
                    "action",
                    "--browser",
                    "9-1",
                    "--tab",
                    "5",
                    "--follow",
                    "--",
                    "get",
                    "url"
                ],
                vec!["action", "--browser", "9-1", "done"],
            ]
        );
    }

    #[test]
    fn no_browser_opens_nothing() {
        let fake = Fake::new([Ok(r#"{"browsers":[]}"#)]);
        let mut ctrl = Controller::new(fake);
        assert!(!ctrl.open(None, "file:///x.html").unwrap());
        assert_eq!(ctrl.run.calls.len(), 1);
    }

    #[test]
    fn ls_error_is_an_error() {
        let fake = Fake::new([Err("Ghostty is not running")]);
        let mut ctrl = Controller::new(fake);
        assert_eq!(
            ctrl.open(None, "file:///x.html").unwrap_err(),
            "Ghostty is not running"
        );
    }

    #[test]
    fn resolves_a_path_or_a_name() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("tb-wrapper");
        std::fs::write(&exe, "").unwrap();
        std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let pv = Some(d.path().as_os_str());
        assert_eq!(resolve_exe("tb-wrapper", pv), Some(exe.clone()));
        assert_eq!(resolve_exe(exe.to_str().unwrap(), None), Some(exe));
        assert_eq!(resolve_exe("terminal-browser", pv), None);
        assert_eq!(resolve_exe("/no/such/tb", pv), None);
    }

    #[test]
    fn file_urls() {
        assert_eq!(
            file_url(Path::new("/a b/c#1.html")),
            "file:///a%20b/c%231.html"
        );
    }

    #[test]
    fn goto_error_still_calls_done_and_returns_err() {
        let fake = Fake::new([
            Ok(LS),
            Ok(r#"{"openedTab":5}"#),
            Ok("{}"),
            Ok(LS_WITH_5),
            Err("tab loading"),
            Ok("{}"),
        ]);
        let mut ctrl = Controller::new(fake);
        ctrl.open(None, "file:///x.html").unwrap();
        ctrl.run.calls.clear();
        let err = ctrl.open(None, "https://e").unwrap_err();
        assert_eq!(err, "tab loading");
        assert_eq!(
            ctrl.run.calls.last().unwrap(),
            &vec!["action", "--browser", "9-1", "done"]
        );
    }
}
