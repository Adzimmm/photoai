//! Adzim panel (AdzimKraf fork-only, not upstream): a chat with Adzim, the AI that edits what this app has open.
//! The same file is in PhotoAI, VectorAI and AudioAI (internal names FotoKraf, VektorKraf, SuaraKraf); it needs only
//! egui and serde_json, and keeps its own state, so each app calls one function per frame:
//! `adzim_panel::show(ctx, "FotoKraf")`. Its layout follows PremiereAI's Adzim panel: the mark, the name and the
//! status with the brain switch on top; the conversation; the composer (references, "+", model, effort, send).
//!
//! The panel has no AI in it. The brain (`Resources/adzim/kraf_otak.py`, started here the first time the panel opens,
//! ending with the app) asks Claude Code or Codex, which edit the document through the app's own MCP server over its
//! control channel (the launcher starts the app with that channel and its token). They talk through files in
//! `~/Library/Application Support/<App>/adzim/`:
//! - `inbox/<id>.json`  the panel's messages {"id", "text", "files", "t"} (written whole, then renamed in)
//! - `state.json`       the brain's {"lines": [{"who": "me"|"adzim"|"note", "text", "files"?, "id"?}], "busy", "status",
//!   "outcome"?: {"id", "kind": "done"|"failed"|"question"|"stopped", "secs"}}, how the last answer ended (`runs.rs`)
//! - `settings.json`    {"brain": "claude"|"chatgpt", "model": {brain: id}, "effort": {brain: level}}, by the panel
//! - `models.json`      the brain's catalog {brain: [{"id", "label", "efforts": [..]}]}, for the pickers
//! - `stop`, `clear`    present once: stop the answer being made / start a new conversation
//!
//! The robot button at the bottom right, or ⌘⇧A, opens and closes it.
//!
//! AiClient (`"client": true` in the build's `adzim/build.json`, the build given to clients, mostly on Windows): Claude
//! only (each client signs in to their own Claude account from the panel), its own data folder (`ADZIM_DIR` from its launcher), and new versions announced from the public release
//! repo's `latest.json` with a Download button.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Key, KeyboardShortcut, Layout, Margin, Modifiers, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Vec2, pos2, vec2,
};
use serde_json::{Value, json};

mod runs;

const BRAINS: [(&str, &str); 2] = [("claude", "Claude"), ("chatgpt", "ChatGPT")];
const POLL_SECS: f32 = 0.4;
const INPUT_MAX_LINES: usize = 6;
const MAX_FILES: usize = 10;
/// The robot button: its size, and its middle from the window's bottom right corner.
const ROBOT: f32 = 34.0;
const ROBOT_AT: Vec2 = vec2(-31.0, -51.0);
/// The sound switch on the robot's edge: its middle from the robot's, and the square that takes its clicks.
const SOUND_AT: Vec2 = vec2(-15.0, -15.0);
const SOUND_HIT: f32 = 22.0;
/// The robot and its sound switch, up from the window's bottom: the panel stays above them.
const ROBOT_H: f32 = 78.0;

/// Claude Code's model aliases and effort levels (Codex's come from the brain's `models.json`).
const CLAUDE_MODELS: [(&str, &str); 4] = [("fable", "Fable 5.2"), ("opus", "Opus 5.6"), ("sonnet", "Sonnet 5.6"), ("haiku", "Haiku 5.5")];
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The colours, from the app's own theme plus Adzim's blue (the robot button's).
#[derive(Clone, Copy)]
struct Tokens {
    accent: Color32,
    accent_hover: Color32,
    text: Color32,
    text_dim: Color32,
    text_faint: Color32,
    well: Color32,
    field_bg: Color32,
    panel: Color32,
    border: Color32,
    hover: Color32,
    separator: Color32,
}

impl Tokens {
    fn of(v: &egui::Visuals) -> Self {
        let text = v.text_color();
        Self {
            accent: Color32::from_rgb(0x2f, 0x7b, 0xf5),
            accent_hover: Color32::from_rgb(0x5a, 0x9b, 0xff),
            text,
            text_dim: v.weak_text_color(),
            text_faint: v.weak_text_color().gamma_multiply(0.7),
            well: v.widgets.inactive.weak_bg_fill,
            field_bg: v.extreme_bg_color,
            panel: v.panel_fill,
            border: v.widgets.noninteractive.bg_stroke.color,
            hover: v.widgets.hovered.weak_bg_fill,
            separator: v.widgets.noninteractive.bg_stroke.color,
        }
    }
}

fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

struct Line {
    who: String,
    text: String,
    files: Vec<String>,
}

#[derive(Clone)]
struct ModelOpt {
    id: String,
    label: String,
    efforts: Vec<String>,
}

struct Panel {
    app: &'static str,
    dir: PathBuf,
    open: bool,
    input: String,
    files: Vec<String>,
    lines: Vec<Line>,
    pending: Vec<(String, String, Vec<String>)>,
    busy: bool,
    status: String,
    brain: String,
    model: BTreeMap<String, String>,
    effort: BTreeMap<String, String>,
    catalog: BTreeMap<String, Vec<ModelOpt>>,
    catalog_mtime: Option<SystemTime>,
    state_mtime: Option<SystemTime>,
    last_poll: Option<Instant>,
    child: Option<std::process::Child>,
    started: Option<Instant>,
    note: String,
    picked: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    menu_open: bool,
    composer_h: f32,
    input_focused: bool,
    /// The chat box takes the keys when it is next drawn: the panel opened, or a click in it left them with nothing,
    /// and what is typed next would run the app's shortcuts.
    want_input: bool,
    /// The chat box had the keys when the pointer was last pressed: the sound switch gives them back.
    keys_at_press: bool,
    /// The panel was open in the last frame.
    was_open: bool,
    /// A client build's update check: the answer on its way, the newer release found, and when it was asked.
    release_rx: Option<std::sync::mpsc::Receiver<Option<Release>>>,
    release: Option<Release>,
    release_checked: Option<Instant>,
    release_dismissed: bool,
    /// Update now: the installer being downloaded, then run once the app has closed.
    install: Option<InstallState>,
    /// The app was asked to close for the update (once).
    closing: bool,
    /// Each brain's login on this computer, from the brain's `login.json` {brain: {"state", "detail"}}: "in", "out",
    /// "waiting", "error" ("" = not known yet), and what it says. (Its "url" is not for the panel: opened from here,
    /// Claude's page gives a code to copy instead of signing in.)
    logins: BTreeMap<String, (String, String)>,
    /// The brain the login screen is for now (one not signed in, the one signing in first), and its state.
    login_for: String,
    login_state: String,
    login_detail: String,
    login_mtime: Option<SystemTime>,
    /// ChatGPT was just signed in to; taken by [`chatgpt_signed_in`].
    signed_in: bool,
    /// Undo or Redo pressed in the empty chat box, for the document; taken by [`take_undo`].
    undo: Option<&'static str>,
    /// Each brain's plan usage (the header's ring), from the brain's `usage.json`; the details card is open; Refresh
    /// was pressed (until the brain writes the usage again).
    usage: BTreeMap<String, Usage>,
    usage_mtime: Option<SystemTime>,
    usage_open: bool,
    usage_refreshing: bool,
    /// The timer of the editor's messages and the sound at their end, and how the brain says the last answer ended.
    alerts: crate::agent_alert::Alerts,
    outcome: Option<Value>,
    /// The brain is missing, did not start, or ended in the middle of an answer: the run under way has failed.
    brain_failed: bool,
}

/// A newer client release from `latest.json`: {"version", "url", "notes", "installer", "sha256", "size"}.
#[derive(Clone)]
struct Release {
    version: String,
    url: String,
    notes: String,
    /// The installer itself (Update now), its SHA-256 and size in bytes.
    installer: String,
    sha256: String,
    size: u64,
}

/// This build's `adzim/build.json` (make_app.sh, or build-client-part.ps1 on Windows).
#[derive(Clone, Default)]
struct Build {
    version: String,
    pai_version: String,
    client: bool,
    app_name: String,
    update_url: String,
}

/// A file of this build's Adzim folder: `<app>\adzim\<name>` beside the exe (Windows), or the Mac bundle's
/// `Contents/Resources/adzim/<name>`.
fn resource(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let mac = dir.parent().map(|c| c.join("Resources/adzim").join(name));
    std::iter::once(dir.join("adzim").join(name)).chain(mac).find(|f| f.is_file())
}

/// This build's build.json, read once (none in a build run from the repo).
fn read_build() -> Option<Build> {
    static B: std::sync::OnceLock<Option<Build>> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        let v = read_json(&resource("build.json")?)?;
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Some(Build { version: s("version"), pai_version: s("pai_version"), client: v["client"].as_bool().unwrap_or(false), app_name: s("app_name"), update_url: s("update_url") })
    })
    .clone()
}

/// An AiClient build (for clients: both brains, picked for each message; updates are downloads).
fn is_client() -> bool {
    read_build().is_some_and(|b| b.client)
}

/// The brains this build offers (a client build picks one for each message: no switch).
fn brains() -> &'static [(&'static str, &'static str)] {
    &BRAINS
}

/// The brains the panel signs in to itself (no terminal, through `login.json`): Claude Code and Codex, in every build.
fn login_brains() -> &'static [&'static str] {
    &["claude", "chatgpt"]
}

/// A brain's name, and the company whose page its sign-in opens.
fn login_names(brain: &str) -> (&'static str, &'static str) {
    if brain == "claude" { ("Claude", "Anthropic") } else { ("ChatGPT", "OpenAI") }
}

/// The assistant's name on screen: "Bots" in a client build, "Adzim" in the owner's own app.
fn bot_name() -> &'static str {
    if is_client() { "Bots" } else { "Agent" }
}

/// "1.10" > "1.9": dotted numbers compared part by part.
fn newer_version(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parts(a) > parts(b)
}

