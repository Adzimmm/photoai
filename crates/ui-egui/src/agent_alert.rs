//! The Agent's timer and its alerts: how long the Agent has worked on what the editor sent, how it ended, and the
//! sound and the notification that say so (played and shown by `agent_alert.py`), with a pill on Windows' taskbar
//! that shows the time and then the end (`agent_tray.py`), and on the Mac the same in the menu bar (`agent-menubar`). The contract is section 3 of
//! `adzim/SUITE-FORMAT.md` in filmcraft-adzim.
//!
//! Needs only std and serde_json. PremiereAI and PhotoAI keep a copy of this file, the same byte for byte: change it
//! here, then there.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long the brain may stand idle without a new outcome before the run counts as ended: longer than the gap
/// between two states the brain writes (an outcome and "not busy", or a message taken and "busy").
const GRACE: Duration = Duration::from_millis(1500);

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    Question,
    Stopped,
}

impl Outcome {
    fn of(kind: Option<&str>) -> Self {
        match kind {
            Some("failed") => Self::Failed,
            Some("question") => Self::Question,
            Some("stopped") => Self::Stopped,
            _ => Self::Done,
        }
    }

    /// The word `agent_alert.py` takes; none for a run that ends silently.
    fn word(self) -> Option<&'static str> {
        match self {
            Self::Done => Some("done"),
            Self::Failed => Some("failed"),
            Self::Question => Some("question"),
            Self::Stopped => None,
        }
    }

    /// What the panel shows once the run has ended: "Done in 1:24".
    pub fn words(self, total: Duration) -> String {
        let how = match self {
            Self::Done => "Done in",
            Self::Failed => "Failed after",
            Self::Question => "Asked you after",
            Self::Stopped => "Stopped after",
        };
        format!("{how} {}", clock(total))
    }
}

/// What [`Alerts::update`] needs to know about the app now.
pub struct Now<'a> {
    /// The app's name as the editor sees it, the notification's title.
    pub app: &'a str,
    /// The app's window is in front (a minimised one is not).
    pub focused: bool,
    /// AudioAI is recording: no sound.
    pub recording: bool,
    /// Makes the command that runs a Python script.
    pub python: &'a dyn Fn(&Path) -> Command,
    /// `agent_alert.py`, with `agent_tray.py` beside it; none = no sound, no notification and no pill.
    pub script: Option<PathBuf>,
}

/// The timer of the run under way, the last run's end, and the editor's sound choice.
pub struct Alerts {
    pub sound_on: bool,
    dir: PathBuf,
    /// When the editor sent the prompt the Agent works on.
    started: Option<Instant>,
    /// The editor pressed Stop for the answer being made.
    stopped: bool,
    /// The Agent was seen at work since the prompt was sent.
    worked: bool,
    /// Since when it has been idle again with no word on how it ended.
    idle: Option<Instant>,
    /// The outcome last seen: only a new one ends a run.
    seen: Option<Value>,
    /// `seen` holds what the brain says (not so before the first poll: an outcome found then is an old run's).
    primed: bool,
    /// The newest outcome of this run, seen while the Agent went on (a second prompt), and its seconds.
    held: Option<(Outcome, Duration)>,
    last: Option<(Outcome, Duration)>,
    /// The way to the pill on the taskbar; dropping it takes the pill away.
    tray: Option<Sender<String>>,
    /// The pill was asked for in this run (it is asked for once, also when it cannot be shown).
    tray_asked: bool,
}

