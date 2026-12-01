//! Display state: the shown file, per-tab positions and keys.
//!
//! `App` never touches the terminal. It is driven by events and answers with
//! `Action`s for the main loop to carry out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use image::DynamicImage;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::text::Line;

use crate::highlight::{Highlighter, HlCache};
use crate::kind::FileKind;
use crate::loader::{Content, Loaded};
use crate::state::{How, OpenRequest, Target, parse_state, resolve_target};
use crate::status::OpenReport;
use crate::text_doc::TextDoc;
use crate::view::{DocRows, text_width};
use crate::wrap::{Rows, Scroll, clamp, scroll_bottom, scroll_down, scroll_up};

/// The longest a load may block to color the lines on screen.
const CATCH_UP: Duration = Duration::from_millis(100);

/// How long a message stays when no key is pressed.
pub const MESSAGE_TTL: Duration = Duration::from_secs(3);

/// The body area (the whole pane; there is no header line, issue #1).
#[derive(Clone, Copy)]
pub struct Viewport {
    pub width: u16,
    pub height: u16,
}

pub enum Body {
    Text { doc: TextDoc, hl: HlCache },
    Table(Vec<Line<'static>>),
    Image(DynamicImage),
    Info { label: String, size: u64 },
    Missing,
}

pub struct Shown {
    pub path: PathBuf,
    pub kind: FileKind,
    pub body: Body,
    pub scroll: Scroll,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    None,
    Load {
        path: PathBuf,
        generation: u64,
    },
    /// Open `path`: `alt` is `O`; `id` is the open request's, `None` for a key.
    Open {
        path: PathBuf,
        kind: Option<FileKind>,
        alt: bool,
        id: Option<u64>,
    },
    /// An open that ended before reaching a tool.
    Report(OpenReport),
    Quit,
}

/// What one tab remembers.
#[derive(Default)]
struct TabState {
    /// The position of every file seen in this tab.
    scrolls: HashMap<PathBuf, Scroll>,
}

/// A load that has been requested and not yet arrived.
struct Pending {
    path: PathBuf,
    tab: Option<String>,
    /// Where to start once loaded; `None` for a reload (keep the position).
    pos: Option<Scroll>,
}

enum Move {
    Down(usize),
    Up(usize),
    Top,
    Bottom,
    Clamp,
}

fn run_move(r: &impl Rows, height: usize, s: Scroll, mv: Move) -> Scroll {
    match mv {
        Move::Down(n) => scroll_down(s, n, r, height),
        Move::Up(n) => scroll_up(s, n, r),
        Move::Top => Scroll::default(),
        Move::Bottom => scroll_bottom(r, height),
        Move::Clamp => clamp(s, r, height),
    }
}

/// Applies `mv` using the row counts of `body`. Bodies that do not scroll
/// keep the position they have.
fn move_scroll(body: &Body, vp: Viewport, s: Scroll, mv: Move) -> Scroll {
    let height = vp.height as usize;
    match body {
        Body::Text { doc, .. } => {
            let width = text_width(vp.width, doc.lines.len());
            run_move(&DocRows { doc, width }, height, s, mv)
        }
        Body::Table(lines) => run_move(&vec![1usize; lines.len()], height, s, mv),
        _ => s,
    }
}

pub struct App {
    hl: Highlighter,
    shown: Option<Shown>,
    /// The tab `shown` belongs to.
    shown_tab: Option<String>,
    /// The tab of the latest state file.
    tab: Option<String>,
    tabs: HashMap<Option<String>, TabState>,
    pending: Option<Pending>,
    /// A file the state names that does not exist (yet), with its tab;
    /// watched so that it shows up once created.
    missing: Option<(PathBuf, Option<String>)>,
    generation: u64,
    /// A message and when it was set.
    message: Option<(String, Instant)>,
    /// The previous key was `g`.
    g_pressed: bool,
    /// The id of the latest open request seen; it is not carried out again.
    open_seen: Option<u64>,
    /// An open request waiting for its file to load.
    open_wait: Option<(PathBuf, OpenRequest)>,
}

impl App {
    pub fn new(hl: Highlighter) -> Self {
        Self {
            hl,
            shown: None,
            shown_tab: None,
            tab: None,
            tabs: HashMap::new(),
            pending: None,
            missing: None,
            generation: 0,
            message: None,
            g_pressed: false,
            open_seen: None,
            open_wait: None,
        }
    }

