"""agent_jobs: long Agent jobs for every brain (PremiereAI's adzim_otak.py and kraf_otak.py of VectorAI, WordAI and
EffectAI): the progress line the panel shows while a job runs, and what a cut-off job leaves behind so that
"continue" carries on from where it stopped instead of starting again.

A job is cut off when the editor presses Stop, when it reaches the time limit, when the app closes, or when the brain
fails part way (a lost connection). Its session id is kept the moment the brain names it, and the request, the steps
done and the brain's last words go to ADZIM_DIR/unfinished.json, which outlives the app closing. The next message that
asks to go on ("continue", "teruskan", "try again"...) resumes that session with a prompt that says what was done.

Each brain copies this file beside itself (the app's build does it) and imports it."""
import json, os, re, threading, time
from pathlib import Path

LIMIT = 5 * 60 * 60          # one message at most this long (5 hours); "continue" gives the job another 5 hours
TICK = 10                    # seconds between the progress line's updates while a step runs long

# why a job was cut off: what the panel says, and what the brain is told on "continue"
REASONS = {
    "stopped": ("you pressed Stop", "the editor pressed Stop"),
    "too_long": ("it reached the 5-hour limit", "it reached the 5-hour limit for one message"),
    "closed": ("the app was closed", "the app was closed (it may have been opened again since)"),
    "error": ("it ran into a problem", "it ran into a problem"),
}

# what asks to go on with the cut-off job (English and Malay), in a short message
GO_ON = ("continue", "carry on", "go on", "keep going", "resume", "retry", "try again", "finish it", "finish the job",
         "teruskan", "terus", "sambung", "sambungkan", "cuba lagi", "lanjut", "lanjutkan", "siapkan", "habiskan")
GO_ON_MAX = 60               # characters: a longer message is a new request


def elapsed(secs):
    """a job's time so far, as the progress line writes it"""
    secs = max(0, int(secs))
    if secs < 60: return f"{secs} s"
    m = secs // 60
    return f"{m} min" if m < 60 else f"{m // 60} h {m % 60:02d} min"


def progress_line(label, brain, secs, steps):
    """the panel's status while a job runs: what it does now, then (once it runs a while) the time and the steps done"""
    parts = [f"{label} ({brain})"]
    if secs >= TICK: parts.append(elapsed(secs))
    if steps: parts.append(f"{steps} step{'' if steps == 1 else 's'} done")
    return " · ".join(parts)


LEAD = ("ok", "okay", "yes", "ya", "yup", "please", "pls", "tolong", "sila", "boleh", "jom", "now", "so", "and")


def wants_continue(text):
    """whether a message asks to go on with the cut-off job, rather than being a new request: a short message that
    starts with a go-on word (after "ok", "please", "tolong"...), so "add a title that says continue" is a request"""
    t = re.sub(r"[^\w\s]", " ", (text or "").lower()).strip()
    if not t or len(t) > GO_ON_MAX: return False
    words = t.split()
    while words and words[0] in LEAD: words.pop(0)
    t = " ".join(words) + " "
    return any(t.startswith(w + " ") for w in GO_ON)


def kill_tree(p):
    """ends a brain and everything it started: on Windows a `codex.cmd` (npm) is a shell whose child keeps the output
    open, so killing the shell alone would leave the brain waiting for it"""
    if os.name == "nt":
        try:
            import subprocess
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(p.pid)], capture_output=True, timeout=15,
                           creationflags=0x08000000)   # CREATE_NO_WINDOW
        except Exception:
            pass
    try: p.kill()
    except OSError: pass


def short(text, n):
    text = " ".join(str(text or "").split())
    return text if len(text) <= n else text[: n - 1] + "…"


class Cut(Exception):
    """a job cut off before it finished (Stop, the time limit, the app closing); `job` has what it did"""
    def __init__(self, job):
        super().__init__(job.cut)
        self.job = job