/// Hides the console window of a program started from the app (Windows).
fn no_window(c: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// A client build: the release repo's latest.json (through curl, which Windows 10+ and macOS both have), newer than
/// this build?
fn check_release(b: &Build) -> Option<Release> {
    if b.update_url.is_empty() {
        return None;
    }
    let mut c = std::process::Command::new("curl");
    c.args(["-fsSL", "--max-time", "15", &b.update_url]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let out = no_window(&mut c).output().ok().filter(|o| o.status.success())?;
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    let version = v["version"].as_str()?.to_string();
    let mine = if b.pai_version.is_empty() { &b.version } else { &b.pai_version };
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    newer_version(&version, mine).then(|| Release {
        version,
        url: s("url"),
        notes: s("notes"),
        installer: s("installer"),
        sha256: s("sha256"),
        size: v["size"].as_u64().unwrap_or(0),
    })
}

/// Opens a web page in the default browser.
fn open_url(url: &str) {
    #[cfg(windows)]
    let mut c = std::process::Command::new("explorer.exe");
    #[cfg(not(windows))]
    let mut c = std::process::Command::new("/usr/bin/open");
    let _ = c.arg(url).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}

/// The app's name as the editor sees it: the client build's own ("VectorAI (Client)"), or the display name.
fn app_title(app: &str) -> String {
    read_build().map(|b| b.app_name).filter(|n| !n.is_empty()).unwrap_or_else(|| display(app).to_string())
}

/// The panel's shortcut as this platform writes it.
const SHORTCUT: &str = if cfg!(target_os = "macos") { "⌘⇧A" } else { "Ctrl+Shift+A" };

/// How often a client build asks for a newer release.
const RELEASE_EVERY_SECS: u64 = 6 * 3600;

/// The window's panel.
#[cfg(not(test))]
fn panel() -> &'static Mutex<Option<Panel>> {
    static PANEL: Mutex<Option<Panel>> = Mutex::new(None);
    &PANEL
}

/// Tests each run on a thread of their own: a panel one of them opens is not the others'.
#[cfg(test)]
fn panel() -> &'static Mutex<Option<Panel>> {
    thread_local!(static PANEL: &'static Mutex<Option<Panel>> = Box::leak(Box::default()));
    PANEL.with(|p| *p)
}

/// The name the editor sees: the apps were renamed, and the internal name (`app`) keeps their data folder.
fn display(app: &str) -> &str {
    match app {
        "FotoKraf" => "PhotoAI",
        "VektorKraf" => "VectorAI",
        "SuaraKraf" => "AudioAI",
        other => other,
    }
}

/// What the app edits, for the welcome ("this image").
fn what(app: &str) -> &'static str {
    match app {
        "FotoKraf" => "image",
        "VektorKraf" => "design",
        "SuaraKraf" => "audio",
        _ => "document",
    }
}

/// A few things to start from, on the welcome.
fn suggestions(app: &str) -> &'static [&'static str] {
    match app {
        "FotoKraf" => &["Remove the background", "Make it brighter", "Add a title", "Resize to 1080x1350"],
        "VektorKraf" => &["Make a simple logo", "Center everything", "Add a title", "Export as SVG"],
        "SuaraKraf" => &["Remove the silences", "Make it louder", "Fade in and out", "Clean up the voice"],
        _ => &[],
    }
}

pub(crate) fn data_dir(app: &str) -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("photoai-test-agent-{}", std::process::id())).join(app);
    }
    // the launcher's choice wins (a client build keeps its data in a folder of its own)
    if let Some(d) = std::env::var_os("ADZIM_DIR").map(PathBuf::from).filter(|d| d.is_absolute()) {
        return d;
    }
    if cfg!(windows) {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
        return base.join(app_title(app)).join("adzim");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support").join(app).join("adzim")
    } else {
        home.join(".config").join(app.to_lowercase()).join("adzim")
    }
}

fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

fn read_json(path: &std::path::Path) -> Option<Value> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok())
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn file_name(p: &str) -> String {
    std::path::Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().into_owned())
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>()) }
}

fn effort_label(e: &str) -> &str {
    match e {
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        other => other,
    }
}

/// `Contents/Resources/adzim/kraf_otak.py` beside the running app (Windows: `<app>\adzim\kraf_otak.py`), or
/// `ADZIM_OTAK` (a build run from the repo).
fn brain_script() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ADZIM_OTAK").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    resource("kraf_otak.py")
}

/// The Python that comes with the tools, in `tools`: nothing to download on a new computer.
fn own_python(tools: &std::path::Path) -> Option<PathBuf> {
    Some(tools.join("python").join("python.exe")).filter(|p| p.is_file())
}

/// The brain's script and its name: `agent_boot.py kraf_otak` when that file is beside it (it starts the newest brain this
/// computer has, or the one in the app), else `kraf_otak.py` itself.
fn brain_start(script: &std::path::Path) -> std::process::Command {
    let boot = script.with_file_name("agent_boot.py");
    if script.file_name().is_some_and(|n| n == "kraf_otak.py") && boot.is_file() {
        let mut c = brain_command(&boot);
        c.arg("kraf_otak");
        return c;
    }
    brain_command(script)
}

/// The command that runs one of the brain's scripts: python3 from the PATH the launcher set (Homebrew's first) on the Mac; on Windows the app's
/// own `tools`, or the folder AI Suite's apps share beside them: its Python, else its uv.exe (Python 3.12, downloaded by
/// uv the first time), or python from the PATH in a dev build.
fn brain_command(script: &std::path::Path) -> std::process::Command {
    if cfg!(windows) {
        let exe = std::env::current_exe().unwrap_or_default();
        let tools = exe.ancestors().skip(1).take(2).map(|d| d.join("tools")).find(|t| t.join("uv.exe").is_file());
        if let Some(python) = tools.as_deref().and_then(own_python) {
            let mut c = std::process::Command::new(python);
            c.args(["-I", "-B"]).arg(script);
            return c;
        }
        let uv = tools.map(|t| t.join("uv.exe"));
        if let Some(uv) = uv {
            let mut c = std::process::Command::new(uv);
            c.args(["run", "--quiet", "--no-project", "--python", "3.12", "--script"]).arg(script);
            return c;
        }
        let mut c = std::process::Command::new("python");
        c.args(["-I", "-B"]).arg(script); // -B: no cache files inside the app, which would break its signature
        return c;
    }
    let mut c = std::process::Command::new("python3");
    c.args(["-I", "-B"]).arg(script); // -B: no cache files inside the app, which would break its signature
    c
}

impl Panel {
    fn new(app: &'static str) -> Self {
        let dir = data_dir(app);
        let _ = std::fs::create_dir_all(dir.join("inbox"));
        let s = read_json(&dir.join("settings.json")).unwrap_or(Value::Null);
        let brain = s["brain"].as_str().filter(|b| brains().iter().any(|(id, _)| id == b)).unwrap_or(brains()[0].0).to_string();
        let map = |v: &Value| -> BTreeMap<String, String> {
            v.as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default()
        };
        let mut catalog = BTreeMap::new();
        catalog.insert(
            "claude".to_string(),
            CLAUDE_MODELS
                .iter()
                .map(|(id, l)| ModelOpt { id: (*id).into(), label: (*l).into(), efforts: CLAUDE_EFFORTS.iter().map(|e| (*e).to_string()).collect() })
                .collect(),
        );
        let mut p = Self {
            app,
            open: false,
            input: String::new(),
            files: Vec::new(),
            lines: Vec::new(),
            pending: Vec::new(),
            busy: false,
            status: String::new(),
            brain,
            model: map(&s["model"]),
            effort: map(&s["effort"]),
            catalog,
            catalog_mtime: None,
            state_mtime: None,
            last_poll: None,
            child: None,
            started: None,
            note: String::new(),
            picked: None,
            menu_open: false,
            composer_h: 0.0,
            input_focused: false,
            want_input: false,
            keys_at_press: false,
            was_open: false,
            release_rx: None,
            release: None,
            release_checked: None,
            release_dismissed: false,
            install: None,
            closing: false,
            logins: BTreeMap::new(),
            login_for: String::new(),
            login_state: String::new(),
            login_detail: String::new(),
            login_mtime: None,
            signed_in: false,
            undo: None,
            usage: BTreeMap::new(),
            usage_mtime: None,
            usage_open: false,
            usage_refreshing: false,
            alerts: crate::agent_alert::Alerts::load(&dir),
            outcome: None,
            brain_failed: false,
            dir,
        };
        p.poll(true);
        p
    }

