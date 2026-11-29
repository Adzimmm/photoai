//! Adzim panel (AdzimKraf fork-only, not upstream): a chat with Adzim, the AI that edits what this app has open.
//! The same file is in FotoKraf, VektorKraf and SuaraKraf; it needs only egui and serde_json, and keeps its own
//! state, so each app calls one function per frame: `adzim_panel::show(ctx, "FotoKraf")`.
//!
//! The panel has no AI in it. The brain (`Resources/adzim/kraf_otak.py`, started here the first time the panel opens,
//! ending with the app) asks Claude Code or Codex, which edit the document through the app's own MCP server over its
//! control channel (the launcher starts the app with that channel and its token). They talk through files in
//! `~/Library/Application Support/<App>/adzim/`:
//! - `inbox/<id>.json`  the panel's messages {"id", "text", "files", "t"} (written whole, then renamed in)
//! - `state.json`       the brain's {"lines": [{"who": "me"|"adzim"|"note", "text", "id"?}], "busy", "status"}
//! - `settings.json`    {"brain": "claude"|"chatgpt"}, written by the panel
//! - `stop`, `clear`    present once: stop the answer being made / start a new conversation
//!
//! The "A" button at the bottom right, or ⌘⇧A, opens and closes it.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use egui::{Align2, Color32, CornerRadius, Key, KeyboardShortcut, Margin, Modifiers, RichText, vec2};
use serde_json::{Value, json};

const BRAINS: &[(&str, &str)] = &[("claude", "Claude"), ("chatgpt", "ChatGPT")];
const POLL_SECS: f32 = 0.4;

struct Line {
    who: String,
    text: String,
}

