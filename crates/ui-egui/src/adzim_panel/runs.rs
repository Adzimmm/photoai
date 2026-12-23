//! The Agent's runs: from the editor's message to its end. The timer's words, and what `agent_alert.rs` (the timer, the
//! sounds and the notification, the same file as adzim-agent's) needs from this app.

use super::{Panel, app_title, brain_command, brain_script, no_window};
use crate::agent_alert::{Now, clock};

impl Panel {
    /// A message is being answered: the brain works, or has not taken it yet.
    pub(super) fn working(&self) -> bool {
        self.busy || !self.pending.is_empty()
    }

    /// Notices the end of a run: its sound, its notification.
    pub(super) fn alerts_tick(&mut self, ctx: &egui::Context) {
        let busy = self.working();
        let app = app_title(self.app);
        let script = brain_script().map(|p| p.with_file_name("agent_alert.py")).filter(|p| p.is_file());
        let python = |script: &std::path::Path| {
            let mut c = brain_command(script);
            no_window(&mut c);
            c
        };
        let now = Now { app: &app, focused: in_front(ctx), recording: false, python: &python, script };
        if std::mem::take(&mut self.brain_failed) {
            self.alerts.fail(&now);
        }
        self.alerts.update(busy, self.outcome.as_ref(), &now);
    }

    /// The timer's line above the chat box: the time so far, or how the last run ended and its total. The flag: running.
    pub(super) fn run_line(&self) -> Option<(String, bool)> {
        if let Some(d) = self.alerts.running() {
            return Some((format!("Working for {}", clock(d)), true));
        }
        let (end, d) = self.alerts.last()?;
        Some((end.words(d), false))
    }

    /// The brain's progress line without the time in it, while the timer shows a better one.
    pub(super) fn status_shown(&self) -> String {
        if self.alerts.running().is_some() { without_time(&self.status) } else { self.status.clone() }
    }
}

/// "Moving a layer (Claude) · 2 min · 5 steps done" without "2 min" (the brain writes "40 s", "2 min" or "1 h 05 min").
fn without_time(status: &str) -> String {
    let is_time = |part: &str| {
        let words: Vec<&str> = part.split(' ').collect();
        words.len().is_multiple_of(2) && words.chunks(2).all(|w| w[0].parse::<u32>().is_ok() && matches!(w[1], "s" | "min" | "h"))
    };
    status.split(" · ").filter(|part| !is_time(part)).collect::<Vec<_>>().join(" · ")
}

/// Whether one of the app's windows has the keyboard and is not minimised. Without word of any window (a test), the
/// input's own focus.
pub(super) fn in_front(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        let known: Vec<bool> = i.raw.viewports.values().filter_map(|v| Some(v.focused? && v.minimized != Some(true))).collect();
        if known.is_empty() { i.raw.focused } else { known.contains(&true) }
    })
}
