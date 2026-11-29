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
//! - `state.json`       the brain's {"lines": [{"who": "me"|"adzim"|"note", "text", "files"?, "id"?}], "busy", "status"}
//! - `settings.json`    {"brain": "claude"|"chatgpt", "model": {brain: id}, "effort": {brain: level}}, by the panel
//! - `models.json`      the brain's catalog {brain: [{"id", "label", "efforts": [..]}]}, for the pickers
//! - `stop`, `clear`    present once: stop the answer being made / start a new conversation
//!
//! The "A" button at the bottom right, or ⌘⇧A, opens and closes it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Key, KeyboardShortcut, Layout, Margin, Modifiers, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, pos2, vec2,
};
use serde_json::{Value, json};

const BRAINS: [(&str, &str); 2] = [("claude", "Claude"), ("chatgpt", "ChatGPT")];
const POLL_SECS: f32 = 0.4;
const INPUT_MAX_LINES: usize = 6;
const MAX_FILES: usize = 10;

/// Claude Code's model aliases and effort levels (Codex's come from the brain's `models.json`).
const CLAUDE_MODELS: [(&str, &str); 4] = [("fable", "Fable 5.2"), ("opus", "Opus 5.5"), ("sonnet", "Sonnet 5.5"), ("haiku", "Haiku 5.5")];
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The colours, from the app's own theme plus Adzim's blue (the "A" button's).
#[derive(Clone, Copy)]
struct Tokens {
    accent: Color32,
    accent_hover: Color32,
    text: Color32,
    text_dim: Color32,
    text_faint: Color32,
    well: Color32,
    field_bg: Color32,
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
}

static PANEL: Mutex<Option<Panel>> = Mutex::new(None);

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

fn data_dir(app: &str) -> PathBuf {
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

/// `Contents/Resources/adzim/kraf_otak.py` beside the running app, or `ADZIM_OTAK` (a build run from the repo).
fn brain_script() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ADZIM_OTAK").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.parent()?.join("Resources/adzim/kraf_otak.py");
    p.is_file().then_some(p)
}

impl Panel {
    fn new(app: &'static str) -> Self {
        let dir = data_dir(app);
        let _ = std::fs::create_dir_all(dir.join("inbox"));
        let s = read_json(&dir.join("settings.json")).unwrap_or(Value::Null);
        let brain = s["brain"].as_str().filter(|b| BRAINS.iter().any(|(id, _)| id == b)).unwrap_or("claude").to_string();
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
            dir,
        };
        p.poll(true);
        p
    }

    fn brain_label(&self) -> &'static str {
        BRAINS.iter().find(|(id, _)| *id == self.brain).map_or("Claude", |(_, l)| *l)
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
        self.child = None;
        if self.started.is_some_and(|t| t.elapsed().as_secs() < 10) {
            return;
        }
        self.started = Some(Instant::now());
        let Some(script) = brain_script() else {
            self.note = format!("{}'s Adzim brain is missing (Resources/adzim/kraf_otak.py)", display(self.app));
            return;
        };
        let log = std::fs::File::create(self.dir.join("otak.log")).ok();
        // python3 from the PATH the launcher set (Homebrew's first)
        let mut cmd = std::process::Command::new("python3");
        cmd.arg("-I").arg(script).env("ADZIM_DIR", &self.dir).env("ADZIM_APP", self.app).env("ADZIM_PPID", std::process::id().to_string());
        cmd.stdin(std::process::Stdio::null());
        if let Some(log) = log {
            if let Ok(err) = log.try_clone() {
                cmd.stderr(err);
            }
            cmd.stdout(log);
        }
        match cmd.spawn() {
            Ok(c) => {
                self.child = Some(c);
                self.note.clear();
            }
            Err(e) => self.note = format!("Could not start Adzim's brain: {e}"),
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
            }
            Err(e) => self.note = format!("Could not send: {e}"),
        }
    }

    fn flag(&self, name: &str) {
        let _ = std::fs::write(self.dir.join(name), b"1");
    }

    fn pick_files(&mut self) {
        if self.picked.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.picked = Some(rx);
        let app = display(self.app).to_string();
        std::thread::spawn(move || {
            let script = format!(
                "set fs to choose file with prompt \"References for Adzim ({app})\" with multiple selections allowed\nset out to \"\"\nrepeat with f in fs\nset out to out & POSIX path of f & linefeed\nend repeat\nreturn out"
            );
            let out = std::process::Command::new("/usr/bin/osascript").arg("-e").arg(script).output();
            let paths = out
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect())
                .unwrap_or_default();
            let _ = tx.send(paths);
        });
    }
}