    fn brain_label(&self) -> &'static str {
        BRAINS.iter().find(|(id, _)| *id == self.brain).map_or(brains()[0].1, |(_, l)| *l)
    }

    fn brain_running(&mut self) -> bool {
        matches!(self.child.as_mut().map(|c| c.try_wait()), Some(Ok(None)))
    }

    fn models(&self) -> Vec<ModelOpt> {
        self.catalog.get(&self.brain).cloned().unwrap_or_default()
    }

    fn model_id(&self) -> String {
        self.model.get(&self.brain).cloned().unwrap_or_default()
    }

    fn effort_id(&self) -> String {
        self.effort.get(&self.brain).cloned().unwrap_or_default()
    }

    /// The effort levels of the picked model (or the brain's first model's, for its default).
    fn efforts(&self) -> Vec<String> {
        let models = self.models();
        let cur = self.model_id();
        models.iter().find(|m| m.id == cur).or(models.first()).map(|m| m.efforts.clone()).unwrap_or_default()
    }

    fn save_settings(&self) {
        let v = json!({"brain": self.brain, "model": self.model, "effort": self.effort});
        let _ = write_atomic(&self.dir.join("settings.json"), &v.to_string());
    }

    /// Starts the brain if it is not running (at most once every 10 s).
    fn ensure_brain(&mut self) {
        if self.brain_running() {
            return;
        }
        if self.child.take().is_some() {
            // it ended by itself: the end of its log says why (it is started again below)
            let log = std::fs::read(self.dir.join("otak.log")).unwrap_or_default();
            let log = String::from_utf8_lossy(&log);
            let why = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no reason given").trim();
            self.note = format!("The Agent stopped and is started again: {why}");
            // what it worked on is lost; a message it had not taken is still there for the next one
            self.brain_failed = self.busy && self.pending.is_empty();
            self.busy = false;
        }
        if self.started.is_some_and(|t| t.elapsed().as_secs() < 10) {
            return;
        }
        self.started = Some(Instant::now());
        let Some(script) = brain_script() else {
            self.note = format!("{}'s Agent brain is missing (Resources/adzim/kraf_otak.py)", display(self.app));
            self.brain_failed = true;
            return;
        };
        // the sign-ins are not known until this brain has looked at them
        let _ = std::fs::remove_file(self.dir.join("login.json"));
        self.logins.clear();
        self.pick_login();
        let log = std::fs::File::create(self.dir.join("otak.log")).ok();
        let mut cmd = brain_start(&script);
        cmd.env("ADZIM_DIR", &self.dir).env("ADZIM_APP", self.app).env("ADZIM_PPID", std::process::id().to_string());
        if is_client() {
            cmd.env("ADZIM_CLIENT", "1");
        }
        cmd.stdin(std::process::Stdio::null());
        no_window(&mut cmd);
        if let Some(log) = log {
            if let Ok(err) = log.try_clone() {
                cmd.stderr(err);
            }
            cmd.stdout(log);
        }
        match cmd.spawn() {
            Ok(c) => {
                // its pid, so the launcher ends only this app's brain (one left from a crash, or at quit)
                let _ = std::fs::write(self.dir.join("brain.pid"), c.id().to_string());
                self.child = Some(c);
            }
            Err(e) => {
                self.note = format!("Could not start the Agent's brain: {e}");
                self.brain_failed = true;
            }
        }
    }

    fn poll(&mut self, force: bool) {
        if !force && self.last_poll.is_some_and(|t| t.elapsed().as_secs_f32() < POLL_SECS) {
            return;
        }
        self.last_poll = Some(Instant::now());
        if let Some(rx) = &self.picked {
            if let Ok(paths) = rx.try_recv() {
                self.attach(paths);
                self.picked = None;
            }
        }
        // the brain's model catalog (Codex's models come from it)
        let cat = self.dir.join("models.json");
        let cm = std::fs::metadata(&cat).and_then(|m| m.modified()).ok();
        if cm.is_some() && cm != self.catalog_mtime {
            self.catalog_mtime = cm;
            if let Some(o) = read_json(&cat).and_then(|v| v.as_object().cloned()) {
                for (brain, list) in o {
                    let opts: Vec<ModelOpt> = list
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|m| {
                                    Some(ModelOpt {
                                        id: m["id"].as_str()?.to_string(),
                                        label: m["label"].as_str().unwrap_or(m["id"].as_str()?).to_string(),
                                        efforts: m["efforts"].as_array().map(|e| e.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !opts.is_empty() {
                        self.catalog.insert(brain, opts);
                    }
                }
            }
        }
        // each brain's login, as the brain last found it
        let lf = self.dir.join("login.json");
        let lm = std::fs::metadata(&lf).and_then(|m| m.modified()).ok();
        if lm != self.login_mtime {
            self.login_mtime = lm;
            if lm.is_some() {
                self.note.clear(); // the brain runs
            }
            let v = read_json(&lf).unwrap_or(Value::Null);
            let before = self.login_of("chatgpt").to_string();
            for b in login_brains() {
                let e = &v[*b];
                if e.is_object() {
                    let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
                    self.logins.insert((*b).to_string(), (s("state"), s("detail")));
                }
            }
            self.signed_in |= !matches!(before.as_str(), "" | "in") && self.login_of("chatgpt") == "in";
            self.pick_login();
        }
        // each brain's plan usage, as the brain last wrote it
        let uf = self.dir.join("usage.json");
        let um = std::fs::metadata(&uf).and_then(|m| m.modified()).ok();
        if um != self.usage_mtime {
            if self.usage_mtime.is_some() {
                self.usage_refreshing = false;
            }
            self.usage_mtime = um;
            if let Some(o) = read_json(&uf).and_then(|v| v.as_object().cloned()) {
                for (brain, u) in o {
                    self.usage.insert(brain, Usage::from_json(&u));
                }
            }
        }
        let path = self.dir.join("state.json");
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime.is_none() || mtime == self.state_mtime {
            return;
        }
        let Some(v) = read_json(&path) else { return };
        self.state_mtime = mtime;
        let strings = |v: &Value| -> Vec<String> { v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default() };
        self.lines = v["lines"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|l| Line { who: l["who"].as_str().unwrap_or("adzim").into(), text: l["text"].as_str().unwrap_or("").into(), files: strings(&l["files"]) })
                    .collect()
            })
            .unwrap_or_default();
        let ids: Vec<&str> = v["lines"].as_array().map(|a| a.iter().filter_map(|l| l["id"].as_str()).collect()).unwrap_or_default();
        self.pending.retain(|(id, _, _)| !ids.contains(&id.as_str()));
        self.busy = v["busy"].as_bool().unwrap_or(false);
        self.outcome = v.get("outcome").filter(|o| o.is_object()).cloned();
        self.status = v["status"].as_str().unwrap_or("").into();
    }

    fn attach(&mut self, paths: Vec<String>) {
        for p in paths {
            if !self.files.contains(&p) && self.files.len() < MAX_FILES {
                self.files.push(p);
            }
        }
    }

    fn send(&mut self) {
        let text = self.input.trim().to_owned();
        if text.is_empty() && self.files.is_empty() {
            return;
        }
        self.ensure_brain();
        let id = format!("m{}", now_ms());
        let msg = json!({"id": id, "text": text, "files": self.files, "t": now_ms() as f64 / 1000.0});
        match write_atomic(&self.dir.join("inbox").join(format!("{id}.json")), &msg.to_string()) {
            Ok(()) => {
                self.pending.push((id, text, std::mem::take(&mut self.files)));
                self.input.clear();
                self.alerts.sent();
            }
            Err(e) => self.note = format!("Could not send: {e}"),
        }
    }

    fn flag(&self, name: &str) {
        let _ = std::fs::write(self.dir.join(name), b"1");
    }

    /// A flag file that names a brain (login, logout).
    fn flag_for(&self, name: &str, brain: &str) {
        let _ = std::fs::write(self.dir.join(name), brain.as_bytes());
    }

    /// The brain the login screen is for: the one signing in, else the first not signed in ("" = none).
    fn pick_login(&mut self) {
        let st = |b: &str| self.logins.get(b).map_or("", |l| l.0.as_str()).to_string();
        let waiting = login_brains().iter().find(|b| st(b) == "waiting");
        let out = login_brains().iter().find(|b| matches!(st(b).as_str(), "out" | "error"));
        // the owner's app: the brain picked comes first, so its own state shows (not the other brain's)
        let picked = login_brains().iter().find(|b| **b == self.brain && matches!(st(b).as_str(), "waiting" | "out" | "error"));
        let first = if is_client() { waiting.or(out) } else { picked.or(waiting).or(out) };
        self.login_for = first.map_or(String::new(), |b| (*b).to_string());
        (self.login_state, self.login_detail) = self.logins.get(&self.login_for).cloned().unwrap_or_default();
    }

    /// A brain the panel signs in to is not signed in on this computer: the panel shows its login screen (the owner's
    /// app: only for the brain picked; a client build needs both).
    fn needs_login(&self) -> bool {
        !self.login_for.is_empty() && (is_client() || self.brain == self.login_for)
    }

    /// A brain's sign-in state ("in", "out", "waiting", "error", "" = not known yet).
    fn login_of(&self, brain: &str) -> &str {
        self.logins.get(brain).map_or("", |l| l.0.as_str())
    }

    /// Starts a brain's sign-in, afresh when one already waits: the brain runs `claude auth login` (installing Claude Code
    /// first if this computer has none) or `codex login` with no window, which opens the sign-in page in the browser.
    fn start_login(&mut self, brain: &str) {
        self.ensure_brain();
        self.flag_for("login", brain);
        self.logins.insert(brain.to_string(), ("waiting".into(), "Opening the sign-in page in your browser…".into()));
        self.pick_login();
    }

    /// A client build: asks the release repo for a newer version (at start, then every few hours), in the background.
    fn release_tick(&mut self) {
        if let Some(rx) = &self.release_rx {
            if let Ok(r) = rx.try_recv() {
                self.release_rx = None;
                if r.is_some() {
                    self.release = r;
                }
            }
            return;
        }
        let Some(b) = read_build().filter(|b| b.client && !b.update_url.is_empty()) else { return };
        if self.release_checked.is_some_and(|t| t.elapsed().as_secs() < RELEASE_EVERY_SECS) {
            return;
        }
        self.release_checked = Some(Instant::now());
        let (tx, rx) = std::sync::mpsc::channel();
        if std::thread::Builder::new().name("adzim-release-check".into()).spawn(move || drop(tx.send(check_release(&b)))).is_ok() {
            self.release_rx = Some(rx);
        }
    }

    fn pick_files(&mut self) {
        if self.picked.is_some() || cfg!(test) {
            return; // a test opens no window on the screen of who runs it
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.picked = Some(rx);
        let app = app_title(self.app);
        std::thread::spawn(move || {
            #[cfg(windows)]
            let out = {
                // Windows' own Open dialog, through PowerShell (no extra crate)
                let ps = format!(
                    "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Multiselect = $true; if (-not [Environment]::GetFolderPath('Desktop')) {{ $d.InitialDirectory = $env:SystemDrive + '\\' }}; $d.Title = 'References for Agent ({})'; if ($d.ShowDialog() -eq 'OK') {{ [Console]::OutputEncoding = [Text.Encoding]::UTF8; $d.FileNames }}",
                    app.replace('\'', "''")
                );
                no_window(std::process::Command::new("powershell.exe").args(["-NoProfile", "-STA", "-Command", &ps])).output()
            };
            #[cfg(not(windows))]
            let out = {
                let script = format!(
                    "set fs to choose file with prompt \"References for Agent ({app})\" with multiple selections allowed\nset out to \"\"\nrepeat with f in fs\nset out to out & POSIX path of f & linefeed\nend repeat\nreturn out"
                );
                std::process::Command::new("/usr/bin/osascript").arg("-e").arg(script).output()
            };
            let paths = out
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect())
                .unwrap_or_default();
            let _ = tx.send(paths);
        });
    }
}

/// One usage window of a brain's plan (a 5-hour or 7-day limit): how much is used and when it resets.
#[derive(Clone, Debug, Default)]
struct UsageWindow {
    label: String,
    used: f32,
    resets: Option<f64>,
}

/// A brain's plan usage as the brain last wrote it to `usage.json` {brain: {"windows", "context", "plan", "updated"}}.
#[derive(Clone, Debug, Default)]
struct Usage {
    windows: Vec<UsageWindow>,
    ctx_used: u64,
    ctx_limit: u64,
    plan: String,
    updated: f64,
}

impl Usage {
    fn from_json(p: &Value) -> Self {
        let windows = p["windows"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|w| UsageWindow {
                        label: w["label"].as_str().unwrap_or("limit").to_string(),
                        used: w["used"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32,
                        resets: w["resets"].as_f64(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Usage {
            windows,
            ctx_used: p["context"]["used"].as_u64().unwrap_or(0),
            ctx_limit: p["context"]["limit"].as_u64().unwrap_or(0),
            plan: p["plan"].as_str().unwrap_or("").to_string(),
            updated: p["updated"].as_f64().unwrap_or_else(now_secs),
        }
    }

    /// What the ring shows: the fullest plan window (the one that will stop work first), else the context in use.
    fn fraction(&self) -> Option<f32> {
        if let Some(w) = self.windows.iter().map(|w| w.used).reduce(f32::max) {
            return Some(w);
        }
        (self.ctx_limit > 0).then(|| (self.ctx_used as f32 / self.ctx_limit as f32).clamp(0.0, 1.0))
    }
}

fn now_secs() -> f64 {
    now_ms() as f64 / 1000.0
}

/// "in 3 h 20 min", "in 2 d 4 h" from now to `at` (epoch seconds).
fn until(at: f64) -> String {
    let s = (at - now_secs()).max(0.0) as u64;
    let (d, h, m) = (s / 86_400, (s % 86_400) / 3600, (s % 3600) / 60);
    if d > 0 { format!("in {d} d {h} h") } else if h > 0 { format!("in {h} h {m} min") } else { format!("in {m} min") }
}

/// 31k, 1.2M tokens.
fn tokens(n: u64) -> String {
    if n >= 1_000_000 { format!("{:.1}M", n as f64 / 1e6) } else if n >= 1000 { format!("{}k", n / 1000) } else { n.to_string() }
}

/// The usage ring's colour: calm, then a warning, then red as the limit nears.
fn usage_colour(f: f32) -> Color32 {
    if f >= 0.85 { Color32::from_rgb(0xff, 0x4d, 0x5e) } else if f >= 0.6 { Color32::from_rgb(0xff, 0xb3, 0x40) } else { Color32::from_rgb(0x3f, 0xd0, 0x8a) }
}

/// The small ring: a track and the used part drawn clockwise from the top.
fn ring(p: &egui::Painter, c: Pos2, r: f32, f: Option<f32>, t: &Tokens) {
    p.circle_stroke(c, r, Stroke::new(2.5, t.border));
    let Some(f) = f.filter(|f| *f > 0.0) else { return };
    let n = (48.0 * f).ceil().max(2.0) as usize;
    let pts: Vec<Pos2> = (0..=n)
        .map(|k| {
            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * f * k as f32 / n as f32;
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.5, usage_colour(f))));
}

/// Adzim's round mark, as PremiereAI's: the accent disc with a small robot.
fn avatar(p: &egui::Painter, center: Pos2, r: f32, t: &Tokens) {
    robot(p, center, r, t.accent);
}

/// The robot on a disc of `fill`: a rounded head with ears and an antenna, its eyes and smile in the disc's colour.
fn robot(p: &egui::Painter, center: Pos2, r: f32, fill: Color32) {
    p.circle_filled(center, r, fill);
    let w = Color32::WHITE;
    let c = center + vec2(0.0, r * 0.12);
    let head = Rect::from_center_size(c, vec2(r * 1.06, r * 0.82));
    p.rect_filled(head, CornerRadius::same((r * 0.22).round().clamp(1.0, 255.0) as u8), w);
    for dx in [-1.0, 1.0] {
        let ear = Rect::from_center_size(c + vec2(dx * r * 0.62, 0.0), vec2(r * 0.14, r * 0.34));
        p.rect_filled(ear, CornerRadius::same((r * 0.06).round().clamp(0.0, 255.0) as u8), w);
    }
    let top = head.top();
    p.line_segment([pos2(c.x, top), pos2(c.x, top - r * 0.2)], Stroke::new((r * 0.09).max(1.0), w));
    p.circle_filled(pos2(c.x, top - r * 0.26), (r * 0.1).max(1.0), w);
    for dx in [-1.0, 1.0] {
        p.circle_filled(c + vec2(dx * r * 0.22, -r * 0.08), (r * 0.11).max(1.0), fill);
    }
    let sm = r * 0.16;
    p.line_segment([c + vec2(-sm, r * 0.18), c + vec2(sm, r * 0.18)], Stroke::new((r * 0.08).max(1.0), fill));
}

/// A reference chip: a paperclip and the file's name; `remove` draws a ✕ and returns its click.
fn chip(ui: &mut egui::Ui, t: &Tokens, path: &str, remove: bool) -> bool {
    let g = ui.painter().layout_no_wrap(short(&file_name(path), 24), font(11.5), t.text);
    let w = g.size().x + 30.0 + if remove { 18.0 } else { 0.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 12.0, t.well);
    p.rect_stroke(r, 12.0, Stroke::new(1.0, t.border), StrokeKind::Inside);
    p.text(pos2(r.min.x + 13.0, r.center().y), Align2::CENTER_CENTER, "📎", font(11.0), t.accent_hover);
    p.galley(pos2(r.min.x + 24.0, r.center().y - g.size().y / 2.0), g, t.text);
    resp.on_hover_text(path);
    if remove {
        let x = Rect::from_center_size(pos2(r.max.x - 12.0, r.center().y), vec2(16.0, 16.0));
        let xr = ui.interact(x, ui.id().with(("adzim-chip-x", path)), Sense::click());
        let c = if xr.hovered() { t.text } else { t.text_dim };
        let p = ui.painter();
        p.line_segment([x.center() + vec2(-3.5, -3.5), x.center() + vec2(3.5, 3.5)], Stroke::new(1.4, c));
        p.line_segment([x.center() + vec2(3.5, -3.5), x.center() + vec2(-3.5, 3.5)], Stroke::new(1.4, c));
        return xr.clicked();
    }
    false
}

#[derive(Clone, Copy)]
enum Glyph {
    Plus,
    Up,
    Stop,
}

/// A round button with a drawn glyph ("+", send, stop).
fn round_button(ui: &mut egui::Ui, size: f32, glyph: Glyph, fill: Option<Color32>, fg: Color32, t: &Tokens, enabled: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(size, size), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    let c = r.center();
    let bg = match fill {
        Some(f) if enabled => if resp.hovered() { t.accent_hover } else { f },
        Some(_) => t.well,
        None if resp.hovered() && enabled => t.hover,
        None => Color32::TRANSPARENT,
    };
    p.circle_filled(c, size / 2.0, bg);
    if fill.is_none() {
        p.circle_stroke(c, size / 2.0 - 0.5, Stroke::new(1.0, t.border));
    }
    let fg = if enabled { fg } else { t.text_faint };
    let s = Stroke::new(1.8, fg);
    let k = size * 0.22;
    match glyph {
        Glyph::Plus => {
            p.line_segment([c - vec2(k, 0.0), c + vec2(k, 0.0)], s);
            p.line_segment([c - vec2(0.0, k), c + vec2(0.0, k)], s);
        }
        Glyph::Up => {
            p.line_segment([c + vec2(0.0, k), c - vec2(0.0, k)], s);
            p.line_segment([c - vec2(0.0, k), c + vec2(-k * 0.8, -k * 0.2)], s);
            p.line_segment([c - vec2(0.0, k), c + vec2(k * 0.8, -k * 0.2)], s);
        }
        Glyph::Stop => {
            p.rect_filled(Rect::from_center_size(c, vec2(k * 1.4, k * 1.4)), 2.0, fg);
        }
    }
    if resp.hovered() && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// The Agent's sound on or off: a small loudspeaker disc on the robot's edge, filled with its waves (on) or hollow and
/// struck through (off). The text's colour on the panel's, so it stands out on any theme and on the robot.
fn sound_switch(ui: &mut egui::Ui, on: bool, t: &Tokens) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(SOUND_HIT, SOUND_HIT), Sense::click());
    let name = if on { "Agent sound: on" } else { "Agent sound: off" };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    let (p, c) = (ui.painter(), rect.center());
    let (disc, ink) = if on { (t.text, t.panel) } else { (t.panel, t.text) };
    let r = if resp.hovered() { 9.5 } else { 8.5 };
    if resp.has_focus() {
        p.circle_filled(c, r + 4.0, t.text);
    }
    p.circle_filled(c, r + 1.5, t.panel); // apart from the robot
    p.circle(c, r - 0.5, disc, Stroke::new(1.0, t.text));
    let at = |x: f32, y: f32| c + vec2(x, y);
    let horn = [(-5.0, -1.5), (-3.0, -1.5), (0.0, -4.0), (0.0, 4.0), (-3.0, 1.5), (-5.0, 1.5)];
    p.add(egui::Shape::convex_polygon(horn.iter().map(|(x, y)| at(*x, *y)).collect(), ink, Stroke::NONE));
    if on {
        for wave in [2.4, 4.8] {
            let arc = (-4..=4).map(|i| {
                let a = i as f32 * 0.21;
                at(wave * a.cos(), wave * a.sin())
            });
            p.add(egui::Shape::line(arc.collect(), Stroke::new(1.2, ink)));
        }
    } else {
        p.line_segment([at(-4.0, -5.5), at(5.5, 4.0)], Stroke::new(2.4, disc));
        p.line_segment([at(-4.8, -4.8), at(4.8, 4.8)], Stroke::new(1.4, ink));
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(if on {
        "Agent sound: on. A short sound when the Agent is done, fails or asks you something. Click to turn it off"
    } else {
        "Agent sound: off. Click to turn it on"
    })
}

/// One message: Adzim's at the left after the mark, the editor's at the right in the accent.
fn bubble(ui: &mut egui::Ui, t: &Tokens, who: &str, text: &str, files: &[String], bubble_w: f32) {
    let me = who == "me";
    let layout = if me { Layout::right_to_left(Align::Min) } else { Layout::left_to_right(Align::Min) };
    ui.with_layout(layout, |ui| {
        if who == "adzim" {
            let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            avatar(ui.painter(), r.center(), 11.0, t);
            ui.add_space(4.0);
        }
        let note = who == "note";
        let fill = if me { t.accent.gamma_multiply(0.32) } else if note { Color32::TRANSPARENT } else { t.well };
        let radius = if me { CornerRadius { nw: 14, ne: 4, sw: 14, se: 14 } } else { CornerRadius { nw: 4, ne: 14, sw: 14, se: 14 } };
        let colour = if note { t.text_dim } else { t.text };
        // the bubble as wide as its text (wrapped at bubble_w), never the whole row
        let text_w = ui.painter().layout(text.to_string(), font(13.0), colour, bubble_w).size().x.ceil() + 1.0;
        let want = if files.is_empty() { text_w } else { text_w.max(180.0) }.min(bubble_w);
        let mut frame = egui::Frame::new().fill(fill).corner_radius(radius).inner_margin(Margin::symmetric(11, 8));
        if note {
            frame = frame.stroke(Stroke::new(1.0, t.border));
        }
        frame.show(ui, |ui| {
            ui.allocate_ui_with_layout(vec2(want, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_max_width(want);
                if !text.is_empty() {
                    ui.add(egui::Label::new(RichText::new(text).font(font(13.0)).color(colour)).wrap().selectable(true));
                }
                if !files.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                        for f in files {
                            chip(ui, t, f, false);
                        }
                    });
                }
            });
        });
    });
    ui.add_space(8.0);
}

/// The panel's insides, in PremiereAI's layout.
fn contents(ui: &mut egui::Ui, p: &mut Panel, t: &Tokens) -> bool {
    let mut close = false;
    let width = ui.available_width();
    let full = ui.max_rect();
    // the editor leaves a file dropped here to the panel (no Place or import window): see `place::over_agent_panel`
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("agent-panel-drop-rect"), full));

    // ---- header: the mark (its menu), the name and the status, the brain switch, close
    let seg: Vec<(&str, &str, std::sync::Arc<egui::Galley>)> =
        brains().iter().filter(|_| !is_client()).map(|(id, l)| (*id, *l, ui.painter().layout_no_wrap((*l).to_string(), font(11.5), Color32::WHITE))).collect();
    let seg_w: f32 = seg.iter().map(|(_, _, g)| g.size().x + 20.0).sum();
    let close_w = 26.0;
    let stacked = !is_client() && width < seg_w + close_w + 170.0;
    let (block, _) = ui.allocate_exact_size(vec2(width, if stacked { 76.0 } else { 44.0 }), Sense::hover());
    let head = Rect::from_min_size(block.min, vec2(width, 44.0));
    let mark_c = pos2(head.min.x + 17.0, head.center().y);
    avatar(ui.painter(), mark_c, 17.0, t);
    let mark_resp = ui.interact(Rect::from_center_size(mark_c, vec2(40.0, 40.0)), ui.id().with("adzim-menu"), Sense::click()).on_hover_text(format!("{} menu", bot_name()));
    if mark_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let menu_opened_now = mark_resp.clicked() && !p.menu_open;
    if mark_resp.clicked() {
        p.menu_open = !p.menu_open;
    }
    // close, at the far right
    let close_r = Rect::from_center_size(pos2(head.max.x - close_w / 2.0, head.center().y), vec2(22.0, 22.0));
    let close_resp = ui.interact(close_r, ui.id().with("adzim-close"), Sense::click()).on_hover_text(format!("Close ({SHORTCUT})"));
    {
        let c = if close_resp.hovered() { t.text } else { t.text_dim };
        if close_resp.hovered() {
            ui.painter().circle_filled(close_r.center(), 11.0, t.hover);
        }
        let k = 4.0;
        ui.painter().line_segment([close_r.center() + vec2(-k, -k), close_r.center() + vec2(k, k)], Stroke::new(1.5, c));
        ui.painter().line_segment([close_r.center() + vec2(k, -k), close_r.center() + vec2(-k, k)], Stroke::new(1.5, c));
    }
    if close_resp.clicked() {
        close = true;
    }
    let working = p.working();
    let running = p.brain_running();
    let (dot, words) = if p.needs_login() {
        let n = login_names(&p.login_for).0;
        (Color32::from_rgb(0xff, 0xb0, 0x20), if p.login_state == "waiting" { format!("{n} · signing in…") } else { format!("{n} · not signed in") })
    } else if !p.note.is_empty() {
        (Color32::from_rgb(0xff, 0x4d, 0x5e), short(&p.note, 60))
    } else if working {
        (t.accent_hover, if p.status.is_empty() { "Working…".to_string() } else { p.status_shown() })
    } else if running && p.login_of(&p.brain).is_empty() {
        (t.text_faint, "Getting the Agent ready…".to_string())
    } else if running {
        (Color32::from_rgb(0x3f, 0xd0, 0x8a), format!("{} · Ready", if is_client() { "Auto" } else { p.brain_label() }))
    } else {
        (t.text_faint, format!("{} · starts with your first message", if is_client() { "Auto" } else { p.brain_label() }))
    };
    // the brain switch: one pill, the picked half filled; left of close, or under the name when stacked
    let pill = if stacked {
        Rect::from_min_size(pos2(head.min.x, head.max.y + 4.0), vec2(seg_w + 4.0, 26.0))
    } else {
        Rect::from_min_size(pos2(close_r.min.x - 8.0 - seg_w - 4.0, head.center().y - 13.0), vec2(seg_w + 4.0, 26.0))
    };
    if !is_client() {
        ui.painter().rect_filled(pill, 13.0, t.well);
        ui.painter().rect_stroke(pill, 13.0, Stroke::new(1.0, t.border), StrokeKind::Inside);
    }
    let mut x = pill.min.x + 2.0;
    let mut pick_brain = None;
    for (id, label, g) in seg {
        let r = Rect::from_min_size(pos2(x, pill.min.y + 2.0), vec2(g.size().x + 20.0, 22.0));
        let resp = ui.interact(r, ui.id().with(("adzim-brain", id)), Sense::click()).on_hover_text(format!("Agent's brain: {label}"));
        let on = p.brain == id;
        if on {
            ui.painter().rect_filled(r, 11.0, t.accent);
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 11.0, t.hover);
        }
        ui.painter().galley(pos2(r.center().x - g.size().x / 2.0, r.center().y - g.size().y / 2.0), g, if on { Color32::WHITE } else { t.text_dim });
        if resp.clicked() && !on {
            pick_brain = Some(id);
        }
        x = r.max.x;
    }
    if let Some(b) = pick_brain {
        p.brain = b.to_string();
        p.save_settings();
        p.pick_login();
    }
    // the plan's usage, as PremiereAI shows it: a small ring and its %, left of the switch (left of close when stacked
    // or in a client build, where it is the fuller of the two brains)
    let usage_brain = if is_client() {
        let f = |b: &str| p.usage.get(b).and_then(Usage::fraction).unwrap_or(-1.0);
        if f("chatgpt") > f("claude") { "chatgpt".to_string() } else { "claude".to_string() }
    } else {
        p.brain.clone()
    };
    // only while that brain is signed in on this computer: signed out, the last account's usage is not shown
    let signed = p.login_of(&usage_brain) == "in";
    if !signed {
        p.usage_open = false;
    }
    let usage = if signed { p.usage.get(&usage_brain).cloned() } else { None };
    let usage_name = login_names(&usage_brain).0;
    let frac = usage.as_ref().and_then(Usage::fraction);
    let pct = frac.map_or("–".to_string(), |f| format!("{:.0}%", f * 100.0));
    let pg = ui.painter().layout_no_wrap(pct, font(11.0), frac.map_or(t.text_faint, usage_colour));
    let ring_w = if signed { 16.0 + 4.0 + pg.size().x } else { 0.0 };
    let ring_right = if stacked || is_client() { close_r.min.x - 8.0 } else { pill.min.x - 10.0 };
    let ring_r = Rect::from_min_size(pos2(ring_right - ring_w, head.center().y - 9.0), vec2(ring_w, 18.0));
    if signed {
        ring(ui.painter(), pos2(ring_r.min.x + 8.0, ring_r.center().y), 7.0, frac, t);
        ui.painter().galley(pos2(ring_r.min.x + 20.0, ring_r.center().y - pg.size().y / 2.0), pg, t.text);
    }
    let ring_resp = ui.interact(ring_r.expand(3.0), ui.scope_id().with("adzim-usage"), if signed { Sense::click() } else { Sense::hover() });
    if signed && ring_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let usage_opened_now = ring_resp.clicked() && !p.usage_open;
    if ring_resp.clicked() {
        p.usage_open = !p.usage_open;
        p.menu_open = false;
    }
    let updated = |u: &Usage| {
        let ago = ((now_secs() - u.updated).max(0.0) / 60.0).round() as u64;
        if ago == 0 { "Updated just now".to_string() } else if ago < 120 { format!("Updated {ago} min ago") } else { format!("Updated {} h ago", ago / 60) }
    };
    if !p.usage_open && signed {
        ring_resp.on_hover_ui(|ui| {
            ui.label(RichText::new(format!("{usage_name} usage")).font(font(12.5)).strong());
            match &usage {
                None => {
                    ui.label(format!("Shows after the first message with {usage_name}."));
                }
                Some(u) => {
                    for w in &u.windows {
                        let reset = w.resets.map_or(String::new(), |r| format!(" · resets {}", until(r)));
                        ui.label(RichText::new(format!("{} limit: {:.0}% used{reset}", w.label, w.used * 100.0)).color(usage_colour(w.used)));
                    }
                    if u.ctx_limit > 0 {
                        ui.label(format!("Context: {} of {} tokens", tokens(u.ctx_used), tokens(u.ctx_limit)));
                    }
                    if !u.plan.is_empty() {
                        ui.label(format!("Plan: {}", u.plan));
                    }
                    ui.label(RichText::new(updated(u)).color(t.text_faint));
                }
            }
            ui.label(RichText::new("Click for details").color(t.text_faint));
        });
    }
    if p.usage_open {
        let area = egui::Area::new(egui::Id::unique("adzim-usage-card"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2((ring_r.max.x - 250.0).max(full.min.x + 6.0), ring_r.max.y + 8.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).corner_radius(12.0).inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.set_width(236.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{usage_name} usage")).font(font(13.0)).strong().color(t.text));
                        if let Some(plan) = usage.as_ref().map(|u| u.plan.clone()).filter(|p| !p.is_empty()) {
                            ui.label(RichText::new(plan).font(font(11.0)).color(t.text_dim));
                        }
                    });
                    ui.add_space(6.0);
                    // one bar: its label and %, the bar, and a line under it
                    let bar = |ui: &mut egui::Ui, label: &str, f: f32, note: String, colour: Color32| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(label).font(font(12.0)).color(t.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{:.0}%", f * 100.0)).font(font(12.0)).strong().color(colour));
                            });
                        });
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                        ui.painter().rect_filled(r, 3.0, t.well);
                        ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * f.clamp(0.0, 1.0), r.height())), 3.0, colour);
                        if !note.is_empty() {
                            ui.label(RichText::new(note).font(font(11.0)).color(t.text_dim));
                        }
                        ui.add_space(6.0);
                    };
                    match &usage {
                        None => {
                            ui.label(RichText::new(format!("Shows after the first message with {usage_name}, or press Refresh.")).font(font(12.0)).color(t.text_dim));
                            ui.add_space(6.0);
                        }
                        Some(u) => {
                            for w in &u.windows {
                                let note = w.resets.map_or(String::new(), |r| format!("Resets {}", until(r)));
                                bar(ui, &format!("{} limit", w.label), w.used, note, usage_colour(w.used));
                            }
                            if u.ctx_limit > 0 {
                                let f = u.ctx_used as f32 / u.ctx_limit as f32;
                                bar(ui, "Context", f, format!("{} of {} tokens", tokens(u.ctx_used), tokens(u.ctx_limit)), t.accent_hover);
                            }
                            ui.label(RichText::new(updated(u)).font(font(11.0)).color(t.text_faint));
                        }
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let waiting = p.usage_refreshing || p.busy;
                        let b = ui.add_enabled(!waiting, egui::Button::new(RichText::new(if waiting { "Refreshing…" } else { "Refresh" }).font(font(12.0))).corner_radius(8.0));
                        let tip = if usage_brain == "claude" { "Asks Claude for its current limits (one tiny request)" } else { "Reads ChatGPT's current limits (no request)" };
                        if b.on_hover_text(tip).clicked() {
                            p.ensure_brain();
                            p.flag_for("usage_refresh", &usage_brain);
                            p.usage_refreshing = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(egui::Button::new(RichText::new("Close").font(font(12.0))).frame(false)).clicked() {
                                p.usage_open = false;
                            }
                        });
                    });
                });
            });
        // a click elsewhere (never the click that opened it), or Escape, closes it
        let at = ui.input(|i| if i.pointer.any_click() { i.pointer.interact_pos() } else { None });
        let outside = !usage_opened_now && at.is_some_and(|q| !area.response.rect.contains(q) && !ring_r.expand(3.0).contains(q));
        if outside || ui.input(|i| i.key_pressed(Key::Escape)) {
            p.usage_open = false;
        }
    }
    let text_x = head.min.x + 42.0;
    let right = ring_r.min.x - 6.0;
    let pc = ui.painter().with_clip_rect(Rect::from_min_max(pos2(text_x, head.min.y), pos2(right, head.max.y)));
    pc.text(pos2(text_x, head.center().y - 8.0), Align2::LEFT_CENTER, bot_name(), font(14.5), t.text);
    pc.circle_filled(pos2(text_x + 4.0, head.center().y + 9.0), 3.5, dot);
    pc.text(pos2(text_x + 13.0, head.center().y + 9.0), Align2::LEFT_CENTER, words, font(11.5), t.text_dim);

    // ---- the mark's menu: a new conversation, and this app
    if p.menu_open {
        let mut new_chat = false;
        let area = egui::Area::new(egui::Id::unique("adzim-menu-card"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(head.min.x, head.min.y + 44.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).corner_radius(12.0).inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.set_width(230.0);
                    ui.label(RichText::new(bot_name()).font(font(13.0)).strong().color(t.text));
                    ui.add_space(6.0);
                    let b = egui::Button::new(RichText::new("New conversation").font(font(12.0))).corner_radius(8.0).min_size(vec2(ui.available_width(), 26.0));
                    if ui.add_enabled(!p.busy, b).on_hover_text("Clear this chat and start fresh").clicked() {
                        new_chat = true;
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);
                    {
                        // each brain on its own row: its sign-in on this computer, Log in or Sign out
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("AI brains").font(font(12.5)).color(t.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if is_client() {
                                    ui.label(RichText::new("Automatic").font(font(11.0)).color(t.text_dim))
                                        .on_hover_text(format!("{} picks the brain for each message", bot_name()));
                                }
                            });
                        });
                        ui.add_space(4.0);
                        let rows = if is_client() {
                            [("claude", "Design work", "Opus 5.6 · medium effort"), ("chatgpt", "Everything else", "newest Sol model · default effort")]
                        } else {
                            [("claude", "Claude Code", "Your own Claude account"), ("chatgpt", "Codex", "Your own ChatGPT account")]
                        };
                        for (brain, what, how) in rows {
                            let st = p.login_of(brain).to_string();
                            let name = login_names(brain).0;
                            egui::Frame::new().fill(t.well).corner_radius(9.0).inner_margin(Margin::symmetric(9, 7)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let dot = match st.as_str() {
                                        "in" => Color32::from_rgb(0x3f, 0xd0, 0x8a),
                                        "waiting" => Color32::from_rgb(0xff, 0xb0, 0x20),
                                        "" => t.text_faint,
                                        _ => Color32::from_rgb(0xff, 0x4d, 0x5e),
                                    };
                                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                                    ui.painter().circle_filled(r.center(), 4.0, dot);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.label(RichText::new(name).font(font(12.5)).strong().color(t.text)).on_hover_text(how);
                                        let state = match st.as_str() {
                                            "in" => "signed in",
                                            "waiting" => "signing in…",
                                            "" => "checking…",
                                            _ => "not signed in",
                                        };
                                        ui.label(RichText::new(format!("{what} · {state}")).font(font(10.5)).color(t.text_dim));
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let b = |s: &str| egui::Button::new(RichText::new(s).font(font(11.5))).corner_radius(7.0);
                                        if st == "in" {
                                            if ui.add(b("Sign out")).on_hover_text(format!("Sign out of {name} on this computer")).clicked() {
                                                p.flag_for("logout", brain);
                                                p.menu_open = false;
                                            }
                                        } else if st != "waiting"
                                            && ui.add(b("Log in")).on_hover_text(format!("Opens {name}'s sign-in page in your browser")).clicked()
                                        {
                                            p.start_login(brain);
                                            p.menu_open = false;
                                        }
                                    });
                                });
                            });
                            ui.add_space(4.0);
                        }
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);
                    let out = if cfg!(windows) { format!("%USERPROFILE%\\Adzim\\{}", display(p.app)) } else { format!("~/Adzim/{}", display(p.app)) };
                    ui.label(
                        RichText::new(format!("{} edits what {} has open. Finished files go to {out}.", bot_name(), display(p.app)))
                            .font(font(11.0))
                            .color(t.text_dim),
                    );
                    if let Some(b) = read_build() {
                        let ver = if b.pai_version.is_empty() { b.version.clone() } else { b.pai_version.clone() };
                        let state = match &p.release {
                            Some(r) => format!(" · {} available", r.version),
                            None if b.client => " · up to date".to_string(),
                            None => String::new(),
                        };
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!("{} {ver}{state}", app_title(p.app))).font(font(11.0)).color(t.text_faint));
                    }
                });
            });
        let at = ui.input(|i| if i.pointer.any_click() { i.pointer.interact_pos() } else { None });
        let outside = !menu_opened_now && at.is_some_and(|q| !area.response.rect.contains(q) && !Rect::from_center_size(mark_c, vec2(40.0, 40.0)).contains(q));
        if new_chat {
            p.flag("clear");
            p.pending.clear();
            p.lines.clear();
            p.menu_open = false;
        }
        if outside || ui.input(|i| i.key_pressed(Key::Escape)) {
            p.menu_open = false;
        }
    }
    ui.add_space(6.0);
    let sep_y = ui.cursor().min.y;
    ui.painter().hline(block.min.x..=block.max.x, sep_y, Stroke::new(1.0, t.separator));
    ui.add_space(4.0);

    // ---- a client build: a newer release is out (Update now installs it by itself on Windows)
    if let Some(r) = p.release.clone().filter(|_| !p.release_dismissed) {
        let title = app_title(p.app);
        let inst = p.install.as_ref().and_then(|i| i.lock().ok().map(|s| (s.pct, s.ready, s.error.clone())));
        egui::Frame::new().fill(t.well).stroke(Stroke::new(1.0, t.border)).corner_radius(10.0).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match &inst {
                Some((_, true, _)) => {
                    ui.label(RichText::new(format!("Installing {title} {}…", r.version)).font(font(12.5)).strong().color(t.text));
                    ui.label(RichText::new(format!("{title} closes now and opens again when it is done.")).font(font(11.0)).color(t.text_dim));
                }
                Some((pct, false, e)) if e.is_empty() => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(12.0).color(t.accent));
                        let p = pct.map_or(String::new(), |f| format!(" · {:.0}%", f * 100.0));
                        ui.label(RichText::new(format!("Downloading {title} {}{p}", r.version)).font(font(12.5)).strong().color(t.text));
                    });
                    ui.label(RichText::new("Keep working: it installs when the download is done.").font(font(11.0)).color(t.text_dim));
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                }
                _ => {
                    ui.label(RichText::new(format!("{title} {} is available", r.version)).font(font(12.5)).strong().color(t.text));
                    if let Some((_, _, e)) = &inst {
                        ui.label(RichText::new(short(e, 160)).font(font(11.0)).color(Color32::from_rgb(0xff, 0x4d, 0x5e)));
                    } else if !r.notes.is_empty() {
                        ui.label(RichText::new(short(&r.notes, 140)).font(font(11.0)).color(t.text_dim));
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let primary = |text: &str| egui::Button::new(RichText::new(text).font(font(12.0)).strong().color(Color32::WHITE)).fill(t.accent).corner_radius(8.0);
                        let plain = |text: &str| egui::Button::new(RichText::new(text).font(font(12.0))).corner_radius(8.0);
                        if can_install(&r.installer) {
                            let tip = format!("Downloads and installs {} {}, then opens it again. Save your work first.", title, r.version);
                            if ui.add(primary(if inst.is_some() { "Try again" } else { "Update now" })).on_hover_text(tip).clicked() {
                                p.install = Some(start_install(r.installer.clone(), r.sha256.clone(), r.size, r.version.clone(), title.clone()));
                            }
                            if ui.add_enabled(!r.url.is_empty(), plain("Download")).on_hover_text("Opens the download page in your browser").clicked() {
                                open_url(&r.url);
                            }
                        } else if ui.add_enabled(!r.url.is_empty(), primary("Download")).on_hover_text("Opens the download page in your browser").clicked() {
                            open_url(&r.url);
                        }
                        if ui.add(plain("Later")).clicked() {
                            p.release_dismissed = true;
                        }
                    });
                }
            }
        });
        // the installer is ready and waits for this app to end: close (the app still asks to save open work)
        if matches!(inst, Some((_, true, _))) && !p.closing {
            p.closing = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.add_space(6.0);
    }

    // ---- not signed in: the login screen takes the place of the chat
    if p.needs_login() {
        p.input_focused = false; // no chat box here to hold the keys
        login_screen(ui, p, t);
        return close;
    }

    // ---- the composer's height first, so the conversation takes the rest
    let lines = p.input.split('\n').count().clamp(1, INPUT_MAX_LINES);
    let row_h = 18.0;
    let input_h = lines as f32 * row_h + 10.0;
    let chips_h = if p.files.is_empty() { 0.0 } else { 30.0 };
    let composer_h = if p.composer_h > 0.0 { p.composer_h } else { input_h.max(32.0) + chips_h + 18.0 };
    // the timer: its line sits between the conversation and the composer, once there was a message
    let run = p.run_line();
    let run_h = if run.is_some() { 22.0 } else { 0.0 };
    let list_h = (ui.available_height() - composer_h - run_h - 10.0).max(48.0);
    let roomy = list_h > 230.0;

    // ---- the conversation
    let mut suggestion = None;
    let status = p.status_shown();
    egui::ScrollArea::vertical()
        .id_salt("adzim-chat-scroll")
        .max_height(list_h)
        .min_scrolled_height(list_h)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let full_w = ui.available_width();
            let bubble_w = (full_w * if full_w < 320.0 { 0.9 } else { 0.8 } - 30.0).max(80.0);
            if p.lines.is_empty() && p.pending.is_empty() && !p.busy {
                ui.add_space((list_h * 0.06).min(24.0));
                ui.vertical_centered(|ui| {
                    if roomy {
                        let (r, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                        avatar(ui.painter(), r.center(), 28.0, t);
                        ui.add_space(10.0);
                    }
                    ui.label(RichText::new("Hi, I'm Agent").font(font(16.0)).strong().color(t.text));
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!("Tell me what to do with this {},\nor attach files as references.", what(p.app)))
                            .font(font(12.0))
                            .color(t.text_dim),
                    );
                    ui.add_space(14.0);
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for s in suggestions(p.app) {
                        let b = egui::Button::new(RichText::new(*s).font(font(12.0)).color(t.text)).fill(t.well).stroke(Stroke::new(1.0, t.border)).corner_radius(14.0);
                        if ui.add(b).clicked() {
                            suggestion = Some((*s).to_string());
                        }
                    }
                });
            }
            for l in &p.lines {
                bubble(ui, t, &l.who, &l.text, &l.files, bubble_w);
            }
            for (_, text, files) in &p.pending {
                bubble(ui, t, "me", text, files, bubble_w);
            }
            if working {
                // Adzim at work: three breathing dots and what it is doing
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                    avatar(ui.painter(), r.center(), 11.0, t);
                    ui.add_space(4.0);
                    egui::Frame::new().fill(t.well).corner_radius(CornerRadius { nw: 4, ne: 14, sw: 14, se: 14 }).inner_margin(Margin::symmetric(11, 8)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let tm = ui.input(|i| i.time);
                            let (r, _) = ui.allocate_exact_size(vec2(26.0, 14.0), Sense::hover());
                            for k in 0..3 {
                                let a = 0.3 + 0.7 * ((tm * 5.0 - k as f64 * 0.8).sin().max(0.0) as f32);
                                ui.painter().circle_filled(pos2(r.min.x + 5.0 + k as f32 * 8.0, r.center().y), 3.0, t.accent_hover.gamma_multiply(a));
                            }
                            let s = if status.is_empty() { "Thinking…" } else { status.as_str() };
                            ui.label(RichText::new(s).font(font(12.0)).color(t.text_dim));
                        });
                    });
                });
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            }
        });
    if let Some(s) = suggestion {
        p.input = s;
    }

    // ---- the timer: the time so far, then the total and how it ended
    if let Some((line, running)) = run {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), run_h - ui.spacing().item_spacing.y), Sense::hover());
        let label = ui.put(r, egui::Label::new(RichText::new(line).font(font(11.5)).color(if running { t.accent_hover } else { t.text_dim })));
        if running {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        } else {
            // a screen reader says how it ended, not each second
            ui.ctx().accesskit_node_builder(label.id, |n| n.set_live(egui::accesskit::Live::Polite));
        }
    }

    // ---- the composer: references, the input (grows, then scrolls), then "+", model, effort and send
    ui.add_space(8.0);
    let focus_stroke = if p.input_focused { t.accent } else { t.border };
    let plain = ui.input(|i| !i.modifiers.shift && !i.modifiers.alt);
    let mut send = false;
    let mut stop = false;
    let mut want_pick = false;
    let composer = egui::Frame::new().fill(t.field_bg).stroke(Stroke::new(1.0, focus_stroke)).corner_radius(14.0).inner_margin(Margin::symmetric(8, 7)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if !p.files.is_empty() {
            let mut gone = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for (k, f) in p.files.iter().enumerate() {
                    if chip(ui, t, f, true) {
                        gone = Some(k);
                    }
                }
            });
            if let Some(k) = gone {
                p.files.remove(k);
            }
            ui.add_space(4.0);
        }
        if p.input_focused && p.input.is_empty() {
            p.undo = undo_key(ui).or(p.undo);
        }
        let edit_w = ui.available_width();
        let r = ui
            .allocate_ui_with_layout(vec2(edit_w, INPUT_MAX_LINES as f32 * row_h + 10.0), Layout::top_down(Align::Min), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("adzim-input-scroll")
                    .max_height(INPUT_MAX_LINES as f32 * row_h + 10.0)
                    .max_width(edit_w)
                    .auto_shrink([true, true])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut p.input)
                                .id_salt("adzim-input")
                                // Shift+Enter is the new line (a plain Enter is left for sending, below)
                                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                                .frame(egui::Frame::NONE)
                                .font(font(13.0))
                                .text_color(t.text)
                                .desired_rows(lines)
                                .desired_width(edit_w)
                                .hint_text("Message Agent…  (Shift+Enter for a new line)"),
                        )
                    })
                    .inner
            })
            .inner;
        if p.want_input && !egui::Popup::is_any_open(ui.ctx()) {
            p.want_input = false;
            r.request_focus();
        }
        p.input_focused = r.has_focus();
        if r.has_focus() && plain && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            send = true;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if round_button(ui, 28.0, Glyph::Plus, None, t.text, t, true).on_hover_text("Add references: pictures, sound or documents").clicked() {
                want_pick = true;
            }
            let gap = ui.spacing().item_spacing.x;
            let room = (ui.available_width() - 30.0 - 3.0 * gap - 4.0).max(60.0);
            let compact = room < 220.0;
            let model_w = (room * 0.56).min(170.0);
            let effort_w = (room - model_w - gap).clamp(40.0, 130.0);
            let small = |s: &str| RichText::new(s).font(font(11.5)).color(t.text_dim);
            // model and effort: the owner's app only (a client build picks them for each message)
            let client = is_client();
            let models = if client { Vec::new() } else { p.models() };
            let cur = p.model_id();
            let cur_label = models.iter().find(|m| m.id == cur).map_or_else(|| "Default model".to_string(), |m| m.label.clone());
            let mut pick_model = None;
            if !client {
            egui::ComboBox::from_id_salt(("adzim-model", p.brain.clone()))
                .selected_text(small(&short(&cur_label, if compact { 10 } else { 22 })))
                .width(model_w)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(cur.is_empty(), "Default model").clicked() {
                        pick_model = Some(String::new());
                    }
                    for m in &models {
                        if ui.selectable_label(cur == m.id, &m.label).clicked() {
                            pick_model = Some(m.id.clone());
                        }
                    }
                })
                .response
                .on_hover_text(format!("{} model for Agent", p.brain_label()));
            if let Some(m) = pick_model {
                p.model.insert(p.brain.clone(), m);
                // an effort the new model lacks goes back to its default
                let e = p.effort_id();
                if !e.is_empty() && !p.efforts().contains(&e) {
                    p.effort.remove(&p.brain);
                }
                p.save_settings();
            }
            // effort
            let efforts = p.efforts();
            let cur_e = p.effort_id();
            let shown = if cur_e.is_empty() { "default".to_string() } else { effort_label(&cur_e).to_string() };
            let mut pick_effort = None;
            egui::ComboBox::from_id_salt(("adzim-effort", p.brain.clone()))
                .selected_text(small(&if compact { shown.clone() } else { format!("Effort: {shown}") }))
                .width(effort_w)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(cur_e.is_empty(), "Default").clicked() {
                        pick_effort = Some(String::new());
                    }
                    for e in &efforts {
                        if ui.selectable_label(cur_e == *e, effort_label(e)).clicked() {
                            pick_effort = Some(e.clone());
                        }
                    }
                })
                .response
                .on_hover_text("Effort: how deeply the AI thinks (higher = more careful, slower)");
            if let Some(e) = pick_effort {
                if e.is_empty() {
                    p.effort.remove(&p.brain);
                } else {
                    p.effort.insert(p.brain.clone(), e);
                }
                p.save_settings();
            }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if p.busy {
                    if round_button(ui, 30.0, Glyph::Stop, Some(t.accent), Color32::WHITE, t, true).on_hover_text("Stop").clicked() {
                        stop = true;
                    }
                } else {
                    let can_send = !p.input.trim().is_empty() || !p.files.is_empty();
                    if round_button(ui, 30.0, Glyph::Up, Some(t.accent), Color32::WHITE, t, can_send).on_hover_text("Send (Enter)").clicked() {
                        send = true;
                    }
                }
            });
        });
    });
    let measured = composer.response.rect.height();
    if (measured - p.composer_h).abs() > 0.5 {
        p.composer_h = measured;
        ui.ctx().request_repaint();
    }
    if send {
        p.send();
    }
    if stop {
        p.flag("stop");
        p.alerts.stop_pressed();
    }
    if want_pick {
        p.pick_files();
    }

    // ---- files dragged over the window: attach them as references on drop
    let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
    let pointer_in = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|q| full.contains(q));
    if hovering && pointer_in {
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("adzim-drop")));
        let r = full.shrink(2.0);
        painter.rect_filled(r, 12.0, ui.visuals().panel_fill.gamma_multiply(0.92));
        painter.rect_stroke(r, 12.0, Stroke::new(2.0, t.accent), StrokeKind::Inside);
        painter.text(r.center(), Align2::CENTER_CENTER, "Drop to attach as references", font(13.0), t.text);
    }
    let dropped: Vec<String> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_string_lossy().into_owned()).filter(|p| !p.is_empty()).collect());
    if !dropped.is_empty() && ui.ctx().input(|i| i.pointer.hover_pos()).is_none_or(|q| full.contains(q)) {
        p.attach(dropped);
    }
    close
}