    pub fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    pub fn tab(&self) -> Option<String> {
        self.tab.clone()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_ref().map(|(m, _)| m.as_str())
    }

    pub fn set_message(&mut self, m: Option<String>) {
        self.message = m.map(|m| (m, Instant::now()));
    }

    /// Drops a message shown for `MESSAGE_TTL` by `now`. Returns true when
    /// one was dropped (the screen needs drawing).
    pub fn expire_message(&mut self, now: Instant) -> bool {
        let old = matches!(&self.message, Some((_, at)) if now.duration_since(*at) >= MESSAGE_TTL);
        if old {
            self.message = None;
        }
        old
    }

    /// The file to watch: the one being loaded, else the one shown, else
    /// the one named but missing.
    pub fn watched_file(&self) -> Option<&Path> {
        match (&self.pending, &self.shown, &self.missing) {
            (Some(p), _, _) => Some(&p.path),
            (None, Some(s), _) => Some(&s.path),
            (None, None, Some((m, _))) => Some(m),
            (None, None, None) => None,
        }
    }

    /// Writes the shown file's position into the tab it belongs to.
    fn remember(&mut self) {
        let Some(s) = &self.shown else { return };
        let tab = self.tabs.entry(self.shown_tab.clone()).or_default();
        tab.scrolls.insert(s.path.clone(), s.scroll);
    }

    fn request_load(&mut self, path: PathBuf, tab: Option<String>, pos: Option<Scroll>) -> Action {
        self.generation += 1;
        self.missing = None;
        self.pending = Some(Pending {
            path: path.clone(),
            tab,
            pos,
        });
        Action::Load {
            path,
            generation: self.generation,
        }
    }

    /// The state file as found at start: its open request counts as done,
    /// so starting again does not open anything.
    pub fn on_first_state_bytes(&mut self, bytes: &[u8]) -> Vec<Action> {
        if let Some(open) = parse_state(bytes).and_then(|s| s.open) {
            self.open_seen = Some(open.id);
        }
        self.on_state_bytes(bytes)
    }

    pub fn on_state_bytes(&mut self, bytes: &[u8]) -> Vec<Action> {
        let Some(state) = parse_state(bytes) else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        let request = state.open.filter(|o| Some(o.id) != self.open_seen);
        if let Some(o) = &state.open {
            self.open_seen = Some(o.id);
        }
        self.tab = state.tab;
        let target = resolve_target(state.file.as_deref());
        let missing = target == Target::Missing;
        // A folder without README: the display keeps another file.
        let keep = target == Target::Keep;
        let file_action = match target {
            Target::Keep => Action::None,
            Target::Missing => {
                self.remember();
                self.shown = None;
                self.pending = None;
                self.missing = state.file.map(|f| (f, self.tab.clone()));
                // Drops a load that is still on its way.
                self.generation += 1;
                Action::None
            }
            Target::Show(p) => {
                // The (tab, path) the display is, or is about to be, showing.
                let current = match (&self.pending, &self.shown) {
                    (Some(pending), _) => Some((&pending.tab, pending.path.as_path())),
                    (None, Some(s)) => Some((&self.shown_tab, s.path.as_path())),
                    (None, None) => None,
                };
                if current == Some((&self.tab, p.as_path())) {
                    Action::None
                } else {
                    self.remember();
                    let tab = self.tab.clone();
                    self.load_in_tab(p, tab)
                }
            }
        };
        // The display moved away from the file a request is waiting for (a
        // new tab reloading the same file keeps it waiting).
        let same_file = matches!(
            (&file_action, &self.open_wait),
            (Action::Load { path, .. }, Some((w, _))) if path == w
        );
        if (missing || (file_action != Action::None && !same_file) || request.is_some())
            && let Some((_, o)) = self.open_wait.take()
        {
            actions.push(Action::Report(OpenReport::failed(Some(o.id), "superseded")));
        }
        if file_action != Action::None {
            actions.push(file_action);
        }
        if let Some(o) = request {
            actions.push(if missing {
                Action::Report(OpenReport::failed(Some(o.id), "no such file"))
            } else if keep {
                Action::Report(OpenReport::failed(Some(o.id), "nothing to open"))
            } else if let Some(p) = &self.pending {
                self.open_wait = Some((p.path.clone(), o));
                Action::None
            } else {
                self.open_shown(o.how == How::Viewer, Some(o.id))
            });
        }
        actions.retain(|a| *a != Action::None);
        actions
    }

