//! Generative Fill (AdzimKraf): with a selection, the Contextual Task Bar's "Generative fill" asks for a prompt, sends
//! the selection's surroundings and its mask to ChatGPT's image generation (the Codex CLI on the editor's own ChatGPT
//! sign-in), and puts the picture back as a new layer masked to the selection (Edit › Paste Special › Paste Into), so
//! only the selected pixels change. An empty prompt removes what is selected and fills it from its surroundings.
//!
//! The generation runs on its own thread (it takes about a minute); the editor keeps working meanwhile. The result goes
//! to the document it was made for, at the place it was made for, even if the selection changed since.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use photocraft_geom::Rect;
use serde_json::json;

use crate::PhotocraftApp;

/// The longest side sent to ChatGPT: the model works near 1.5 MP, so more is only a slower upload.
const MAX_SIDE: u32 = 1536;

struct Job {
    rx: Receiver<Result<PathBuf, String>>,
    doc: u64,
    rect: Rect,
    prompt: String,
    started: Instant,
    pid: Arc<Mutex<Option<u32>>>,
}

#[derive(Default)]
struct State {
    /// The prompt row is shown in the task bar (after "Generative fill" was clicked).
    editing: bool,
    prompt: String,
    /// Focus the prompt on the next draw.
    focus: bool,
    /// The prompt has keyboard focus: the app's shortcuts leave its keys alone (see `framework_before_input`).
    typing: bool,
    job: Option<Job>,
    /// The last generation's prompt, for "Generate again".
    last: Option<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the Generative Fill prompt has keyboard focus: keys typed there run no app shortcut.
pub fn typing() -> bool {
    state().typing
}

/// Whether the active document has a selection Generative Fill can use.
fn has_selection(app: &PhotocraftApp) -> bool {
    app.session.active().is_some_and(|st| st.doc.selection.as_ref().is_some_and(|s| !s.content_bounds().intersect(&st.doc.bounds()).is_empty()))
}

/// The task bar's Generative Fill controls, before its other buttons. Returns true when it took the whole bar (the
/// prompt row or the progress row), so the caller draws no other buttons.
pub fn controls(app: &mut PhotocraftApp, ui: &mut egui::Ui) -> bool {
    let running = state().job.as_ref().map(|j| (j.prompt.clone(), j.started.elapsed().as_secs()));
    if let Some((prompt, secs)) = running {
        ui.add(egui::Spinner::new().size(16.0));
        let what = if prompt.is_empty() { "Removing".to_string() } else { format!("Generating \u{201c}{}\u{201d}", short(&prompt, 40)) };
        ui.label(format!("{what} with ChatGPT\u{2026} {secs}s"));
        if ui.button("Cancel").clicked() {
            cancel();
        }
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        return true;
    }
    if !has_selection(app) {
        let mut s = state();
        s.editing = false;
        s.typing = false;
        return false;
    }
    let editing = state().editing;
    if !editing {
        let label = egui::RichText::new("\u{2728} Generative fill");
        if ui.button(label).on_hover_text("Fill the selection with ChatGPT's image generation").clicked() {
            let mut s = state();
            s.editing = true;
            s.focus = true;
        }
        let last = state().last.clone();
        if let Some(last) = last
            && ui.button("\u{21bb}").on_hover_text(format!("Generate again: \u{201c}{}\u{201d}", short(&last, 60))).clicked()
        {
            start(app, last);
        }
        return false;
    }
    // the prompt row
    let mut s = state();
    let mut prompt = std::mem::take(&mut s.prompt);
    let focus = std::mem::take(&mut s.focus);
    drop(s);
    let resp = ui.add(
        egui::TextEdit::singleline(&mut prompt)
            .hint_text("Add, remove or replace\u{2026} (empty: remove)")
            .desired_width(280.0),
    );
    if focus {
        resp.request_focus();
    }
    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape)) && (resp.has_focus() || resp.lost_focus());
    let generate = ui.button(egui::RichText::new("Generate").strong()).clicked() || enter;
    let close = ui.button("\u{2715}").on_hover_text("Close").clicked() || escape;
    let mut s = state();
    s.typing = resp.has_focus();
    s.prompt = prompt.clone();
    if close {
        s.editing = false;
        s.typing = false;
    }
    drop(s);
    if generate {
        start(app, prompt.trim().to_string());
    }
    true
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect::<String>() + "\u{2026}" }
}

fn cancel() {
    let mut s = state();
    if let Some(job) = s.job.take()
        && let Some(pid) = *job.pid.lock().unwrap_or_else(|e| e.into_inner())
    {
        kill(pid);
    }
}

#[cfg(unix)]
fn kill(pid: u32) {
    let _ = std::process::Command::new("/bin/kill").arg(pid.to_string()).status();
}

#[cfg(windows)]
fn kill(pid: u32) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x0800_0000).status();
}