/// The login screen: Claude (a client build) or ChatGPT is signed in to in the browser (the brain runs `claude auth login`
/// or `codex login` with no window), and the panel follows it through `login.json`. The editor never sees a terminal.
fn login_screen(ui: &mut egui::Ui, p: &mut Panel, t: &Tokens) {
    let waiting = p.login_state == "waiting";
    let brain = p.login_for.clone();
    let (name, company) = login_names(&brain);
    ui.add_space((ui.available_height() * 0.12).min(48.0));
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
        avatar(ui.painter(), r.center(), 28.0, t);
        ui.add_space(12.0);
        ui.label(RichText::new(format!("Sign in to {name}")).font(font(16.0)).strong().color(t.text));
        ui.add_space(4.0);
        ui.label(
            RichText::new(if is_client() {
                format!("{} uses two AI brains: Claude for design work, ChatGPT for the rest.\nSign in to {name} once on this computer: it opens in your browser.", bot_name())
            } else {
                format!("Works with your own {name} account.\nSign in once on this computer: it opens in your browser.")
            })
                .font(font(12.0))
                .color(t.text_dim),
        );
        ui.add_space(16.0);
        if waiting {
            // what it waits for: Claude Code's install, the editor in the browser, or the brain's first answer
            let what = if p.login_detail.is_empty() { "Waiting for you in the browser…".to_string() } else { p.login_detail.clone() };
            ui.add(egui::Spinner::new().size(18.0).color(t.accent));
            ui.add_space(4.0);
            ui.label(RichText::new(&what).font(font(12.0)).color(t.text));
            ui.add_space(8.0);
            match login_step(&what) {
                Step::Install => {
                    ui.label(RichText::new("This can take a few minutes. The sign-in page then opens by itself.").font(font(12.0)).color(t.text_dim));
                }
                Step::Browser => {
                    let again = egui::Button::new(RichText::new("Open the sign-in page again").font(font(12.0))).corner_radius(8.0).min_size(vec2(220.0, 30.0));
                    let tip = "If the browser did not open, you closed it, or it shows a code to copy: starts the sign-in again";
                    if ui.add(again).on_hover_text(tip).clicked() {
                        p.start_login(&brain);
                    }
                }
                Step::Check => {}
            }
            ui.add_space(4.0);
            if ui.add(egui::Button::new(RichText::new("Cancel").font(font(12.0))).frame(false)).clicked() {
                p.flag("login_cancel");
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(POLL_SECS));
        } else {
            let b = egui::Button::new(RichText::new(format!("Log in with {name}")).font(font(13.5)).strong().color(Color32::WHITE))
                .fill(t.accent)
                .corner_radius(10.0)
                .min_size(vec2(220.0, 36.0));
            if ui.add(b).on_hover_text(format!("Opens {name}'s sign-in page in your browser")).clicked() {
                p.start_login(&brain);
            }
            if !p.login_detail.is_empty() {
                ui.add_space(8.0);
                let red = p.login_state == "error" || p.login_detail.to_lowercase().contains("try again");
                let c = if red { Color32::from_rgb(0xff, 0x4d, 0x5e) } else { t.text_dim };
                ui.label(RichText::new(&p.login_detail).font(font(11.5)).color(c));
            }
        }
        ui.add_space(18.0);
        ui.label(
            RichText::new(format!("Your password goes only to {company}'s own page.\nThe work done here counts toward your {name} plan."))
                .font(font(10.5))
                .color(t.text_faint),
        );
    });
}