    /// The open request whose file has now loaded, if any. Call after
    /// `on_loaded`.
    pub fn take_open(&mut self) -> Option<Action> {
        if self.pending.is_some() {
            return None;
        }
        let (path, o) = self.open_wait.take()?;
        Some(match &self.shown {
            Some(s) if s.path == path => self.open_shown(o.how == How::Viewer, Some(o.id)),
            _ => Action::Report(OpenReport::failed(Some(o.id), "superseded")),
        })
    }

    /// Loads `path` for `tab`, starting where that tab last left it.
    fn load_in_tab(&mut self, path: PathBuf, tab: Option<String>) -> Action {
        let pos = self
            .tabs
            .get(&tab)
            .and_then(|t| t.scrolls.get(&path))
            .copied()
            .unwrap_or_default();
        self.request_load(path, tab, Some(pos))
    }

    /// Returns true when the display changed.
    pub fn on_loaded(&mut self, l: Loaded, vp: Viewport) -> bool {
        if l.generation != self.generation {
            return false;
        }
        let Some(pending) = self.pending.take() else {
            return false;
        };
        let start = pending.pos.unwrap_or_else(|| match &self.shown {
            Some(s) if s.path == l.path => s.scroll,
            _ => Scroll::default(),
        });
        let mut body = match l.content {
            Content::Text { doc, plain } => {
                let hl = HlCache::new(&self.hl, &doc, plain);
                Body::Text { doc, hl }
            }
            Content::Table(lines) => Body::Table(lines),
            Content::Image(img) => Body::Image(img),
            Content::Info { label, size } => Body::Info { label, size },
            Content::Missing => Body::Missing,
        };
        let scroll = move_scroll(&body, vp, start, Move::Clamp);
        // Color what is on screen before the first draw; the rest follows in
        // `tick_highlight`. Rows wrap, so lines on screen are at most `height`.
        if let Body::Text { doc, hl } = &mut body {
            hl.advance_to(&self.hl, doc, scroll.line + vp.height as usize, CATCH_UP);
        }
        self.shown = Some(Shown {
            path: l.path,
            kind: l.kind,
            body,
            scroll,
        });
        self.shown_tab = pending.tab;
        true
    }

    /// The file `path` changed on disk.
    pub fn on_fs_change(&mut self, path: &Path) -> Vec<Action> {
        let mut actions = Vec::new();
        let file_action = if let Some(p) = &self.pending {
            // A load is on its way; reload only that file, keeping where it
            // is meant to start.
            if p.path == path {
                let (path, tab, pos) = (p.path.clone(), p.tab.clone(), p.pos);
                self.request_load(path, tab, pos)
            } else {
                Action::None
            }
        } else {
            match (&self.shown, &self.missing) {
                (Some(s), _) if s.path == path => {
                    let (path, tab) = (s.path.clone(), self.shown_tab.clone());
                    self.request_load(path, tab, None)
                }
                // The named file appeared: show it as the state asked.
                (None, Some((m, tab))) if m == path => {
                    let (path, tab) = (m.clone(), tab.clone());
                    self.load_in_tab(path, tab)
                }
                _ => Action::None,
            }
        };
        if file_action != Action::None {
            actions.push(file_action);
        }
        actions
    }

    pub fn on_key(&mut self, key: KeyEvent, vp: Viewport) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        self.message = None;
        let g_before = std::mem::take(&mut self.g_pressed);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let half = ((vp.height / 2) as usize).max(1);
        if ctrl {
            return match key.code {
                KeyCode::Char('d') => self.scroll(vp, Move::Down(half)),
                KeyCode::Char('u') => self.scroll(vp, Move::Up(half)),
                KeyCode::Char('c') => Action::Quit,
                _ => Action::None,
            };
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            return Action::None;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.scroll(vp, Move::Down(1)),
            KeyCode::Char('k') | KeyCode::Up => self.scroll(vp, Move::Up(1)),
            KeyCode::Char('g') => {
                if g_before {
                    self.scroll(vp, Move::Top)
                } else {
                    self.g_pressed = true;
                    Action::None
                }
            }
            KeyCode::Char('G') => self.scroll(vp, Move::Bottom),
            KeyCode::Char('o') | KeyCode::Enter => self.open_shown(false, None),
            KeyCode::Char('O') => self.open_shown(true, None),
            KeyCode::Char('q') => Action::Quit,
            _ => Action::None,
        }
    }

