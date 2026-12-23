//! Keys typed in the Agent's chat box are its text: whatever tool is chosen, they run nothing in the app.

use egui::{Event, Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;

use crate::PhotocraftApp;
use crate::state::Tool;

type H = Harness<'static, Box<PhotocraftApp>>;

fn app_with_agent_open() -> H {
    // real time: a tool letter held for 0.3 s gives the old tool back when it comes up, which would hide the switch
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).with_max_steps(64).build_eframe(|cc| {
        PhotocraftApp::setup_context(&cc.egui_ctx, Default::default());
        let mut app = PhotocraftApp::with_context(cc.egui_ctx.clone(), photocraft_engine::Session::new(), Default::default());
        app.background_jobs = false;
        app.run("file.new", json!({"width": 64, "height": 64})).unwrap();
        app.run("layer.new.layer", json!({})).unwrap();
        app.run("select.rect", json!({"x": 8, "y": 8, "width": 20, "height": 20})).unwrap();
        app
    });
    h.run_steps(4);
    super::panel().lock().unwrap().as_mut().expect("the panel is drawn").open = true;
    h.run_steps(4);
    h
}

fn chat_box(h: &mut H) {
    h.get_by_role(egui::accesskit::Role::MultilineTextInput).click();
    h.run_steps(3);
    assert!(super::typing(), "the chat box has the keys");
}

/// A key press as winit reports it: the key, the text it types, its release.
pub(super) fn press(h: &mut H, key: Key, text: &str, modifiers: Modifiers) {
    // both in one frame, as from the OS: `Harness::event` would give each a frame of its own
    h.input_mut().events.push(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
    if !text.is_empty() {
        h.input_mut().events.push(Event::Text(text.into()));
    }
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers });
    h.run_steps(2);
}

/// What an app shortcut could have changed.
fn app_state(h: &mut H) -> String {
    let app = h.state_mut();
    let path_op = crate::vector_ui::path_op_field(app).to_string();
    let t = &app.session.tools;
    let doc = app.session.active().unwrap();
    format!(
        "path {path_op}; history {}; tool {:?}; brush {} {} {}; colours {:?} {:?}; layers {}; selection {}; status {:?}; zoom {:?}",
        doc.history.entries().len(),
        app.ui.tool,
        t.brush.size,
        t.brush.opacity,
        t.brush.hardness,
        t.foreground,
        t.background,
        doc.doc.walk().len(),
        doc.doc.selection.is_some(),
        app.ui.status,
        app.ui.chrome.home
    )
}

#[test]
fn typing_to_the_agent_runs_no_shortcut() {
    let mut keys: Vec<(Key, String)> = ('a'..='z').chain('0'..='9').map(|c| (Key::from_name(&c.to_uppercase().to_string()).unwrap(), c.to_string())).collect();
    for (key, text) in [
        (Key::Space, " "),
        (Key::Minus, "-"),
        (Key::Equals, "="),
        (Key::OpenBracket, "["),
        (Key::CloseBracket, "]"),
        (Key::Comma, ","),
        (Key::Period, "."),
        (Key::Slash, "/"),
        (Key::Semicolon, ";"),
        (Key::Quote, "'"),
        (Key::Backtick, "`"),
    ] {
        keys.push((key, text.into()));
    }
    let shifted: Vec<(Key, String)> =
        ('A'..='Z').map(|c| (Key::from_name(&c.to_string()).unwrap(), c.to_string())).chain([(Key::Equals, "+".into()), (Key::Backtick, "~".into())]).collect();
    let mut h = app_with_agent_open();
    let mut wrong = Vec::new();
    for tool in [Tool::Brush, Tool::Move, Tool::Pen, Tool::RectMarquee, Tool::Type, Tool::Hand, Tool::Crop, Tool::PathSelection] {
        h.state_mut().ui.tool = tool;
        h.run_steps(2);
        chat_box(&mut h);
        for (modifiers, set) in [(Modifiers::NONE, &keys), (Modifiers::SHIFT, &shifted)] {
            for (key, text) in set {
                super::panel().lock().unwrap().as_mut().unwrap().input.clear();
                let before = app_state(&mut h);
                press(&mut h, *key, text, modifiers);
                let got = super::panel().lock().unwrap().as_ref().unwrap().input.clone();
                let after = app_state(&mut h);
                if got != *text || before != after || !super::typing() {
                    wrong.push(format!("{tool:?} {text:?}: typed {got:?}, typing {}\n   {before}\n   {after}", super::typing()));
                    h.state_mut().ui.tool = tool;
                    chat_box(&mut h);
                }
            }
        }
        // the editing keys work on the text, not on the layer or the selection
        for (key, want) in [
            (Key::End, "abc"),
            (Key::Backspace, "ab"),
            (Key::ArrowLeft, "abc"),
            (Key::ArrowUp, "abc"),
            (Key::Home, "abc"),
            (Key::Delete, "bc"),
            (Key::End, "bc"),
            (Key::Escape, "bc"),
        ] {
            if want == "abc" {
                super::panel().lock().unwrap().as_mut().unwrap().input = "abc".into();
            }
            let before = app_state(&mut h);
            press(&mut h, key, "", Modifiers::NONE);
            let got = super::panel().lock().unwrap().as_ref().unwrap().input.clone();
            if got != want || before != app_state(&mut h) {
                wrong.push(format!("{tool:?} {key:?}: text {got:?}\n   {before}\n   {}", app_state(&mut h)));
            }
        }
    }
    assert!(wrong.is_empty(), "{} keys went wrong:\n{}", wrong.len(), wrong.join("\n"));
}