/// What a sign-in under way waits for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// Claude Code's download, the first time on a computer.
    Install,
    /// The editor, in the browser.
    Browser,
    /// The brain's first answer, signed in.
    Check,
}

/// The step a sign-in is at, from what the brain says of it (`agent_login.py`).
fn login_step(detail: &str) -> Step {
    if detail.starts_with("Installing") {
        Step::Install
    } else if detail.starts_with("Signed in") {
        Step::Check
    } else {
        Step::Browser
    }
}

fn window(ctx: &egui::Context, p: &mut Panel) {
    let t = Tokens::of(&ctx.global_style().visuals);
    let frame = egui::Frame::window(&ctx.global_style()).corner_radius(14.0).inner_margin(Margin::symmetric(12, 10));
    let mut close = false;
    // a fixed size (its contents fill whatever height they are given, so a resizable window would keep growing),
    // above the robot button
    let screen = ctx.content_rect();
    let size = vec2(380.0_f32.min(screen.width() - 32.0), 580.0_f32.min(screen.height() - 120.0).max(300.0));
    let shown = egui::Window::new("Agent")
        .id(egui::Id::unique("adzim_panel"))
        .title_bar(false)
        .frame(frame)
        .fixed_size(size)
        .resizable(false)
        .collapsible(false)
        .pivot(Align2::RIGHT_BOTTOM)
        .default_pos(screen.right_bottom() - vec2(16.0, 80.0))
        // never over the robot button, even at a position remembered from an older panel
        .constrain_to(egui::Rect::from_min_max(screen.min, screen.max - vec2(0.0, ROBOT_H)))
        .show(ctx, |ui| {
            close = contents(ui, p, &t);
        });
    // Only the chat box keeps the keyboard here: a button, chip or menu in the panel that took focus when clicked would
    // otherwise leave the app's shortcuts (Undo among them) held back until the editor clicked the canvas.
    if let Some(area) = shown.map(|w| w.response.rect) {
        release_focus(ctx, area);
        // A click in the panel is for the Agent: the chat box takes the keys again. One outside is for the app.
        let clicked = ctx.input(|i| i.pointer.any_click().then(|| i.pointer.interact_pos()).flatten());
        if let Some(at) = clicked {
            p.want_input = area.contains(at) && !ctx.text_edit_focused();
        }
    }
    if !p.was_open {
        p.want_input = true; // just opened: ready to type in
    }
    if p.want_input && !p.needs_login() && !egui::Popup::is_any_open(ctx) {
        ctx.request_repaint();
    }
    if close {
        p.open = false;
        p.menu_open = false;
        p.input_focused = false;
    }
}