    fn scroll(&mut self, vp: Viewport, mv: Move) -> Action {
        if let Some(s) = &mut self.shown {
            s.scroll = move_scroll(&s.body, vp, s.scroll, mv);
        }
        Action::None
    }

    /// Opens the shown file. A key with nothing shown does nothing; a
    /// request (`id`) is always answered.
    fn open_shown(&self, alt: bool, id: Option<u64>) -> Action {
        match &self.shown {
            // An unreadable file also loads as `Missing`; only a gone one is refused.
            Some(Shown {
                body: Body::Missing,
                path,
                ..
            }) if !path.exists() => Action::Report(OpenReport::failed(id, "no such file")),
            Some(s) => Action::Open {
                path: s.path.clone(),
                kind: Some(s.kind),
                alt,
                id,
            },
            None if id.is_some() => Action::Report(OpenReport::failed(id, "no file")),
            None => Action::None,
        }
    }

    /// Highlights a little more of the shown text. Returns true while lines
    /// remain.
    pub fn tick_highlight(&mut self, budget: Duration) -> bool {
        match &mut self.shown {
            Some(Shown {
                body: Body::Text { doc, hl },
                ..
            }) => hl.advance(&self.hl, doc, budget),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_doc::SyntaxHint;
    use ratatui::crossterm::event::KeyEventState;
    use tempfile::TempDir;

    const VP: Viewport = Viewport {
        width: 80,
        height: 10,
    };

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn text_loaded(path: &Path, generation: u64, n_lines: usize) -> Loaded {
        let doc = TextDoc {
            lines: (0..n_lines).map(|i| format!("line {i}")).collect(),
            hint: SyntaxHint::Path(path.to_path_buf()),
        };
        Loaded {
            generation,
            path: path.to_path_buf(),
            kind: FileKind::Text,
            content: Content::Text { doc, plain: true },
        }
    }

    fn state(tab: Option<&str>, file: &Path) -> Vec<u8> {
        match tab {
            Some(t) => serde_json::to_vec(&serde_json::json!({ "tab": t, "file": file })),
            None => serde_json::to_vec(&serde_json::json!({ "file": file })),
        }
        .unwrap()
    }

    fn files(n: usize) -> (TempDir, Vec<PathBuf>) {
        let d = tempfile::tempdir().unwrap();
        let paths = (0..n)
            .map(|i| {
                let p = d.path().join(format!("f{}.txt", i + 1));
                std::fs::write(&p, "x").unwrap();
                p
            })
            .collect();
        (d, paths)
    }

    fn new_app() -> App {
        App::new(Highlighter::new())
    }

    fn take_load(actions: Vec<Action>) -> (PathBuf, u64) {
        actions
            .into_iter()
            .find_map(|a| match a {
                Action::Load { path, generation } => Some((path, generation)),
                _ => None,
            })
            .expect("expected Load")
    }

    /// Sends the state, expects a `Load`, and answers it with `n` lines.
    fn show(app: &mut App, tab: Option<&str>, file: &Path, n: usize) {
        let (path, generation) = take_load(app.on_state_bytes(&state(tab, file)));
        assert_eq!(path, file);
        assert!(app.on_loaded(text_loaded(&path, generation, n), VP));
    }

    fn line(app: &App) -> usize {
        app.shown().unwrap().scroll.line
    }

    fn press(app: &mut App, keys: &[char]) {
        for &c in keys {
            app.on_key(key(c), VP);
        }
    }

    #[test]
    fn broken_state_changes_nothing() {
        let mut a = new_app();
        assert!(a.on_state_bytes(b"{\"fi").is_empty());
        assert!(a.shown().is_none());
        assert!(a.watched_file().is_none());
    }

    #[test]
    fn a_leftover_session_key_still_shows_the_file() {
        let (_d, f) = files(1);
        let mut a = new_app();
        let bytes = serde_json::to_vec(&serde_json::json!({
            "tab": "1", "file": f[0], "session": "/tmp/s.jsonl"
        }))
        .unwrap();
        let (path, _) = take_load(a.on_state_bytes(&bytes));
        assert_eq!(path, f[0]);
    }

    #[test]
    fn load_then_scroll_and_gg() {
        let (_d, f) = files(1);
        let mut a = new_app();
        show(&mut a, None, &f[0], 100);
        assert_eq!(line(&a), 0);
        press(&mut a, &['j', 'j', 'j']);
        assert_eq!(line(&a), 3);
        // g followed by another key is cancelled and the key counts as usual.
        press(&mut a, &['g', 'j']);
        assert_eq!(line(&a), 4);
        press(&mut a, &['g', 'g']);
        assert_eq!(line(&a), 0);
        press(&mut a, &['G']);
        assert_eq!(line(&a), 90);
        // ctrl-u / ctrl-d move half the height (5), arrows move one line.
        a.on_key(ctrl('u'), VP);
        assert_eq!(line(&a), 85);
        a.on_key(ctrl('d'), VP);
        assert_eq!(line(&a), 90);
        a.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), VP);
        assert_eq!(line(&a), 89);
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), VP);
        assert_eq!(line(&a), 90);
        // Key releases are ignored.
        let release = KeyEvent {
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
            ..key('k')
        };
        a.on_key(release, VP);
        assert_eq!(line(&a), 90);
    }

    #[test]
    fn q_and_ctrl_c_quit() {
        let mut a = new_app();
        a.set_message(Some("hello".into()));
        assert_eq!(a.on_key(key('x'), VP), Action::None);
        assert_eq!(a.message(), None);
        assert_eq!(a.on_key(key('q'), VP), Action::Quit);
        assert_eq!(a.on_key(ctrl('c'), VP), Action::Quit);
    }

    #[test]
    fn message_expires_after_ttl() {
        let mut a = new_app();
        a.set_message(Some("fx not found".into()));
        let now = Instant::now();
        assert!(!a.expire_message(now));
        assert_eq!(a.message(), Some("fx not found"));
        assert!(a.expire_message(now + MESSAGE_TTL));
        assert_eq!(a.message(), None);
        assert!(!a.expire_message(now + MESSAGE_TTL));
    }

    #[test]
    fn tab_memory() {
        let (_d, f) = files(2);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        a.on_key(ctrl('d'), VP);
        press(&mut a, &['j'; 15]);
        assert_eq!(line(&a), 20);
        show(&mut a, Some("2"), &f[1], 100);
        assert_eq!(line(&a), 0);
        show(&mut a, Some("1"), &f[0], 100);
        assert_eq!(line(&a), 20);
    }

    #[test]
    fn same_tab_new_file_starts_at_top() {
        let (_d, f) = files(2);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        press(&mut a, &['j'; 20]);
        assert_eq!(line(&a), 20);
        show(&mut a, Some("1"), &f[1], 100);
        assert_eq!(line(&a), 0);
    }

    #[test]
    fn same_tab_returning_file_restores_position() {
        let (_d, f) = files(2);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        press(&mut a, &['j'; 20]);
        show(&mut a, Some("1"), &f[1], 100);
        press(&mut a, &['j'; 5]);
        assert_eq!(line(&a), 5);
        show(&mut a, Some("1"), &f[0], 100);
        assert_eq!(line(&a), 20);
        show(&mut a, Some("1"), &f[1], 100);
        assert_eq!(line(&a), 5);
    }

    #[test]
    fn positions_are_per_tab() {
        let (_d, f) = files(1);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        press(&mut a, &['j'; 20]);
        assert_eq!(line(&a), 20);
        // The same file in another tab starts at the top.
        show(&mut a, Some("2"), &f[0], 100);
        assert_eq!(line(&a), 0);
        // Same tab, same file: nothing to load.
        assert!(a.on_state_bytes(&state(Some("2"), &f[0])).is_empty());
    }

    #[test]
    fn keep_on_tab_change_does_not_move_the_shown_file_to_the_new_tab() {
        let (_d, f) = files(1);
        let empty = tempfile::tempdir().unwrap();
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        press(&mut a, &['j'; 20]);
        assert_eq!(line(&a), 20);
        // A folder without README keeps f1 on screen, but the tab moves on.
        assert!(a.on_state_bytes(&state(Some("2"), empty.path())).is_empty());
        assert_eq!(a.shown().unwrap().path, f[0]);
        // f1 from tab 2 is a new view: it loads and starts at the top.
        show(&mut a, Some("2"), &f[0], 100);
        assert_eq!(line(&a), 0);
        press(&mut a, &['j'; 3]);
        // Tab 1 still remembers its own position.
        show(&mut a, Some("1"), &f[0], 100);
        assert_eq!(line(&a), 20);
        show(&mut a, Some("2"), &f[0], 100);
        assert_eq!(line(&a), 3);
    }

    #[test]
    fn stale_generation_is_dropped() {
        let (_d, f) = files(2);
        let mut a = new_app();
        let (_, g1) = take_load(a.on_state_bytes(&state(Some("1"), &f[0])));
        let (_, g2) = take_load(a.on_state_bytes(&state(Some("1"), &f[1])));
        assert_eq!(g2, g1 + 1);
        assert_eq!(a.watched_file(), Some(f[1].as_path()));
        assert!(!a.on_loaded(text_loaded(&f[0], g1, 10), VP));
        assert!(a.shown().is_none());
        assert!(a.on_loaded(text_loaded(&f[1], g2, 10), VP));
        assert_eq!(a.shown().unwrap().path, f[1]);
    }

    #[test]
    fn reload_keeps_and_clamps_scroll() {
        let (_d, f) = files(1);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        press(&mut a, &['j'; 50]);
        assert_eq!(line(&a), 50);
        let (path, generation) = take_load(a.on_fs_change(&f[0]));
        assert_eq!(path, f[0]);
        // The old display stays while loading.
        assert_eq!(line(&a), 50);
        assert!(a.on_loaded(text_loaded(&path, generation, 20), VP));
        assert_eq!(line(&a), 10);

        let (_d, f) = files(1);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        press(&mut a, &['j'; 50]);
        let (path, generation) = take_load(a.on_fs_change(&f[0]));
        assert!(a.on_loaded(text_loaded(&path, generation, 100), VP));
        assert_eq!(line(&a), 50);
    }

    #[test]
    fn reload_colors_the_visible_lines_at_once() {
        let (_d, f) = files(1);
        let colored = |path: &Path, generation| {
            let mut l = text_loaded(path, generation, 2000);
            if let Content::Text { plain, .. } = &mut l.content {
                *plain = false;
            }
            l
        };
        let visible = |a: &App| {
            let Some(Shown {
                body: Body::Text { hl, .. },
                scroll,
                ..
            }) = a.shown()
            else {
                panic!("expected text");
            };
            (scroll.line..scroll.line + VP.height as usize).all(|i| hl.line(i).is_some())
        };
        let mut a = new_app();
        let (path, generation) = take_load(a.on_state_bytes(&state(Some("1"), &f[0])));
        assert!(a.on_loaded(colored(&path, generation), VP));
        for _ in 0..200 {
            a.on_key(ctrl('d'), VP);
        }
        assert_eq!(line(&a), 1000);
        let (path, generation) = take_load(a.on_fs_change(&f[0]));
        assert!(a.on_loaded(colored(&path, generation), VP));
        assert_eq!(line(&a), 1000);
        assert!(
            visible(&a),
            "visible lines are highlighted right after the reload"
        );
    }

    #[test]
    fn vanish_and_return() {
        let (_d, f) = files(1);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 10);
        let (_, generation) = take_load(a.on_fs_change(&f[0]));
        let missing = Loaded {
            generation,
            path: f[0].clone(),
            kind: FileKind::Other,
            content: Content::Missing,
        };
        assert!(a.on_loaded(missing, VP));
        assert!(matches!(a.shown().unwrap().body, Body::Missing));
        assert_eq!(a.watched_file(), Some(f[0].as_path()));
        // It comes back: a change event loads it again.
        let (path, generation) = take_load(a.on_fs_change(&f[0]));
        assert!(a.on_loaded(text_loaded(&path, generation, 10), VP));
        assert!(matches!(a.shown().unwrap().body, Body::Text { .. }));
        // Other paths are none of its business.
        assert!(a.on_fs_change(Path::new("/other")).is_empty());
    }

    #[test]
    fn missing_file_in_state_shows_nothing() {
        let (_d, f) = files(1);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 10);
        let bytes = serde_json::to_vec(&serde_json::json!({"file": "/no/such"})).unwrap();
        assert!(a.on_state_bytes(&bytes).is_empty());
        assert!(a.shown().is_none());
        // Still watched, so it shows up once it is created.
        assert_eq!(a.watched_file(), Some(Path::new("/no/such")));
        // A state without a file has nothing to watch.
        assert!(a.on_state_bytes(b"{}").is_empty());
        assert!(a.watched_file().is_none());
    }

    #[test]
    fn file_created_later_is_shown() {
        let (d, f) = files(1);
        let later = d.path().join("later.txt");
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 100);
        press(&mut a, &['j'; 7]);
        show(&mut a, Some("2"), &f[0], 100);
        // Tab 1 now points at a file that does not exist yet.
        assert!(a.on_state_bytes(&state(Some("1"), &later)).is_empty());
        assert!(a.shown().is_none());
        assert_eq!(a.watched_file(), Some(later.as_path()));
        assert!(a.on_fs_change(&f[0]).is_empty());
        std::fs::write(&later, "x").unwrap();
        let (path, generation) = take_load(a.on_fs_change(&later));
        assert_eq!(path, later);
        assert!(a.on_loaded(text_loaded(&path, generation, 100), VP));
        assert_eq!(a.shown().unwrap().path, later);
        assert_eq!(line(&a), 0);
        // It belongs to tab 1: going back to f1 there restores its position.
        show(&mut a, Some("1"), &f[0], 100);
        assert_eq!(line(&a), 7);
    }

    #[test]
    fn dir_without_readme_keeps_current() {
        let (_d, f) = files(1);
        let empty = tempfile::tempdir().unwrap();
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 10);
        assert!(a.on_state_bytes(&state(Some("1"), empty.path())).is_empty());
        assert_eq!(a.shown().unwrap().path, f[0]);
    }

    #[test]
    fn open_actions() {
        let (_d, f) = files(1);
        let mut a = new_app();
        assert_eq!(a.on_key(key('o'), VP), Action::None);
        show(&mut a, Some("1"), &f[0], 10);
        let open = |alt| Action::Open {
            path: f[0].clone(),
            kind: Some(FileKind::Text),
            alt,
            id: None,
        };
        assert_eq!(a.on_key(key('o'), VP), open(false));
        assert_eq!(
            a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), VP),
            open(false)
        );
        assert_eq!(a.on_key(key('O'), VP), open(true));
        assert_eq!(a.on_key(key('I'), VP), Action::None);
    }

    #[test]
    fn zero_sized_viewport_does_not_panic() {
        let (_d, f) = files(1);
        let zero = Viewport {
            width: 0,
            height: 0,
        };
        let mut a = new_app();
        let (path, generation) = take_load(a.on_state_bytes(&state(Some("1"), &f[0])));
        assert!(a.on_loaded(text_loaded(&path, generation, 100), zero));
        for k in [key('j'), ctrl('d'), key('G'), key('g'), key('g')] {
            a.on_key(k, zero);
        }
        a.on_key(key('G'), VP);
        assert_eq!(line(&a), 90);
    }

    fn open_state(file: &Path, how: &str, id: u64) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "tab": "1", "file": file, "open": { "how": how, "id": id }
        }))
        .unwrap()
    }

    fn opened(path: &Path, alt: bool, id: u64) -> Action {
        Action::Open {
            path: path.to_path_buf(),
            kind: Some(FileKind::Text),
            alt,
            id: Some(id),
        }
    }

    fn failed(id: u64, m: &str) -> Action {
        Action::Report(OpenReport::failed(Some(id), m))
    }

    #[test]
    fn open_request_loads_then_opens_once() {
        let (_d, f) = files(2);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 10);
        // Another file: it loads first, and opens once loaded.
        let (path, generation) = take_load(a.on_state_bytes(&open_state(&f[1], "viewer", 3)));
        assert_eq!(path, f[1]);
        assert_eq!(a.take_open(), None);
        assert!(a.on_loaded(text_loaded(&path, generation, 10), VP));
        assert_eq!(a.take_open(), Some(opened(&f[1], true, 3)));
        assert_eq!(a.take_open(), None);
        // The same id again (a rewrite, a resync) does nothing.
        assert!(a.on_state_bytes(&open_state(&f[1], "viewer", 3)).is_empty());
        // A new id on the shown file opens at once.
        assert_eq!(
            a.on_state_bytes(&open_state(&f[1], "editor", 4)),
            vec![opened(&f[1], false, 4)]
        );
        // A write without `open` only shows, and does not forget the id.
        show(&mut a, Some("1"), &f[0], 10);
        assert!(a.on_state_bytes(&open_state(&f[0], "editor", 4)).is_empty());
    }

    #[test]
    fn open_request_present_at_start_is_done() {
        let (_d, f) = files(1);
        let mut a = new_app();
        let (path, generation) = take_load(a.on_first_state_bytes(&open_state(&f[0], "editor", 7)));
        assert!(a.on_loaded(text_loaded(&path, generation, 10), VP));
        assert_eq!(a.take_open(), None);
        assert!(a.on_state_bytes(&open_state(&f[0], "editor", 7)).is_empty());
        assert_eq!(
            a.on_state_bytes(&open_state(&f[0], "editor", 8)),
            vec![opened(&f[0], false, 8)]
        );
    }

    #[test]
    fn open_request_for_a_missing_file_fails() {
        let mut a = new_app();
        let actions = a.on_state_bytes(&open_state(Path::new("/no/such"), "editor", 1));
        assert_eq!(actions, vec![failed(1, "no such file")]);
        // A folder without README keeps another file on screen: not opened.
        let (_d, f) = files(1);
        let empty = tempfile::tempdir().unwrap();
        show(&mut a, Some("1"), &f[0], 10);
        let actions = a.on_state_bytes(&open_state(empty.path(), "editor", 2));
        assert_eq!(actions, vec![failed(2, "nothing to open")]);
    }

    #[test]
    fn a_waiting_request_is_superseded() {
        let (_d, f) = files(2);
        let mut a = new_app();
        let (_, g1) = take_load(a.on_state_bytes(&open_state(&f[0], "editor", 1)));
        // The display moves on before f1 arrives.
        let actions = a.on_state_bytes(&state(Some("1"), &f[1]));
        assert_eq!(actions[0], failed(1, "superseded"));
        let (path, g2) = take_load(actions);
        assert!(!a.on_loaded(text_loaded(&f[0], g1, 10), VP));
        assert!(a.on_loaded(text_loaded(&path, g2, 10), VP));
        assert_eq!(a.take_open(), None);
        // A newer request replaces a waiting one.
        let (_, _) = take_load(a.on_state_bytes(&open_state(&f[0], "editor", 2)));
        let actions = a.on_state_bytes(&open_state(&f[0], "viewer", 3));
        assert_eq!(actions, vec![failed(2, "superseded")]);
        // Another tab reloading the same file keeps request 3 waiting.
        let bytes = serde_json::to_vec(&serde_json::json!({"tab": "2", "file": f[0]})).unwrap();
        let (path, generation) = take_load(a.on_state_bytes(&bytes));
        assert!(a.on_loaded(text_loaded(&path, generation, 10), VP));
        assert_eq!(a.take_open(), Some(opened(&f[0], true, 3)));
    }

    #[test]
    fn opening_a_vanished_file_fails() {
        let (_d, f) = files(1);
        let mut a = new_app();
        show(&mut a, Some("1"), &f[0], 10);
        let (_, generation) = take_load(a.on_fs_change(&f[0]));
        let missing = Loaded {
            generation,
            path: f[0].clone(),
            kind: FileKind::Other,
            content: Content::Missing,
        };
        assert!(a.on_loaded(missing, VP));
        // Still there (unreadable, say): it is opened.
        assert!(matches!(a.on_key(key('o'), VP), Action::Open { .. }));
        std::fs::remove_file(&f[0]).unwrap();
        assert_eq!(
            a.on_key(key('o'), VP),
            Action::Report(OpenReport::failed(None, "no such file"))
        );
        assert_eq!(
            a.on_state_bytes(&open_state(&f[0], "editor", 5)),
            vec![failed(5, "no such file")]
        );
    }
}