struct Panel {
    app: &'static str,
    dir: PathBuf,
    open: bool,
    input: String,
    files: Vec<String>,
    lines: Vec<Line>,
    pending: Vec<(String, String)>,
    busy: bool,
    status: String,
    brain: String,
    state_mtime: Option<SystemTime>,
    last_poll: Option<Instant>,
    child: Option<std::process::Child>,
    started: Option<Instant>,
    note: String,
    picked: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    scroll_down: bool,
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

fn now_ms() -> u128 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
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
        let brain = std::fs::read_to_string(dir.join("settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v["brain"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "claude".into());
        let mut p = Self {
            app,
            dir,
            open: false,
            input: String::new(),
            files: Vec::new(),
            lines: Vec::new(),
            pending: Vec::new(),
            busy: false,
            status: String::new(),
            brain,
            state_mtime: None,
            last_poll: None,
            child: None,
            started: None,
            note: String::new(),
            picked: None,
            scroll_down: true,
        };
        p.poll(true);
        p
    }

    /// Starts the brain if it is not running (at most once every 10 s).
    fn ensure_brain(&mut self) {
        if let Some(c) = &mut self.child {
            match c.try_wait() {
                Ok(None) => return,
                _ => self.child = None,
            }
        }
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
                for p in paths {
                    if !self.files.contains(&p) && self.files.len() < 10 {
                        self.files.push(p);
                    }
                }
                self.picked = None;
            }
        }
        let path = self.dir.join("state.json");
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime.is_none() || mtime == self.state_mtime {
            return;
        }
        let Some(v) = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return };
        self.state_mtime = mtime;
        let lines: Vec<Line> = v["lines"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|l| Line { who: l["who"].as_str().unwrap_or("adzim").into(), text: l["text"].as_str().unwrap_or("").into() })
                    .collect()
            })
            .unwrap_or_default();
        let ids: Vec<&str> = v["lines"].as_array().map(|a| a.iter().filter_map(|l| l["id"].as_str()).collect()).unwrap_or_default();
        self.pending.retain(|(id, _)| !ids.contains(&id.as_str()));
        if lines.len() != self.lines.len() {
            self.scroll_down = true;
        }
        self.lines = lines;
        self.busy = v["busy"].as_bool().unwrap_or(false);
        self.status = v["status"].as_str().unwrap_or("").into();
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
                let shown = if self.files.is_empty() { text } else { format!("{text}\n📎 {} file(s)", self.files.len()) };
                self.pending.push((id, shown));
                self.input.clear();
                self.files.clear();
                self.scroll_down = true;
            }
            Err(e) => self.note = format!("Could not send: {e}"),
        }
    }

    fn flag(&self, name: &str) {
        let _ = std::fs::write(self.dir.join(name), b"1");
    }

    fn set_brain(&mut self, brain: &str) {
        self.brain = brain.into();
        let _ = write_atomic(&self.dir.join("settings.json"), &json!({"brain": brain}).to_string());
    }

    fn pick_files(&mut self) {
        if self.picked.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.picked = Some(rx);
        let app = self.app;
        std::thread::spawn(move || {
            let script = format!(
                "set fs to choose file with prompt \"Files for Adzim ({app})\" with multiple selections allowed\nset out to \"\"\nrepeat with f in fs\nset out to out & POSIX path of f & linefeed\nend repeat\nreturn out"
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

fn bubble(ui: &mut egui::Ui, who: &str, text: &str, accent: Color32) {
    let me = who == "me";
    let note = who == "note";
    let visuals = ui.visuals().clone();
    let fill = if me {
        accent.gamma_multiply(0.35)
    } else if note {
        Color32::TRANSPARENT
    } else {
        visuals.faint_bg_color
    };
    let layout = if me { egui::Layout::right_to_left(egui::Align::TOP) } else { egui::Layout::left_to_right(egui::Align::TOP) };
    ui.with_layout(layout, |ui| {
        let max = ui.available_width() * 0.85;
        egui::Frame::new().fill(fill).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_max_width(max);
            let rt = RichText::new(text);
            let rt = if note { rt.italics().weak() } else { rt };
            ui.add(egui::Label::new(rt).wrap().selectable(true));
        });
    });
    ui.add_space(4.0);
}

fn window(ctx: &egui::Context, p: &mut Panel) {
    let accent = Color32::from_rgb(0x2f, 0x7b, 0xf5);
    let mut open = p.open;
    egui::Window::new(RichText::new(format!("Adzim · {}", display(p.app))).strong())
        .id(egui::Id::new("adzim_panel"))
        .open(&mut open)
        .default_size(vec2(360.0, 520.0))
        .min_width(280.0)
        .min_height(300.0)
        .resizable(true)
        .collapsible(false)
        .pivot(Align2::RIGHT_BOTTOM)
        .default_pos(ctx.content_rect().right_bottom() - vec2(16.0, 64.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let label = BRAINS.iter().find(|b| b.0 == p.brain).map_or("Claude", |b| b.1);
                let mut pick = None;
                egui::ComboBox::from_id_salt("adzim_brain").selected_text(label).show_ui(ui, |ui| {
                    for (id, name) in BRAINS {
                        if ui.selectable_label(p.brain == *id, *name).clicked() {
                            pick = Some(*id);
                        }
                    }
                });
                if let Some(b) = pick {
                    p.set_brain(b);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("New chat").on_hover_text("Start a new conversation").clicked() {
                        p.flag("clear");
                        p.pending.clear();
                    }
                });
            });
            ui.separator();
            let bottom = 96.0 + if p.files.is_empty() { 0.0 } else { 22.0 };
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height((ui.available_height() - bottom).max(80.0))
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if p.lines.is_empty() && p.pending.is_empty() {
                        ui.add_space(8.0);
                        ui.label(RichText::new(format!("Ask Adzim to edit what {} has open. Bahasa Melayu or English.", display(p.app))).weak());
                    }
                    for l in &p.lines {
                        bubble(ui, &l.who, &l.text, accent);
                    }
                    for (_, text) in &p.pending {
                        bubble(ui, "me", text, accent);
                    }
                    if p.scroll_down {
                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        p.scroll_down = false;
                    }
                });
            let line = if !p.note.is_empty() {
                p.note.clone()
            } else if p.busy || !p.pending.is_empty() {
                if p.status.is_empty() { "Adzim is thinking…".into() } else { p.status.clone() }
            } else {
                String::new()
            };
            ui.horizontal(|ui| {
                if p.busy || !p.pending.is_empty() {
                    ui.spinner();
                }
                ui.label(RichText::new(line).small().weak());
            });
            if !p.files.is_empty() {
                let mut remove = None;
                ui.horizontal_wrapped(|ui| {
                    for (i, f) in p.files.iter().enumerate() {
                        let name = std::path::Path::new(f).file_name().map_or(f.clone(), |n| n.to_string_lossy().into_owned());
                        if ui.small_button(format!("📎 {name} ✕")).on_hover_text(f).clicked() {
                            remove = Some(i);
                        }
                    }
                });
                if let Some(i) = remove {
                    p.files.remove(i);
                }
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
            let edit = ui.add(
                egui::TextEdit::multiline(&mut p.input)
                    .id(egui::Id::new("adzim_input"))
                    .hint_text("Message Adzim… (Enter sends, Shift+Enter new line)")
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if edit.has_focus() && enter {
                while p.input.ends_with('\n') {
                    p.input.pop();
                }
                p.send();
            }
            ui.horizontal(|ui| {
                if ui.button("＋").on_hover_text("Attach files (pictures, sound, documents)").clicked() {
                    p.pick_files();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if p.busy {
                        if ui.button("■ Stop").clicked() {
                            p.flag("stop");
                        }
                    } else if ui.add_enabled(!p.input.trim().is_empty() || !p.files.is_empty(), egui::Button::new("Send ➤")).clicked() {
                        p.send();
                    }
                });
            });
        });
    p.open = open;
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
    egui::Area::new(egui::Id::new("adzim_button"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-14.0, -34.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let size = vec2(34.0, 34.0);
            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
            let fill = if resp.hovered() { Color32::from_rgb(0x46, 0x8c, 0xff) } else { Color32::from_rgb(0x2f, 0x7b, 0xf5) };
            ui.painter().circle_filled(rect.center(), 16.0, fill);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "A", egui::FontId::proportional(17.0), Color32::WHITE);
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