/// Gives up keyboard focus held by a widget inside `area` that is not a text field.
pub fn release_focus(ctx: &egui::Context, area: egui::Rect) {
    let Some(id) = ctx.memory(|m| m.focused()) else { return };
    if egui::TextEdit::load_state(ctx, id).is_some() {
        return;
    }
    if ctx.read_response(id).is_some_and(|r| area.contains(r.rect.center())) {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

/// Whether the editor is typing in the Adzim chat box: the app then runs none of the shortcuts those keys fired
/// (the panel is drawn after the app's interface, so the key stage can take its keys for the canvas's tools).
pub fn typing() -> bool {
    panel().lock().ok().and_then(|g| g.as_ref().map(|p| p.open && p.input_focused)).unwrap_or(false)
}

/// Undo or Redo pressed this frame, taken from the text field about to be drawn. An empty field has nothing of its own to
/// take back, so its caller runs the command on the document.
pub fn undo_key(ui: &egui::Ui) -> Option<&'static str> {
    ui.input_mut(|i| {
        if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) {
            Some("edit.redo")
        } else if i.consume_key(Modifiers::COMMAND, Key::Z) {
            Some("edit.undo")
        } else {
            None
        }
    })
}

/// The Undo or Redo pressed in the empty chat box since this was last asked: the command to run on the document.
pub fn take_undo() -> Option<&'static str> {
    panel().lock().ok().and_then(|mut g| g.as_mut().and_then(|p| p.undo.take()))
}