/// Adzim's round mark: the accent disc with an "A".
fn avatar(p: &egui::Painter, center: Pos2, r: f32, t: &Tokens) {
    p.circle_filled(center, r, t.accent);
    p.text(center, Align2::CENTER_CENTER, "A", font(r * 1.05), Color32::WHITE);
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

    // ---- header: the mark (its menu), the name and the status, the brain switch, close
    let seg: Vec<(&str, &str, std::sync::Arc<egui::Galley>)> =
        BRAINS.iter().map(|(id, l)| (*id, *l, ui.painter().layout_no_wrap((*l).to_string(), font(11.5), Color32::WHITE))).collect();
    let seg_w: f32 = seg.iter().map(|(_, _, g)| g.size().x + 20.0).sum();
    let close_w = 26.0;
    let stacked = width < seg_w + close_w + 170.0;
    let (block, _) = ui.allocate_exact_size(vec2(width, if stacked { 76.0 } else { 44.0 }), Sense::hover());
    let head = Rect::from_min_size(block.min, vec2(width, 44.0));
    let mark_c = pos2(head.min.x + 17.0, head.center().y);
    avatar(ui.painter(), mark_c, 17.0, t);
    let mark_resp = ui.interact(Rect::from_center_size(mark_c, vec2(40.0, 40.0)), ui.id().with("adzim-menu"), Sense::click()).on_hover_text("Adzim menu");
    if mark_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let menu_opened_now = mark_resp.clicked() && !p.menu_open;
    if mark_resp.clicked() {
        p.menu_open = !p.menu_open;
    }
    // close, at the far right
    let close_r = Rect::from_center_size(pos2(head.max.x - close_w / 2.0, head.center().y), vec2(22.0, 22.0));
    let close_resp = ui.interact(close_r, ui.id().with("adzim-close"), Sense::click()).on_hover_text("Close (⌘⇧A)");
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
    let working = p.busy || !p.pending.is_empty();
    let running = p.brain_running();
    let (dot, words) = if !p.note.is_empty() {
        (Color32::from_rgb(0xff, 0x4d, 0x5e), short(&p.note, 60))
    } else if working {
        (t.accent_hover, if p.status.is_empty() { "Working…".to_string() } else { p.status.clone() })
    } else if running {
        (Color32::from_rgb(0x3f, 0xd0, 0x8a), format!("{} · Ready", p.brain_label()))
    } else {
        (t.text_faint, format!("{} · starts with your first message", p.brain_label()))
    };
    // the brain switch: one pill, the picked half filled; left of close, or under the name when stacked
    let pill = if stacked {
        Rect::from_min_size(pos2(head.min.x, head.max.y + 4.0), vec2(seg_w + 4.0, 26.0))
    } else {
        Rect::from_min_size(pos2(close_r.min.x - 8.0 - seg_w - 4.0, head.center().y - 13.0), vec2(seg_w + 4.0, 26.0))
    };
    ui.painter().rect_filled(pill, 13.0, t.well);
    ui.painter().rect_stroke(pill, 13.0, Stroke::new(1.0, t.border), StrokeKind::Inside);
    let mut x = pill.min.x + 2.0;
    let mut pick_brain = None;
    for (id, label, g) in seg {
        let r = Rect::from_min_size(pos2(x, pill.min.y + 2.0), vec2(g.size().x + 20.0, 22.0));
        let resp = ui.interact(r, ui.id().with(("adzim-brain", id)), Sense::click()).on_hover_text(format!("Adzim's brain: {label}"));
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
    }
    let text_x = head.min.x + 42.0;
    let right = if stacked { close_r.min.x - 6.0 } else { pill.min.x - 8.0 };
    let pc = ui.painter().with_clip_rect(Rect::from_min_max(pos2(text_x, head.min.y), pos2(right, head.max.y)));
    pc.text(pos2(text_x, head.center().y - 8.0), Align2::LEFT_CENTER, "Adzim", font(14.5), t.text);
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
                    ui.label(RichText::new("Adzim").font(font(13.0)).strong().color(t.text));
                    ui.add_space(6.0);
                    let b = egui::Button::new(RichText::new("New conversation").font(font(12.0))).corner_radius(8.0).min_size(vec2(ui.available_width(), 26.0));
                    if ui.add_enabled(!p.busy, b).on_hover_text("Clear this chat and start fresh").clicked() {
                        new_chat = true;
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Adzim edits what {} has open. Finished files go to ~/Adzim/{}.", display(p.app), display(p.app)))
                            .font(font(11.0))
                            .color(t.text_dim),
                    );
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

    // ---- the composer's height first, so the conversation takes the rest
    let lines = p.input.split('\n').count().clamp(1, INPUT_MAX_LINES);
    let row_h = 18.0;
    let input_h = lines as f32 * row_h + 10.0;
    let chips_h = if p.files.is_empty() { 0.0 } else { 30.0 };
    let composer_h = if p.composer_h > 0.0 { p.composer_h } else { input_h.max(32.0) + chips_h + 18.0 };
    let list_h = (ui.available_height() - composer_h - 10.0).max(48.0);
    let roomy = list_h > 230.0;

    // ---- the conversation
    let mut suggestion = None;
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
                    ui.label(RichText::new("Hi, I'm Adzim").font(font(16.0)).strong().color(t.text));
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
                            let s = if p.status.is_empty() { "Thinking…" } else { p.status.as_str() };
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
                                .hint_text("Message Adzim…  (Shift+Enter for a new line)"),
                        )
                    })
                    .inner
            })
            .inner;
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
            // model
            let models = p.models();
            let cur = p.model_id();
            let cur_label = models.iter().find(|m| m.id == cur).map_or_else(|| "Default model".to_string(), |m| m.label.clone());
            let mut pick_model = None;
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
                .on_hover_text(format!("{} model for Adzim", p.brain_label()));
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
                .on_hover_text("Effort: how deeply Adzim thinks (higher = more careful, slower)");
            if let Some(e) = pick_effort {
                if e.is_empty() {
                    p.effort.remove(&p.brain);
                } else {
                    p.effort.insert(p.brain.clone(), e);
                }
                p.save_settings();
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

fn window(ctx: &egui::Context, p: &mut Panel) {
    let t = Tokens::of(&ctx.global_style().visuals);
    let frame = egui::Frame::window(&ctx.global_style()).corner_radius(14.0).inner_margin(Margin::symmetric(12, 10));
    let mut close = false;
    // a fixed size (its contents fill whatever height they are given, so a resizable window would keep growing),
    // above the "A" button
    let screen = ctx.content_rect();
    let size = vec2(380.0_f32.min(screen.width() - 32.0), 580.0_f32.min(screen.height() - 120.0).max(300.0));
    egui::Window::new("Adzim")
        .id(egui::Id::unique("adzim_panel"))
        .title_bar(false)
        .frame(frame)
        .fixed_size(size)
        .resizable(false)
        .collapsible(false)
        .pivot(Align2::RIGHT_BOTTOM)
        .default_pos(screen.right_bottom() - vec2(16.0, 80.0))
        // never over the round A button, even at a position remembered from an older panel
        .constrain_to(egui::Rect::from_min_max(screen.min, screen.max - vec2(0.0, 64.0)))
        .show(ctx, |ui| {
            close = contents(ui, p, &t);
        });
    if close {
        p.open = false;
        p.menu_open = false;
    }
}

/// Draws the "A" button and, when open, the panel. Call once per frame, after the app's own interface.
pub fn show(ctx: &egui::Context, app: &'static str) {
    let Ok(mut guard) = PANEL.lock() else { return };
    let p = guard.get_or_insert_with(|| Panel::new(app));
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::A))) {
        p.open = !p.open;
    }
    p.poll(false);
    if p.open {
        p.ensure_brain();
        window(ctx, p);
    }
    let busy = p.busy || !p.pending.is_empty();
    let t = Tokens::of(&ctx.global_style().visuals);
    egui::Area::new(egui::Id::unique("adzim_button"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-14.0, -34.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
            let fill = if resp.hovered() { t.accent_hover } else { t.accent };
            ui.painter().circle_filled(rect.center(), 16.0, fill);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "A", font(17.0), Color32::WHITE);
            if busy {
                ui.painter().circle_filled(rect.right_top() + vec2(-4.0, 4.0), 4.5, Color32::from_rgb(0xff, 0xb0, 0x20));
            }
            if resp.on_hover_text("Adzim (⌘⇧A)").clicked() {
                p.open = !p.open;
            }
        });
    if p.open || busy {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(POLL_SECS));
    }
}