class Job:
    """one message's work. `on_status(line)` shows the progress line; `on_session(sid)` keeps the brain's session id
    the moment it is named. `before` is the cut-off job this one goes on with ({"steps", "secs"}), so the counts go on."""

    def __init__(self, brain, label, request, session=None, on_status=None, on_session=None, before=None, limit=LIMIT,
                 clock=time.time):
        self.brain, self.label, self.request, self.session = brain, label, request, session
        self.on_status, self.on_session, self.limit, self.clock = on_status, on_session, limit, clock
        before = before or {}
        self.steps_before, self.secs_before = int(before.get("steps") or 0), float(before.get("secs") or 0)
        self.t0, self.steps, self.words, self.doing = clock(), 0, [], "Thinking"
        self.cut = ""               # "" while it runs; else why it was cut off (REASONS)
        self.done = False

    # ---- what the brain reports while it works
    def seen_session(self, sid):
        if sid and sid != self.session:
            self.session = sid
            if self.on_session: self.on_session(sid)

    def step(self, doing):
        self.steps += 1
        self.doing = doing or self.doing
        self.show()

    def said(self, text):
        text = (text or "").strip()
        if text: self.words.append(text)

    # ---- the progress line
    def secs(self):
        return self.clock() - self.t0

    def show(self):
        if self.on_status and not self.done:
            self.on_status(progress_line(self.doing, self.brain_label(), self.secs_before + self.secs(), self.steps_before + self.steps))

    def brain_label(self):
        return {"claude": "Claude", "chatgpt": "ChatGPT"}.get(self.brain, self.brain)

    def tick(self):
        """keeps the time on the progress line moving while one step runs long"""
        while not self.done:
            time.sleep(TICK)
            if not self.done and self.steps: self.show()

    def start_ticking(self):
        threading.Thread(target=self.tick, daemon=True).start()

    def too_long(self):
        return self.secs() > self.limit

    # ---- the end
    def finish(self):
        self.done = True

    def record(self):
        """what unfinished.json keeps of a cut-off job"""
        return {"brain": self.brain, "session": self.session, "request": self.request, "reason": self.cut or "error",
                "steps": self.steps_before + self.steps, "secs": round(self.secs_before + self.secs()),
                "last_words": short(self.words[-1], 1200) if self.words else "", "t": time.time()}

    def partial(self):
        """the brain's words before it was cut off, for the chat (none: nothing to show)"""
        return "\n\n".join(self.words[-3:]).strip()


def cut_note(record, app):
    """the chat's note when a job is cut off: what was done, and how to go on"""
    why = REASONS.get(record.get("reason"), REASONS["error"])[0]
    done = record.get("steps") or 0
    what = f" after {elapsed(record.get('secs') or 0)} ({done} step{'' if done == 1 else 's'} done)" if done else ""
    keep = "What it did so far is kept in " + app + ". " if done else ""
    return f"The job stopped{what} because {why}. {keep}Send \"continue\" to carry on from where it stopped."


def resume_note(record, app):
    """the chat's note on the next start, when the app closed during a job"""
    return (f"Your last request was cut off ({short(record.get('request'), 120)}). " + cut_note(record, app))


def resume_prompt(record, app, what, extra=""):
    """the brain's prompt for "continue": the request, why it stopped, what was done, and to go on without redoing"""
    why = REASONS.get(record.get("reason"), REASONS["error"])[1]
    parts = [f"Your previous turn was cut off before it finished, because {why}. The editor's request was:",
             str(record.get("request") or "").strip()]
    done = record.get("steps") or 0
    if done: parts.append(f"You had done {done} step{'' if done == 1 else 's'} in {elapsed(record.get('secs') or 0)}.")
    if record.get("last_words"): parts.append("Your last words before it stopped were:\n" + record["last_words"])
    parts.append(f"First check the {what}'s current state in {app} (if the app was closed and opened again, open the "
                 "project again), then carry on from where you stopped and finish the request. Do not redo steps that "
                 "are already done.")
    if extra: parts.append(extra)
    return "\n\n".join(parts)


class Unfinished:
    """ADZIM_DIR/unfinished.json: the one cut-off job "continue" can go on with"""

    def __init__(self, folder):
        self.path = Path(folder) / "unfinished.json"

    def get(self):
        try:
            v = json.loads(self.path.read_text(encoding="utf-8"))
            return v if isinstance(v, dict) and v.get("request") else None
        except (OSError, ValueError):
            return None

    def keep(self, job):
        rec = job.record()
        tmp = Path(str(self.path) + ".tmp")
        tmp.write_text(json.dumps(rec, ensure_ascii=False), encoding="utf-8")
        os.replace(tmp, self.path)
        return rec

    def drop(self):
        try: self.path.unlink()
        except OSError: pass