/// Whether ChatGPT was signed in to since this was last asked.
pub fn chatgpt_signed_in() -> bool {
    panel().lock().ok().and_then(|mut g| g.as_mut().map(|p| std::mem::take(&mut p.signed_in))).unwrap_or(false)
}

/// Opens the panel where `brain`, found signed out on this computer, is signed in to: its login screen when it is the one
/// in use, else the menu that lists both.
pub fn ask_sign_in(brain: &str) {
    let Ok(mut guard) = panel().lock() else { return };
    let Some(p) = guard.as_mut() else { return };
    p.open = true;
    if p.login_of(brain) != "waiting" {
        p.logins.insert(brain.to_string(), ("out".into(), String::new()));
        p.pick_login();
    }
    p.menu_open = !p.needs_login();
}

/// Draws the robot button and, when open, the panel. Call once per frame, after the app's own interface.
pub fn show(ctx: &egui::Context, app: &'static str) {
    let Ok(mut guard) = panel().lock() else { return };
    let p = guard.get_or_insert_with(|| Panel::new(app));
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::A))) {
        p.open = !p.open;
    }
    p.release_tick();
    if ctx.input(|i| i.pointer.any_pressed()) {
        p.keys_at_press = p.open && p.input_focused; // before the chat box sees the press
    }
    if p.open {
        p.ensure_brain();
        window(ctx, p);
    } else {
        ctx.data_mut(|d| d.remove::<egui::Rect>(egui::Id::unique("agent-panel-drop-rect")));
    }
    p.was_open = p.open;
    robot_button(ctx, p);
    if p.open || p.working() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(POLL_SECS));
    }
}

