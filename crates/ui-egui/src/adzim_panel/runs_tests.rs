//! The Agent's timer, its last words, the sound switch and the brain's start.

use std::time::{Duration, Instant};

use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};

use super::Panel;
use crate::PhotocraftApp;
use crate::agent_alert::Alerts;
use crate::state::Tool;

/// The app with the panel open on a folder of its own; the test plays the brain through `state.json`.
struct Bench {
    h: Harness<'static, Box<PhotocraftApp>>,
    dir: std::path::PathBuf,
    /// Each state is a new file time for the panel, however fast they follow.
    written: u64,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn with<T>(f: impl FnOnce(&mut Panel) -> T) -> T {
    f(super::panel().lock().unwrap().as_mut().expect("the panel is drawn"))
}

impl Bench {
    fn new(name: &str) -> Self {
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).with_max_steps(64).build_eframe(|cc| {
            PhotocraftApp::setup_context(&cc.egui_ctx, Default::default());
            let mut app = PhotocraftApp::with_context(cc.egui_ctx.clone(), photocraft_engine::Session::new(), Default::default());
            app.background_jobs = false;
            app.run("file.new", json!({"width": 64, "height": 64})).unwrap();
            app
        });
        h.run_steps(4);
        let dir = std::env::temp_dir().join(format!("photoai-runs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inbox")).unwrap();
        with(|p| {
            p.dir = dir.clone();
            p.alerts = Alerts::load(&dir);
            // no brain is looked for: this test is it
            p.started = Some(Instant::now() + Duration::from_secs(3600));
            p.open = true;
        });
        h.run_steps(4);
        Self { h, dir, written: 0 }
    }

    fn send(&mut self) {
        with(|p| p.input = "buat".into());
        self.h.get_by_role(egui::accesskit::Role::MultilineTextInput).click();
        self.h.run_steps(3);
        self.h.key_press(egui::Key::Enter);
        self.h.run_steps(3);
    }

    /// The brain writes its state, having taken every message.
    fn brain(&mut self, busy: bool, status: &str, outcome: Option<Value>) {
        let lines: Vec<Value> = with(|p| p.pending.iter().map(|(id, text, _)| json!({"who": "me", "text": text, "id": id})).collect());
        let mut state = json!({"lines": lines, "busy": busy, "status": status});
        if let Some(o) = outcome {
            state["outcome"] = o;
        }
        let path = self.dir.join("state.json");
        super::write_atomic(&path, &state.to_string()).unwrap();
        self.written += 1;
        let t = std::time::SystemTime::now() + Duration::from_secs(self.written);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();
        with(|p| p.last_poll = None);
        self.h.run_steps(3);
    }

    /// Whether text that starts so is drawn.
    fn shows(&self, words: &str) -> bool {
        self.h.query_all_by(|n| n.value().or_else(|| n.label()).is_some_and(|l| l.starts_with(words))).next().is_some()
    }
}

#[test]
fn the_timer_runs_from_send_to_the_answer_and_says_how_it_ended() {
    let mut b = Bench::new("ends");
    assert!(!b.shows("Working for"));
    for (n, (kind, words)) in
        [(None, "Done in"), (Some("done"), "Done in"), (Some("failed"), "Failed after"), (Some("question"), "Asked you after")].into_iter().enumerate()
    {
        b.send();
        assert!(b.shows("Working for"), "it waits for the brain");
        // what the last answer ended with stays in the state until the next one
        let old = (n > 1).then(|| json!({"id": n, "kind": "done", "secs": 1}));
        b.brain(true, "Moving a layer (Claude) · 2 min · 5 steps done", old);
        assert!(b.shows("Working for") && b.shows("Moving a layer (Claude) · 5 steps done"), "one time on screen");
        b.brain(false, "", kind.map(|k| json!({"id": n + 1, "kind": k, "secs": 2.5})));
        if kind.is_none() {
            std::thread::sleep(Duration::from_millis(1700)); // an older brain: idle for a while is the end
            b.h.run_steps(3);
        }
        assert!(b.shows(words) && !b.shows("Working for"), "{kind:?}");
    }
}

#[test]
fn stop_ends_the_run_as_stopped() {
    let mut b = Bench::new("stop");
    b.send();
    b.brain(true, "Thinking", None);
    // Stop is at the right end of the chat box's toolbar, below the text
    let chat = b.h.get_by_role(egui::accesskit::Role::MultilineTextInput).rect();
    let at = chat.right_bottom() + egui::vec2(-15.0, 22.0);
    super::typing_tests::click(&mut b.h, at);
    assert!(b.dir.join("stop").is_file(), "Stop was pressed");
    b.brain(false, "", Some(json!({"id": 1, "kind": "done", "secs": 1})));
    assert!(b.shows("Stopped after"));
}