fn typed() -> String {
    super::panel().lock().unwrap().as_ref().unwrap().input.clone()
}

fn type_buat(h: &mut H) {
    for (key, text) in [(Key::B, "b"), (Key::U, "u"), (Key::A, "a"), (Key::T, "t")] {
        press(h, key, text, Modifiers::NONE);
    }
}

/// The chat box takes the keys as soon as the panel opens.
#[test]
fn an_opened_panel_is_ready_to_type_in() {
    let mut h = app_with_agent_open();
    h.state_mut().ui.tool = Tool::Move;
    let before = app_state(&mut h);
    type_buat(&mut h);
    assert_eq!((typed().as_str(), app_state(&mut h)), ("buat", before));
}

/// A click elsewhere in the panel (its header, the conversation) leaves the keys with the chat box; one on the
/// canvas gives them to the app.
#[test]
fn a_click_in_the_panel_keeps_the_keys_and_one_outside_gives_them_back() {
    let mut h = app_with_agent_open();
    chat_box(&mut h);
    h.state_mut().ui.tool = Tool::Move;
    let before = app_state(&mut h);
    let chat = h.get_by_role(egui::accesskit::Role::MultilineTextInput).rect();
    click(&mut h, chat.center_top() - egui::vec2(0.0, 120.0));
    type_buat(&mut h);
    assert_eq!((typed().as_str(), app_state(&mut h)), ("buat", before));
    click(&mut h, egui::pos2(500.0, 400.0));
    press(&mut h, Key::B, "b", Modifiers::NONE);
    assert_eq!((typed().as_str(), h.state().ui.tool), ("buat", Tool::Brush), "the canvas has the keys");
}

pub(super) fn click(h: &mut H, at: egui::Pos2) {
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(3);
}

/// The next message can be typed straight after one is sent.
#[test]
fn the_box_keeps_the_keys_after_sending() {
    let mut h = app_with_agent_open();
    chat_box(&mut h);
    h.state_mut().ui.tool = Tool::Move;
    type_buat(&mut h);
    press(&mut h, Key::Enter, "", Modifiers::NONE);
    assert_eq!(typed(), "", "sent");
    let before = app_state(&mut h);
    type_buat(&mut h);
    assert_eq!((typed().as_str(), app_state(&mut h)), ("buat", before));
}

/// Chords edit the text: they do not nudge, undo or select in the document.
#[test]
fn text_chords_stay_in_the_chat_box() {
    let mut h = app_with_agent_open();
    chat_box(&mut h);
    let mut wrong = Vec::new();
    for tool in [Tool::Move, Tool::Brush, Tool::RectMarquee] {
        h.state_mut().ui.tool = tool;
        super::panel().lock().unwrap().as_mut().unwrap().input = "satu dua".into();
        h.run_steps(2);
        let before = app_state(&mut h);
        for (key, modifiers) in [
            (Key::A, Modifiers::COMMAND),
            (Key::ArrowLeft, Modifiers::COMMAND),
            (Key::ArrowRight, Modifiers::COMMAND | Modifiers::SHIFT),
            (Key::ArrowLeft, Modifiers::SHIFT),
            (Key::ArrowUp, Modifiers::ALT),
            (Key::End, Modifiers::COMMAND),
            (Key::Z, Modifiers::COMMAND),
            (Key::Tab, Modifiers::NONE),
        ] {
            press(&mut h, key, "", modifiers);
            let after = app_state(&mut h);
            if after != before {
                wrong.push(format!("{tool:?} {modifiers:?} {key:?}\n   {before}\n   {after}"));
            }
            chat_box(&mut h);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