/// The robot that opens and closes the panel, and on its edge the sound switch. A click leaves neither with the keys: a
/// focused widget makes the app hold back every shortcut (Cmd+Z too).
fn robot_button(ctx: &egui::Context, p: &mut Panel) {
    let t = Tokens::of(&ctx.global_style().visuals);
    // each in an area of its own size, so what lies between them stays the app's
    let area = |id: &'static str, middle: Vec2, size: f32| {
        egui::Area::new(egui::Id::unique(id)).anchor(Align2::RIGHT_BOTTOM, middle + Vec2::splat(size / 2.0)).order(egui::Order::Foreground)
    };
    let robot_area = area("adzim_button", ROBOT_AT, ROBOT).show(ctx, |ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(ROBOT), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Agent"));
        robot(ui.painter(), rect.center(), ROBOT / 2.0, if resp.hovered() { t.accent_hover } else { t.accent });
        if p.working() {
            ui.painter().circle_filled(rect.right_top() + vec2(-4.0, 4.0), 4.5, Color32::from_rgb(0xff, 0xb0, 0x20));
        }
        if resp.has_focus() {
            ui.painter().circle_stroke(rect.center(), ROBOT / 2.0 + 1.0, Stroke::new(2.0, t.text));
        }
        if resp.clicked_by(egui::PointerButton::Primary) {
            resp.surrender_focus();
        }
        if resp.on_hover_text(format!("Agent ({SHORTCUT})")).clicked() {
            p.open = !p.open;
        }
    });
    let on = p.alerts.sound_on;
    let sound_area = area("adzim_sound", ROBOT_AT + SOUND_AT, SOUND_HIT).show(ctx, |ui| sound_switch(ui, on, &t));
    // above the robot, also once that was clicked
    ctx.set_sublayer(robot_area.response.layer_id, sound_area.response.layer_id);
    let sound = sound_area.inner;
    if sound.clicked() {
        p.alerts.set_sound(!on);
        ctx.request_repaint();
    }
    if sound.clicked_by(egui::PointerButton::Primary) {
        // the keys stay whose they were: the chat box's, or the app's
        sound.surrender_focus();
        p.want_input = p.open && p.keys_at_press;
    }
}

/// Reads what the brain wrote and notices the end of a run. Call in the app's logic, which runs before each frame and also
/// while the window is minimised or covered, when [`show`] does not.
pub fn tick(ctx: &egui::Context) {
    let Ok(mut guard) = panel().lock() else { return };
    let Some(p) = guard.as_mut() else { return };
    p.poll(false);
    if p.alerts.running().is_some() {
        p.ensure_brain(); // one that ended is started again and the run told as failed, also with the panel closed
    }
    p.alerts_tick(ctx);
    if p.working() || p.alerts.running().is_some() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(POLL_SECS));
    }
}

// ---- AiClient's "Update now" (Windows): the new installer is downloaded and checked here, the app closes (the editor
// can still save), and once it is gone the installer runs by itself (/SILENT: a progress window, no questions). It
// closes the other AiClient app if that is open, installs over this version and opens this app again (/RELAUNCH).

/// An update being installed: how much of the installer is here, it is ready (the app now closes), or what went wrong.
#[derive(Debug, Default)]
pub struct Install {
    pub pct: Option<f32>,
    pub ready: bool,
    pub error: String,
}

pub type InstallState = std::sync::Arc<std::sync::Mutex<Install>>;

/// Starts "Update now": downloads `installer` (`size` bytes, `sha256` from latest.json) in the background, checks it,
/// and leaves a hidden PowerShell waiting for this process to end, which then runs it and reopens `app`.
pub fn start_install(installer: String, sha256: String, size: u64, version: String, app: String) -> InstallState {
    let state: InstallState = std::sync::Arc::default();
    let st = state.clone();
    let fail = move |st: &InstallState, e: String| {
        if let Ok(mut s) = st.lock() {
            s.error = e;
        }
    };
    let _ = std::thread::Builder::new().name("aiclient-install".into()).spawn(move || {
        let safe = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').collect::<String>();
        let dest = std::env::temp_dir().join(format!("AiClient-Setup-{}.exe", safe(&version)));
        let _ = std::fs::remove_file(&dest);
        let mut c = std::process::Command::new("curl");
        c.args(["-fsSL", "--max-time", "1800", "-o"]).arg(&dest).arg(&installer).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let Ok(mut child) = install_no_window(&mut c).spawn() else { return fail(&st, "Could not start the download (curl).".into()) };
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => {
                    let got = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
                    if let Ok(mut s) = st.lock() {
                        s.pct = (size > 0).then(|| (got as f32 / size as f32).min(1.0));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
                Err(e) => return fail(&st, format!("The download stopped: {e}")),
            }
        };
        if !status.success() {
            return fail(&st, "The download did not finish. Check the internet connection and try again.".into());
        }
        // the file is the one latest.json names (its SHA-256), not a broken or swapped download
        let q = |s: &str| s.replace('\'', "''");
        let path = dest.to_string_lossy().to_string();
        if !sha256.is_empty() {
            let mut h = std::process::Command::new("powershell.exe");
            h.args(["-NoProfile", "-Command", &format!("(Get-FileHash -LiteralPath '{}' -Algorithm SHA256).Hash", q(&path))]);
            let got = install_no_window(&mut h).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            if !got.eq_ignore_ascii_case(sha256.trim()) {
                let _ = std::fs::remove_file(&dest);
                return fail(&st, "The downloaded update did not match its checksum, so it was not installed.".into());
            }
        }
        let script = format!(
            "Wait-Process -Id {} -ErrorAction SilentlyContinue; Start-Sleep -Seconds 2; Start-Process -FilePath '{}' -ArgumentList '/SILENT','/SUPPRESSMSGBOXES','/NORESTART','/CLOSEAPPLICATIONS','/RELAUNCH=\"{}\"'",
            std::process::id(),
            q(&path),
            q(&app).replace('"', "")
        );
        let mut w = std::process::Command::new("powershell.exe");
        w.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        match install_no_window(&mut w).spawn() {
            Ok(_) => {
                if let Ok(mut s) = st.lock() {
                    s.pct = Some(1.0);
                    s.ready = true;
                }
            }
            Err(e) => fail(&st, format!("Could not start the installer: {e}")),
        }
    });
    state
}

/// Hides the console window of a program started for the update (Windows).
fn install_no_window(c: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// "Update now" is offered: Windows (the installer is a Windows program) and a latest.json that names the installer.
pub fn can_install(installer: &str) -> bool {
    cfg!(windows) && installer.starts_with("https://")
}

#[cfg(test)]
mod runs_tests;
#[cfg(test)]
mod typing_tests;