/// The sound switch on the robot's edge: it does not open or close the panel, its choice is kept, and the keys stay with
/// the chat box, or with the app when the panel is closed.
#[test]
fn the_sound_switch_on_the_robot_is_remembered_and_leaves_the_keys_where_they_were() {
    let mut b = Bench::new("sound");
    b.h.state_mut().ui.tool = Tool::Move;
    let mut on = true;
    let mut switch = |b: &mut Bench| {
        let name = format!("Agent sound: {}", if on { "on" } else { "off" });
        let at = b.h.get_by_label(&name).rect();
        assert!(at.width() >= 20.0 && at.height() >= 20.0);
        super::typing_tests::click(&mut b.h, at.center());
        on = !on;
        assert_eq!(Alerts::load(&b.dir).sound_on, on);
    };
    for n in 1..=3 {
        switch(&mut b);
        super::typing_tests::press(&mut b.h, egui::Key::B, "b", egui::Modifiers::NONE);
        assert_eq!((with(|p| p.input.len()), b.h.state().ui.tool), (n, Tool::Move), "the letter went to the chat box");
    }
    let robot = b.h.get_by_role_and_label(egui::accesskit::Role::Button, "Agent").rect();
    let panel = b.h.ctx.memory(|m| m.area_rect(egui::Id::unique("adzim_panel"))).unwrap();
    assert!(!panel.intersects(robot));
    super::typing_tests::click(&mut b.h, robot.center());
    assert!(!with(|p| p.open), "the rest of the robot closes the panel");
    switch(&mut b);
    super::typing_tests::press(&mut b.h, egui::Key::B, "b", egui::Modifiers::NONE);
    assert_eq!((with(|p| p.open), b.h.state().ui.tool), (false, Tool::Brush), "closed: the letter is the app's");
}

/// A sign-in that waits for the browser is started over by the brain; the panel opens no address of its own.
#[test]
fn a_waiting_sign_in_is_started_over_through_the_brain() {
    let mut b = Bench::new("login");
    for brain in ["claude", "chatgpt"] {
        with(|p| p.brain = brain.into());
        for (n, (state, detail, again)) in [
            ("out", "Claude Code is not on this computer yet. Logging in installs it first.", false),
            ("waiting", "Installing Claude Code (about 300 MB, the first time only)…", false),
            ("waiting", "Press Authorize in your browser. This signs in by itself.", true),
            ("waiting", "Signed in. Checking that it answers…", false),
        ]
        .into_iter()
        .enumerate()
        {
            let login = json!({brain: {"state": state, "detail": detail, "url": ""}});
            let path = b.dir.join("login.json");
            super::write_atomic(&path, &login.to_string()).unwrap();
            b.written += 1;
            let t = std::time::SystemTime::now() + Duration::from_secs(b.written);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();
            with(|p| p.last_poll = None);
            b.h.run_steps(3);
            assert!(b.shows(detail) && !super::typing(), "{n}");
            assert_eq!(b.shows("Cancel"), state == "waiting", "{detail}");
            assert_eq!(b.shows("Open the sign-in page again"), again, "{detail}");
            if again {
                b.h.get_by_label("Open the sign-in page again").click();
                b.h.run_steps(3);
                assert_eq!(std::fs::read_to_string(b.dir.join("login")).unwrap(), brain);
                std::fs::remove_file(b.dir.join("login")).unwrap();
            }
        }
    }
}

/// A minimised window runs the app's logic and draws nothing: the end is noticed there, and the window is not in front.
#[test]
fn a_run_ends_while_the_window_is_minimised() {
    let mut b = Bench::new("minimised");
    b.send();
    b.brain(true, "Thinking", None);
    super::write_atomic(&b.dir.join("state.json"), &json!({"lines": [], "busy": false, "outcome": {"id": 1, "kind": "done"}}).to_string()).unwrap();
    with(|p| p.last_poll = None);
    let mut raw = egui::RawInput { focused: true, ..Default::default() };
    raw.viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo { focused: Some(true), minimized: Some(true), ..Default::default() });
    let mut front = true;
    let _ = b.h.ctx.clone().run_logic(&raw, |ctx| {
        super::tick(ctx);
        front = super::runs::in_front(ctx);
    });
    assert!(with(|p| p.alerts.last().is_some()) && !front);
}

/// The brain is started through `agent_boot.py` when the app has it, by the brain's name.
#[test]
fn the_brain_starts_through_the_boot_script_beside_it() {
    let dir = std::env::temp_dir().join(format!("photoai-boot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("kraf_otak.py");
    let tail = || -> Vec<String> { super::brain_start(&script).get_args().map(|a| a.to_string_lossy().into_owned()).collect() };
    assert!(tail().last().is_some_and(|a| a.ends_with("kraf_otak.py")), "an app without it: as before");
    std::fs::write(dir.join("agent_boot.py"), "").unwrap();
    let args = tail();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(args[args.len() - 2].ends_with("agent_boot.py") && args[args.len() - 1] == "kraf_otak", "{args:?}");
}

/// `agent_alert.rs` is adzim-agent's `alert.rs`. Line ends are git's (a Windows checkout may have CRLF).
#[test]
fn the_alerts_are_the_same_file_as_the_other_apps() {
    let theirs = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../adzim-agent/src/alert.rs");
    let Ok(theirs) = std::fs::read_to_string(theirs) else {
        eprintln!("skipped: no adzim-agent beside this repository");
        return;
    };
    let same = include_str!("../agent_alert.rs").replace("\r\n", "\n") == theirs.replace("\r\n", "\n");
    assert!(same, "copy adzim-agent/src/alert.rs over crates/ui-egui/src/agent_alert.rs");
}