impl Alerts {
    /// The alerts of the app whose Agent folder is `dir`: the sound is on unless its `alerts.json` says otherwise.
    pub fn load(dir: &Path) -> Self {
        let saved = std::fs::read_to_string(dir.join("alerts.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok());
        Self {
            sound_on: saved.and_then(|v| v["sound"].as_bool()).unwrap_or(true),
            dir: dir.to_path_buf(),
            started: None,
            stopped: false,
            worked: false,
            idle: None,
            seen: None,
            primed: false,
            held: None,
            last: None,
            tray: None,
            tray_asked: false,
        }
    }

    /// Turns the sound on or off and remembers it (the notification stays).
    pub fn set_sound(&mut self, on: bool) {
        self.sound_on = on;
        let tmp = self.dir.join("alerts.tmp");
        if std::fs::write(&tmp, json!({"sound": on}).to_string()).is_ok() {
            let _ = std::fs::rename(tmp, self.dir.join("alerts.json"));
        }
    }

    /// The editor sent a prompt: the timer starts. One sent while the Agent works joins that run, unless the editor
    /// stopped it: then it starts a new one.
    pub fn sent(&mut self) {
        if self.started.is_none() || self.stopped {
            self.started = Some(Instant::now());
            self.held = None;
            self.worked = false;
            self.clear_tray();
        }
        self.stopped = false;
        self.idle = None;
    }

    /// The editor pressed Stop: this run ends silently.
    pub fn stop_pressed(&mut self) {
        self.stopped = true;
        self.clear_tray();
    }

    /// The time so far, while the Agent works on what the editor sent.
    pub fn running(&self) -> Option<Duration> {
        self.started.map(|t| t.elapsed())
    }

    /// The last run's end and its total.
    pub fn last(&self) -> Option<(Outcome, Duration)> {
        self.last
    }

    /// Call at every poll, with what the brain says: `busy` = it works, or a message sent still waits for it;
    /// `outcome` = the last run's, {"id", "kind", "secs"}, none from a brain that sends none. When a run has ended,
    /// its sound is played and its notification shown as needed, once.
    pub fn update(&mut self, busy: bool, outcome: Option<&Value>, now: &Now) {
        self.update_at(busy, outcome, now, Instant::now());
    }

    /// The brain died, or could not start: a run under way has failed.
    pub fn fail(&mut self, now: &Now) {
        if let Some(t) = self.started {
            let kind = if self.stopped {
                Outcome::Stopped
            } else {
                Outcome::Failed
            };
            self.end(kind, t.elapsed(), now);
        }
    }

    fn update_at(&mut self, busy: bool, outcome: Option<&Value>, now: &Now, at: Instant) {
        let id = outcome.map(|o| o["id"].clone()).filter(|i| !i.is_null());
        let fresh = self.primed && id.is_some() && id != self.seen;
        let knows = id.is_some();
        self.primed = true;
        self.seen = id;
        if let Some(o) = outcome.filter(|_| fresh) {
            let kind = if self.stopped {
                Outcome::Stopped
            } else {
                Outcome::of(o["kind"].as_str())
            };
            let secs = Duration::try_from_secs_f64(o["secs"].as_f64().unwrap_or(0.0));
            self.held = Some((kind, secs.unwrap_or_default()));
        }
        if let Some(t) = self.started
            && !self.stopped
            && !self.tray_asked
        {
            self.tray_asked = true;
            self.tray = tray(&self.dir, at.saturating_duration_since(t), now);
        }
        if busy {
            if fresh {
                self.stopped = false; // what was stopped has ended; the Agent goes on with the next prompt
            }
            self.worked = true;
            self.idle = None;
            return;
        }
        let Some(started) = self.started else {
            // Work this panel did not send. It alerts if it was an answer; a usage check has no outcome.
            let held = self.held.take();
            if let (true, Some((kind, secs))) = (self.worked, held) {
                self.end(kind, secs, now);
            }
            self.worked = false;
            self.stopped = false;
            return;
        };
        if fresh && let Some((kind, _)) = self.held {
            self.end(kind, at.saturating_duration_since(started), now);
            return;
        }
        if !self.worked {
            return; // the brain has not taken the prompt yet
        }
        let idle = *self.idle.get_or_insert(at);
        if at.saturating_duration_since(idle) < GRACE {
            return;
        }
        let kind = match self.held {
            Some((kind, _)) => kind,
            None if self.stopped => Outcome::Stopped,
            // this brain says how every run ends, but not this one: it was started again in the middle
            None if knows => Outcome::Failed,
            None => Outcome::Done,
        };
        self.end(kind, idle.saturating_duration_since(started), now);
    }

    /// Takes the pill away; a run under way that was not stopped asks for a new one.
    fn clear_tray(&mut self) {
        self.tray = None;
        self.tray_asked = false;
    }

    fn end(&mut self, kind: Outcome, total: Duration, now: &Now) {
        self.started = None;
        self.stopped = false;
        self.worked = false;
        self.idle = None;
        self.held = None;
        self.last = Some((kind, total));
        match (kind.word(), &self.tray) {
            // the way stays open: the pill goes when the editor has seen it, at the next run, or with this app
            (Some(word), Some(tray)) => {
                let end = json!({"end": word, "text": kind.words(total)});
                let _ = tray.send(format!("{end}\n"));
            }
            _ => self.tray = None,
        }
        self.tray_asked = false;
        let sound = self.sound_on && !now.recording;
        let (Some(word), Some(script)) = (kind.word(), now.script.as_deref()) else {
            return;
        };
        if !sound && now.focused {
            return;
        }
        let mut c = (now.python)(script);
        c.args([word, "--app", now.app, "--pid"])
            .arg(std::process::id().to_string());
        if sound {
            c.arg("--sound");
        }
        if !now.focused {
            c.arg("--notify");
        }
        c.args(["--text", &kind.words(total)])
            .env("ADZIM_DIR", &self.dir) // where it writes what went wrong
            .stdin(Stdio::null());
        quiet(&mut c);
        // off the interface's thread, which waits for nothing: starting it, and its end (no zombie on the Mac)
        std::thread::spawn(move || {
            if let Ok(mut child) = c.spawn() {
                let _ = child.wait();
            }
        });
    }
}

/// Starts `agent_tray.py` for a run that has taken `secs` so far; what is sent on the way it returns are its input lines.
/// Its input closes when that way is dropped, or when this app ends in any way: the pill then goes. Windows: the pill on
/// the taskbar; Mac: the timer in the menu bar (agent-menubar).
fn tray(dir: &Path, secs: Duration, now: &Now) -> Option<Sender<String>> {
    let mut c = if cfg!(target_os = "macos") {
        // the Mac's menu bar: agent-menubar (menubar/AgentMenuBar.swift). The suite's shared one first (AI Suite
        // Data/agent, put there by tools/install_shared.sh: one change for every app), else the one beside this app's program
        let shared = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/AI Suite Data/agent/agent-menubar"));
        let own = std::env::current_exe().ok().map(|e| e.with_file_name("agent-menubar"));
        let helper = shared.into_iter().chain(own).find(|p| p.is_file())?;
        Command::new(helper)
    } else {
        let script = now.script.as_deref()?.with_file_name("agent_tray.py");
        if !cfg!(windows) || !script.is_file() {
            return None;
        }
        (now.python)(&script)
    };
    c.args(["--app", now.app, "--pid"])
        .arg(std::process::id().to_string())
        .arg("--secs")
        .arg(secs.as_secs_f64().to_string())
        .env("ADZIM_DIR", dir)
        .stdin(Stdio::piped());
    quiet(&mut c);
    let (way, lines) = channel::<String>();
    std::thread::spawn(move || {
        let Ok(mut child) = c.spawn() else { return };
        let mut input = child.stdin.take();
        for line in lines {
            if let Some(i) = &mut input
                && i.write_all(line.as_bytes()).is_err()
            {
                input = None; // it has gone already
            }
        }
        drop(input);
        let _ = child.wait();
    });
    Some(way)
}

/// No output, and no console window (Windows).
fn quiet(c: &mut Command) {
    c.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

/// A time as the panel shows it: "0:07", "12:34", "1:02:03".
pub fn clock(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One app's alerts in a folder of their own, with a fake `python` that writes down what it is run with.
    struct Bench {
        dir: PathBuf,
        alerts: Alerts,
        focused: bool,
        recording: bool,
        at: Instant,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("adzim-alert-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::create_dir_all(&dir);
            Self {
                alerts: Alerts::load(&dir),
                dir,
                focused: true,
                recording: false,
                at: Instant::now(),
            }
        }

        /// One poll, `secs` after the one before.
        fn poll(&mut self, secs: f64, busy: bool, outcome: Option<(u64, &str)>) {
            self.at += Duration::from_secs_f64(secs);
            let outcome = outcome.map(|(id, kind)| json!({"id": id, "kind": kind, "secs": 3.0}));
            let runs = self.dir.join("runs");
            let _ = std::fs::create_dir_all(&runs);
            let python = move |_: &Path| {
                // a new file for each run, with its arguments
                let file = runs.join(
                    format!("{:?}", Instant::now()).replace(|c: char| !c.is_alphanumeric(), ""),
                );
                let mut c;
                if cfg!(windows) {
                    c = Command::new("powershell.exe");
                    c.args([
                        "-NoProfile",
                        "-Command",
                        "& { [IO.File]::WriteAllText($env:RUN_FILE, ($args -join ' ')) }",
                    ]);
                } else {
                    c = Command::new("/bin/sh");
                    c.args(["-c", "printf %s \"$*\" > \"$RUN_FILE\"", "sh"]);
                }
                c.env("RUN_FILE", file);
                c
            };
            let now = Now {
                app: "WordAI",
                focused: self.focused,
                recording: self.recording,
                python: &python,
                script: Some(self.dir.join("agent_alert.py")),
            };
            let at = self.at;
            self.alerts.update_at(busy, outcome.as_ref(), &now, at);
        }

        /// What was run so far, once `n` runs are there (or none came for a while).
        fn runs(&self, n: usize) -> Vec<String> {
            let read = || -> Vec<String> {
                std::fs::read_dir(self.dir.join("runs"))
                    .map(|d| {
                        d.filter_map(|f| std::fs::read_to_string(f.ok()?.path()).ok())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let until = Instant::now() + Duration::from_secs(if n == 0 { 2 } else { 30 });
            while Instant::now() < until && (n == 0 || read().len() < n) {
                std::thread::sleep(Duration::from_millis(50));
            }
            read()
        }

        fn end(&self) -> Option<Outcome> {
            self.alerts.last().map(|(kind, _)| kind)
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn each_end_is_told_once_with_its_own_word() {
        for (kind, end) in [
            ("done", Outcome::Done),
            ("failed", Outcome::Failed),
            ("question", Outcome::Question),
        ] {
            let mut b = Bench::new(kind);
            b.poll(0.0, false, Some((4, "done"))); // the run before
            b.alerts.sent();
            b.poll(0.4, true, Some((4, "done")));
            b.poll(60.0, true, Some((4, "done")));
            assert!(b.alerts.running().is_some() && b.end().is_none());
            b.poll(20.0, false, Some((5, kind)));
            assert_eq!(b.end(), Some(end));
            assert!(b.alerts.running().is_none(), "the timer stands");
            let total = b.alerts.last().map(|l| l.1).unwrap_or_default();
            assert!(total >= Duration::from_secs(80), "the editor's own wait");
            for _ in 0..5 {
                b.poll(2.0, false, Some((5, kind)));
            }
            let runs = b.runs(1);
            assert_eq!(runs.len(), 1, "{runs:?}");
            assert!(
                runs[0].contains(&format!(
                    "{kind} --app WordAI --pid {} --sound",
                    std::process::id()
                )),
                "{runs:?}"
            );
            assert!(!runs[0].contains("--notify"), "the app is in front");
        }
    }

    #[test]
    fn a_stopped_run_is_silent_whatever_the_brain_says() {
        let mut b = Bench::new("stop");
        b.focused = false;
        b.poll(0.0, false, None);
        for (id, kind) in [(1, "stopped"), (2, "done")] {
            b.alerts.sent();
            b.poll(1.0, true, None);
            b.alerts.stop_pressed();
            b.poll(1.0, false, Some((id, kind)));
            assert_eq!(b.end(), Some(Outcome::Stopped));
        }
        assert!(b.runs(0).is_empty());
    }

    #[test]
    fn the_sound_and_the_notification_go_their_own_ways() {
        // (sound on, recording, in front) -> (a sound, a notification)
        for (k, (on, recording, focused, sound, notify)) in [
            (true, false, false, true, true),
            (false, false, false, false, true),
            (true, true, false, false, true),
        ]
        .into_iter()
        .enumerate()
        {
            let mut b = Bench::new(&format!("ways{k}"));
            b.alerts.set_sound(on);
            assert_eq!(Alerts::load(&b.dir).sound_on, on, "remembered");
            (b.recording, b.focused) = (recording, focused);
            b.poll(0.0, false, None);
            b.alerts.sent();
            b.poll(1.0, true, None);
            b.poll(1.0, false, Some((1, "done")));
            let runs = b.runs(1);
            assert_eq!(runs.len(), 1);
            assert_eq!(
                (runs[0].contains("--sound"), runs[0].contains("--notify")),
                (sound, notify),
                "{runs:?}"
            );
        }
        // nothing to play and nothing to show: nothing runs
        let mut b = Bench::new("quiet");
        b.alerts.set_sound(false);
        b.poll(0.0, false, None);
        b.alerts.sent();
        b.poll(1.0, true, None);
        b.poll(1.0, false, Some((1, "done")));
        assert_eq!(b.end(), Some(Outcome::Done));
        assert!(b.runs(0).is_empty());
    }

    #[test]
    fn a_second_prompt_while_busy_is_the_same_run() {
        let mut b = Bench::new("second");
        b.poll(0.0, false, None);
        b.alerts.sent();
        b.poll(30.0, true, None);
        b.alerts.sent();
        b.poll(30.0, true, Some((1, "failed"))); // the first one's end; the second waits
        b.poll(0.4, false, Some((1, "failed"))); // taken, not busy yet
        assert!(b.end().is_none(), "the gap between the two is not the end");
        b.poll(0.4, true, Some((1, "failed")));
        b.poll(30.0, false, Some((2, "done")));
        assert_eq!(b.end(), Some(Outcome::Done));
        assert!(
            b.alerts
                .last()
                .is_some_and(|l| l.1 >= Duration::from_secs(90))
        );
        assert_eq!(b.runs(1).len(), 1);
    }

    #[test]
    fn a_prompt_after_stop_is_a_run_of_its_own() {
        let mut b = Bench::new("afterstop");
        b.poll(0.0, false, None);
        b.alerts.sent();
        b.poll(1.0, true, None);
        b.alerts.stop_pressed();
        b.alerts.sent();
        b.poll(1.0, true, Some((1, "stopped")));
        b.poll(1.0, false, Some((2, "done")));
        assert_eq!(
            b.end(),
            Some(Outcome::Done),
            "not silenced by the Stop before it"
        );
        assert_eq!(b.runs(1).len(), 1);
    }

    #[test]
    fn a_brain_that_sends_no_outcome_ends_done_or_stopped() {
        for (stop, end) in [(false, Outcome::Done), (true, Outcome::Stopped)] {
            let mut b = Bench::new(&format!("older{stop}"));
            b.poll(0.0, false, None);
            b.alerts.sent();
            b.poll(1.0, true, None);
            if stop {
                b.alerts.stop_pressed();
            }
            b.poll(1.0, false, None);
            b.poll(5.0, false, None);
            assert_eq!(b.end(), Some(end));
        }
    }

    #[test]
    fn what_is_not_an_answer_to_the_editor_says_nothing() {
        let mut b = Bench::new("usage");
        // the last session's outcome, found at the start; then a usage check, busy with no outcome
        b.poll(0.0, false, Some((9, "failed")));
        b.poll(1.0, true, Some((9, "failed")));
        assert!(b.alerts.running().is_none());
        b.poll(1.0, false, Some((9, "failed")));
        b.poll(5.0, false, Some((9, "failed")));
        assert!(b.end().is_none() && b.runs(0).is_empty());
    }

    /// The pill's helper gets the run's end as a line, and its input closes at Stop and at the next run.
    #[cfg(windows)]
    #[test]
    fn the_pill_is_told_the_end_and_goes_with_its_run() {
        // the fake helper: writes a line when it starts, each line it is told, and one when its input closes
        const HELPER: &str = "& { $f = $env:TRAY_FILE; [IO.File]::AppendAllText($f, 'start;'); while (($l = [Console]::In.ReadLine()) -ne $null) { [IO.File]::AppendAllText($f, $l + ';') }; [IO.File]::AppendAllText($f, 'closed;') }";
        let mut b = Bench::new("tray");
        let _ = std::fs::write(b.dir.join("agent_tray.py"), "");
        b.alerts.set_sound(false);
        let started = std::cell::Cell::new(0);
        let dir = b.dir.clone();
        let python = |_: &Path| {
            started.set(started.get() + 1);
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-Command", HELPER]);
            c.env("TRAY_FILE", dir.join(format!("tray{}", started.get())));
            c
        };
        let now = Now {
            app: "WordAI",
            focused: true,
            recording: false,
            python: &python,
            script: Some(b.dir.join("agent_alert.py")),
        };
        let wait = |n: usize, end: &str| {
            let file = b.dir.join(format!("tray{n}"));
            let until = Instant::now() + Duration::from_secs(30);
            loop {
                let said = std::fs::read_to_string(&file).unwrap_or_default();
                if said.contains(end) || Instant::now() > until {
                    return said;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let end = |id: u64, kind: &str| json!({"id": id, "kind": kind, "secs": 1});
        b.alerts.update(true, None, &now); // a usage check: nothing was asked
        b.alerts.update(false, None, &now);
        assert_eq!(started.get(), 0);
        b.alerts.sent();
        for _ in 0..3 {
            b.alerts.update(true, None, &now);
        }
        assert_eq!(started.get(), 1, "one for the run");
        b.alerts.update(false, Some(&end(1, "question")), &now);
        let said = wait(1, "question");
        assert!(
            said.contains("Asked you after 0:0") && !said.contains("closed"),
            "{said}"
        );
        // the next run closes the one before, and Stop closes its own
        b.alerts.sent();
        b.alerts.update(true, Some(&end(1, "question")), &now);
        assert!(wait(1, "closed").contains("closed"));
        wait(2, "start");
        b.alerts.stop_pressed();
        assert_eq!(wait(2, "closed"), "start;closed;", "no end is shown");
        b.alerts.update(true, Some(&end(1, "question")), &now);
        b.alerts.update(false, Some(&end(2, "stopped")), &now);
        assert_eq!(started.get(), 2);
    }

    #[test]
    fn the_clock_reads_as_minutes_and_hours() {
        let at = |s| clock(Duration::from_secs(s));
        assert_eq!([at(7), at(754), at(3723)], ["0:07", "12:34", "1:02:03"]);
    }
}