fn notify(app: &mut PhotocraftApp, msg: impl Into<String>, error: bool) {
    app.ui.status = msg.into();
    app.ui.status_error = error;
}

/// Sends the selection to ChatGPT. The pixels and the mask are taken now, on this thread; the generation runs on its own.
fn start(app: &mut PhotocraftApp, prompt: String) {
    match prepare(app) {
        Ok((doc, rect, dir)) => {
            let (tx, rx) = std::sync::mpsc::channel();
            let pid = Arc::new(Mutex::new(None));
            let (p, d, pid2) = (prompt.clone(), dir.clone(), pid.clone());
            std::thread::spawn(move || {
                let _ = tx.send(generate(&p, &d, &pid2));
            });
            let mut s = state();
            s.job = Some(Job { rx, doc, rect, prompt: prompt.clone(), started: Instant::now(), pid });
            s.editing = false;
            s.typing = false;
            s.last = Some(prompt);
            drop(s);
            notify(app, "Generative fill: sent to ChatGPT", false);
        }
        Err(e) => notify(app, format!("Generative fill: {e}"), true),
    }
}

/// Writes `source.png` (the composite around the selection) and `mask.png` (white where the selection is) to a new
/// folder, and returns the document, the area they cover and the folder.
fn prepare(app: &PhotocraftApp) -> Result<(u64, Rect, PathBuf), String> {
    let st = app.session.active().ok_or("open an image first")?;
    let doc = &st.doc;
    if doc.mode != photocraft_doc::ColorMode::Rgb {
        return Err("it works on RGB images (Image \u{203a} Mode \u{203a} RGB Color)".into());
    }
    let sel = doc.selection.as_ref().ok_or("make a selection first")?;
    let canvas = doc.bounds();
    let b = sel.content_bounds().intersect(&canvas);
    if b.is_empty() {
        return Err("the selection is outside the canvas".into());
    }
    // the selection with room around it, so the picture continues its surroundings
    let pad = (b.width().max(b.height()) as f32 * 0.35) as i32 + 32;
    let r = Rect::new(b.x0 - pad, b.y0 - pad, b.x1 + pad, b.y1 + pad).intersect(&canvas);
    let (w, h) = (r.width() as u32, r.height() as u32);
    let k = (MAX_SIDE as f32 / w.max(h) as f32).min(1.0);
    let (ow, oh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));

    let buf = photocraft_compose::render(doc, r);
    let mut rgba = Vec::with_capacity(buf.px.len() * 4);
    for px in &buf.px {
        // straight alpha; a transparent area goes to ChatGPT as white
        let a = px[3].clamp(0.0, 1.0);
        for c in &px[..3] {
            rgba.push(((c.clamp(0.0, 1.0) * a + (1.0 - a)) * 255.0).round() as u8);
        }
        rgba.push(255);
    }
    let mask: Vec<u8> = photocraft_algo::selection::mask_from_surface(Some(sel), r)
        .iter()
        .flat_map(|v| {
            let g = if *v >= 0.5 { 255 } else { 0 };
            [g, g, g, 255]
        })
        .collect();

    let dir = std::env::temp_dir().join("photoai-generative-fill").join(format!("{}", SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis())));
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make a work folder: {e}"))?;
    write_png(&dir.join("source.png"), &resize(&rgba, w, h, ow, oh), ow, oh)?;
    write_png(&dir.join("mask.png"), &resize(&mask, w, h, ow, oh), ow, oh)?;
    Ok((doc.id.0, r, dir))
}

fn write_png(path: &Path, rgba: &[u8], w: u32, h: u32) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())
}

/// The picture at `path` as RGBA8.
fn read_png(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    let mut dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?));
    dec.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut rd = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; rd.output_buffer_size().ok_or("the picture is too big")?];
    let info = rd.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    let n = (w * h) as usize;
    let out = match info.color_type {
        png::ColorType::Rgba => buf[..n * 4].to_vec(),
        png::ColorType::Rgb => buf[..n * 3].chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf[..n * 2].chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => buf[..n].iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::Indexed => return Err("unexpected indexed picture".into()),
    };
    Ok((out, w, h))
}

/// RGBA8 resampled to `dw`×`dh`: an area average where it shrinks, bilinear where it grows.
fn resize(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if (sw, sh) == (dw, dh) {
        return src.to_vec();
    }
    let (fx, fy) = (sw as f32 / dw as f32, sh as f32 / dh as f32);
    let at = |x: u32, y: u32, c: usize| src[((y * sw + x) * 4) as usize + c] as f32;
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        for x in 0..dw {
            let o = ((y * dw + x) * 4) as usize;
            if fx > 1.0 || fy > 1.0 {
                let (x0, x1) = ((x as f32 * fx) as u32, (((x + 1) as f32 * fx).ceil() as u32).clamp(1, sw));
                let (y0, y1) = ((y as f32 * fy) as u32, (((y + 1) as f32 * fy).ceil() as u32).clamp(1, sh));
                let (x0, y0) = (x0.min(x1 - 1), y0.min(y1 - 1));
                let n = ((x1 - x0) * (y1 - y0)) as f32;
                for c in 0..4 {
                    let mut sum = 0.0;
                    for yy in y0..y1 {
                        for xx in x0..x1 {
                            sum += at(xx, yy, c);
                        }
                    }
                    out[o + c] = (sum / n).round() as u8;
                }
            } else {
                let sx = ((x as f32 + 0.5) * fx - 0.5).clamp(0.0, (sw - 1) as f32);
                let sy = ((y as f32 + 0.5) * fy - 0.5).clamp(0.0, (sh - 1) as f32);
                let (x0, y0) = (sx.floor() as u32, sy.floor() as u32);
                let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
                let (tx, ty) = (sx - x0 as f32, sy - y0 as f32);
                for c in 0..4 {
                    let top = at(x0, y0, c) * (1.0 - tx) + at(x1, y0, c) * tx;
                    let bot = at(x0, y1, c) * (1.0 - tx) + at(x1, y1, c) * tx;
                    out[o + c] = (top * (1.0 - ty) + bot * ty).round() as u8;
                }
            }
        }
    }
    out
}

/// Where Codex is: the PATH a Mac app gets has no Homebrew or ~/.local/bin, so those come first.
fn codex_command() -> std::process::Command {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = vec![home.join(".local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into(), home.join(".npm-global/bin")];
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }
    dirs.extend(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    let path = std::env::join_paths(&dirs).unwrap_or_default();
    let names: &[&str] = if cfg!(windows) { &["codex.cmd", "codex.exe", "codex"] } else { &["codex"] };
    let exe = dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("codex"));
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd.exe");
        c.arg("/c").arg(exe).creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut c = std::process::Command::new(exe);
    c.env("PATH", path);
    c
}

/// Runs the generation and returns the picture ChatGPT made.
fn generate(prompt: &str, dir: &Path, pid: &Mutex<Option<u32>>) -> Result<PathBuf, String> {
    use std::io::Write;
    let what = if prompt.is_empty() {
        "remove whatever is there and fill it with background that continues its surroundings naturally".to_string()
    } else {
        format!("paint into it: {prompt}")
    };
    let ask = format!(
        "Edit the first image with image generation. The second image is a mask of the same size: change only the area \
         that is white in the mask, and {what}. Keep everything outside the white area exactly as it is, with the same \
         framing, size and aspect ratio. Match the lighting, colour, grain, focus and perspective so it blends in \
         seamlessly. Do not add text, borders or frames. Reply with nothing but the generated image's file path."
    );
    let t0 = SystemTime::now();
    let mut child = codex_command()
        .args(["exec", "--skip-git-repo-check", "--ignore-user-config", "-s", "read-only", "-c", "approval_policy=\"never\"", "-i"])
        .arg(dir.join("source.png"))
        .arg("-i")
        .arg(dir.join("mask.png"))
        .current_dir(dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start ChatGPT (Codex): {e}. Sign in to ChatGPT in the Agent panel first."))?;
    *pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(child.id());
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(ask.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    // the path it replied with, else the newest picture Codex saved since the start
    let said = stdout.lines().rev().map(str::trim).find(|l| l.ends_with(".png") && Path::new(l).is_file()).map(PathBuf::from);
    let made = said.or_else(|| newest_generated(t0));
    match made {
        Some(p) => Ok(p),
        None if !out.status.success() => {
            let err = String::from_utf8_lossy(&out.stderr);
            let tail: String = err.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ");
            if tail.to_lowercase().contains("login") || tail.to_lowercase().contains("auth") {
                Err("ChatGPT is not signed in on this computer: sign in from the Agent panel's menu".into())
            } else {
                Err(format!("ChatGPT made no picture: {}", short(tail.trim(), 300)))
            }
        }
        None => Err(format!("ChatGPT made no picture: {}", short(stdout.trim(), 300))),
    }
}

fn newest_generated(since: SystemTime) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)?;
    let root = home.join(".codex").join("generated_images");
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for d in std::fs::read_dir(root).ok()?.flatten() {
        for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            let Ok(m) = f.metadata().and_then(|m| m.modified()) else { continue };
            if m >= since && best.as_ref().is_none_or(|(t, _)| m > *t) {
                best = Some((m, f.path()));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Each frame: a finished generation becomes a new layer masked to the selection.
pub fn poll(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let mut s = state();
    let Some(job) = s.job.as_ref() else { return };
    let got = match job.rx.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Empty) => {
            ctx.request_repaint_after(Duration::from_millis(500));
            return;
        }
        Err(TryRecvError::Disconnected) => Err("the generation stopped".into()),
    };
    let job = s.job.take().expect("checked above");
    drop(s);
    match got.and_then(|path| apply(app, &job, &path)) {
        Ok(()) => notify(app, format!("Generative fill: done in {}s", job.started.elapsed().as_secs()), false),
        Err(e) => notify(app, format!("Generative fill: {e}"), true),
    }
    ctx.request_repaint();
}

fn apply(app: &mut PhotocraftApp, job: &Job, path: &Path) -> Result<(), String> {
    let st = app.session.active().ok_or("the image was closed")?;
    if st.doc.id.0 != job.doc {
        return Err("switch back to the image it was made for, then generate again".into());
    }
    if st.doc.selection.is_none() {
        return Err("the selection was removed; select the area and generate again".into());
    }
    let (rgba, w, h) = read_png(path)?;
    let r = job.rect;
    let (dw, dh) = (r.width() as u32, r.height() as u32);
    let px = resize(&rgba, w, h, dw, dh);
    let mut surface = photocraft_raster::Surface::from_interleaved(photocraft_color::PixelFormat::RGBA8, r, &px);
    surface.prune();
    let clip = photocraft_engine::edit_cmds::Clip { components: None, surface, bounds: r, layers: None, resolution: None, source: None, svg: None, board: None };
    // Paste Into lays the picture over the selection as a new layer masked to it; the editor's own clipboard is kept
    let saved = std::mem::replace(&mut *app.session.clipboard, Some(clip));
    let center = json!([(r.x0 + r.x1) as f64 / 2.0, (r.y0 + r.y1) as f64 / 2.0]);
    let pasted = app.run("edit.pasteSpecial.pasteInto", json!({"center": center}));
    *app.session.clipboard = saved;
    pasted?;
    let name = if job.prompt.is_empty() { "Generative Fill (remove)".to_string() } else { format!("Generative Fill: {}", short(&job.prompt, 60)) };
    let _ = app.run("layer.renameLayer", json!({"name": name}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_picture_lands_on_the_selection_as_a_masked_layer() {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        app.session.execute("file.new", json!({"width": 200, "height": 100})).unwrap();
        app.sync_views();
        app.session.execute("select.rect", json!({"x": 60, "y": 20, "width": 40, "height": 30})).unwrap();
        let (doc, rect, dir) = prepare(&app).unwrap();
        assert!(dir.join("source.png").is_file() && dir.join("mask.png").is_file());
        assert!(rect.x0 < 60 && rect.x1 > 100 && rect.y0 <= 20 && rect.y1 >= 50, "room around the selection: {rect:?}");
        // the mask is white inside the selection only
        let (mask, mw, mh) = read_png(&dir.join("mask.png")).unwrap();
        assert_eq!((mw, mh), (rect.width() as u32, rect.height() as u32));
        let at = |x: i32, y: i32| mask[(((y - rect.y0) * rect.width() as i32 + (x - rect.x0)) * 4) as usize];
        assert_eq!((at(70, 30), at(rect.x0, rect.y0)), (255, 0));

        // ChatGPT's picture, at another size: solid red
        let (w, h) = (rect.width() as u32 * 2, rect.height() as u32 * 2);
        let red: Vec<u8> = (0..w * h).flat_map(|_| [255, 0, 0, 255]).collect();
        write_png(&dir.join("made.png"), &red, w, h).unwrap();
        let before = app.session.active().unwrap().doc.walk().len();
        let (_tx, rx) = std::sync::mpsc::channel();
        let job = Job { rx, doc, rect, prompt: "a red box".into(), started: Instant::now(), pid: Arc::new(Mutex::new(None)) };
        apply(&mut app, &job, &dir.join("made.png")).unwrap();

        let st = app.session.active().unwrap();
        assert_eq!(st.doc.walk().len(), before + 1, "one new layer");
        let layer = st.doc.layer(st.active_layer.unwrap()).unwrap();
        assert_eq!(layer.name, "Generative Fill: a red box");
        let mask = &layer.mask.as_ref().expect("masked to the selection").surface;
        let (mut m_in, mut m_out) = ([0.0f32; 1], [0.0f32; 1]);
        mask.read_pixel(70, 30, &mut m_in);
        mask.read_pixel(20, 80, &mut m_out);
        assert!(m_in[0] > 0.9 && m_out[0] < 0.1, "mask in {m_in:?} out {m_out:?}");
        // the picture covers the selection
        let surf = layer.surface().unwrap();
        let mut px = [0.0f32; 4];
        surf.read_pixel(61, 21, &mut px);
        assert!(px[0] > 0.9 && px[1] < 0.1 && px[3] > 0.9, "red at the selection's corner: {px:?}");
        // the editor's clipboard is untouched
        assert!(app.session.clipboard.is_none());
    }
}
