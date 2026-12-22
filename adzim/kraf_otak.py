#!/usr/bin/env python3
"""kraf-otak: Adzim's brain for FotoKraf, VektorKraf and SuaraKraf (AdzimKraf). The same file is in each fork.

The app's Adzim panel (adzim_panel.rs) starts it the first time it opens, and it ends with the app. It reads the
editor's messages from files in ADZIM_DIR, asks the brain picked in the panel ("claude" = Claude Code, "chatgpt" =
Codex CLI, both with the editor's own logins, no API keys) and writes the chat back:

  ADZIM_DIR/inbox/<id>.json   the panel's messages {"id", "text", "files", "t"}; taken and deleted here
  ADZIM_DIR/state.json        {"lines": [{"who", "text", "id"?}], "busy", "status"}; written here only
  ADZIM_DIR/settings.json     {"brain"}; written by the panel
  ADZIM_DIR/stop, clear       present once: stop the answer being made / start a new conversation
  ADZIM_DIR/sessions.json     the brains' sessions, so a conversation goes on after a restart
  ADZIM_DIR/unfinished.json   a job cut off (Stop, the time limit, the app closing): "continue" goes on with it

Both brains get the app's guide (<APP>.md beside this file, as CLAUDE.md / AGENTS.md in their work folder) and one
tool: the app's own MCP server (its CLI bridged to the control channel the launcher opened: ADZIM_CTL_PORT, and the
token in the app's environment, which this program inherits)."""
import json, os, re, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))   # agent_jobs.py, beside this file (python -I leaves it out)
import agent_jobs as jobs
from agent_jobs import Cut, Job

# the log (this program's stdout, a file) in UTF-8, not the PC's code page (cp1252 on Windows): a message or an answer
# with a character cp1252 lacks (an emoji, most scripts) would otherwise stop the brain when it is logged
for _s in (sys.stdout, sys.stderr):
    try: _s.reconfigure(encoding="utf-8", errors="replace")
    except (AttributeError, ValueError): pass

# key = the MCP server's name (tools are mcp__<key>__*), cli = beside the app in Contents/MacOS, name = what the editor
# sees (the app was renamed; the internal name keeps its data folder, guide file and bundle id)
APPS = {
    "FotoKraf": {"name": "PhotoAI", "key": "photocraft", "cli": "photocraft-cli", "what": "image",
                 "token": "PHOTOCRAFT_CONTROL_TOKEN", "args": lambda p: ["mcp", "--bridge", f"127.0.0.1:{p}"]},
    "VektorKraf": {"name": "VectorAI", "key": "vectorcraft", "cli": "vectorcraft-cli", "what": "document",
                   "token": "VECTORCRAFT_CONTROL_TOKEN", "args": lambda p: ["mcp", "--connect", f"127.0.0.1:{p}"]},
    "SuaraKraf": {"name": "AudioAI", "key": "soundcraft", "cli": "soundcraft-cli", "what": "session", "token": "",
                  "args": lambda p: ["mcp", "--connect", str(p)]},
    # WordCraft's plain `mcp` finds the open window by the connection file in the app's settings folder
    # (WORDCRAFT_PROFILE_DIR from the launcher); ADZIM_DIR tells it the Agent panel lets it in
    "WordAI": {"name": "WordAI", "key": "wordcraft", "cli": "wordcraft-cli", "what": "document", "token": "",
               "args": lambda p: ["mcp"], "pass": ("WORDCRAFT_PROFILE_DIR", "ADZIM_DIR")},
    # EffectCraft's plain `mcp` finds the open window by the connection file in the app's settings folder
    # (EFFECTCRAFT_CONFIG_DIR from the launcher); ADZIM_DIR tells it the Agent panel lets it in
    "EffectAI": {"name": "EffectAI", "key": "effectcraft", "cli": "effectcraft-cli", "what": "composition", "token": "",
                 "args": lambda p: ["mcp"], "pass": ("EFFECTCRAFT_CONFIG_DIR", "ADZIM_DIR")},
    # GridCraft's plain `mcp` finds the open window by the connection file in the app's settings folder
    # (GRIDCRAFT_PROFILE_DIR from the launcher); ADZIM_DIR tells it the Agent panel lets it in
    "GridAI": {"name": "GridAI", "key": "gridcraft", "cli": "gridcraft-cli", "what": "workbook", "token": "",
               "args": lambda p: ["mcp"], "pass": ("GRIDCRAFT_PROFILE_DIR", "ADZIM_DIR")},
}
_raw = os.environ.get("ADZIM_APP", "FotoKraf")
APP = next((k for k, v in APPS.items() if _raw in (k, v["name"])), _raw)   # the internal name
NAME = APPS[APP]["name"]                                                  # the name the editor sees
DIR = Path(os.environ.get("ADZIM_DIR") or Path.home() / "Library/Application Support" / APP / "adzim")
HERE = Path(__file__).resolve().parent
MACOS = HERE.parent.parent / "MacOS"
WIN = os.name == "nt"
BRAINS = ("claude", "chatgpt")
DEFAULT_BRAIN = "claude"
# the brains the panel signs in to itself (no terminal, Log in / Sign out in its menu): both, in every build
LOGIN_BRAINS = ("claude", "chatgpt")
WORK = DIR / "work"
OUT = Path.home() / "Adzim" / NAME           # where finished files go
PORT = os.environ.get("ADZIM_CTL_PORT", "")
PPID = int(os.environ.get("ADZIM_PPID") or os.getppid())
TIMEOUT = jobs.LIMIT                         # one message at most this long (5 hours; "continue" gives it 5 more)
MAX_LINES = 200
CONTEXT_LINES = 10                           # chat lines handed to a brain the editor just switched to
LABEL = {"claude": "Claude", "chatgpt": "ChatGPT"}
NO_WINDOW = {"creationflags": 0x08000000} if os.name == "nt" else {}   # CREATE_NO_WINDOW: no console flashing up

A = APPS[APP]
# the app's CLI: beside the app in Contents/MacOS, or (Windows) <app>\adzim\<cli>.exe beside this file
CLI = os.environ.get("ADZIM_CLI") or str(HERE / f"{A['cli']}.exe" if WIN else MACOS / A["cli"])


def exe(name):
    """a tool's full path (the app's own tools\\ folder is first on PATH; codex.cmd from npm on Windows; Claude
    Code's own installer puts claude in ~/.local/bin, which may not be on the app's PATH)"""
    local = Path.home() / ".local/bin" / (name + (".exe" if WIN else ""))
    return shutil.which(name) or (str(local) if local.exists() else name)


def toml(v):
    """a TOML value for `codex -c` (JSON strings and lists are valid TOML, so Windows paths' backslashes survive)"""
    return json.dumps(v)


def log(msg): print(time.strftime("%H:%M:%S"), msg, flush=True)


def read_json(path, default):
    try: return json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError): return default


def write_json(path, value):
    tmp = Path(str(path) + ".tmp")
    tmp.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")
    tmp.replace(path)


class Chat:
    def __init__(self):
        st = read_json(DIR / "state.json", {})
        self.lines = st.get("lines") or []
        self.busy, self.status = False, ""
        self.save()

    def save(self):
        self.lines = self.lines[-MAX_LINES:]
        write_json(DIR / "state.json", {"lines": self.lines, "busy": self.busy, "status": self.status})

    def add(self, who, text, mid=None, files=None):
        line = {"who": who, "text": text}
        if mid: line["id"] = mid
        if files: line["files"] = files
        self.lines.append(line)
        self.save()

    def set(self, busy=None, status=None):
        if busy is not None: self.busy = busy
        if status is not None: self.status = status
        self.save()


CHAT = None
CURRENT = {"proc": None, "job": None}
UNFINISHED = jobs.Unfinished(DIR)


# ---------------------------------------------------------------- the status board in the menu bar, as Ai.man's
# Work that runs past 20 s shows in the Mac's menu bar: one job file in ~/.cache/status-board/jobs, in the format Ai.man's
# Status.app reads (its minutes and the step now), and Status.app is opened (it closes by itself a minute after the last
# job ended). Nothing when this Mac has no Status.app.
class Papan:
    SHORT = 20   # seconds: a quick reply never flashes in the menu bar

    def __init__(self):
        self.file = Path.home() / ".cache" / "status-board" / "jobs" / f"agent-{NAME.lower()}.json"
        self.job, self.since, self.lock = None, None, threading.Lock()

    def board(self):
        for app in (Path.home() / "Applications" / "Status.app", Path.home() / "live-studio" / "app" / "status" / "Status.app"):
            if app.exists(): return app
        return None

    def write(self, j):
        try:
            self.file.parent.mkdir(parents=True, exist_ok=True)
            tmp = self.file.with_suffix(".json.tmp"); tmp.write_text(json.dumps(j), encoding="utf-8"); os.replace(tmp, self.file)
        except Exception as e: log(f"status board: {e}")

    def update(self, busy, line):
        if sys.platform != "darwin": return
        with self.lock:
            now = time.time()
            if busy:
                if self.since is None: self.since = now
                if now - self.since < self.SHORT: return
                if not self.job:
                    app = self.board()
                    if not app: return
                    self.job = {"id": self.file.stem, "tajuk": f"Agent ({NAME})", "mula": self.since}
                    try: subprocess.Popen(["open", "-g", str(app)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    except Exception as e: log(f"status board: {e}")
                self.write({**self.job, "tamat": None, "gagal": None, "pct": None, "baki": None,
                            "nota": (line or "Working…")[:90], "kemaskini": now, "langkah": []})
            else:
                self.since = None
                if self.job:
                    self.write({**self.job, "tamat": now, "gagal": None, "pct": 100, "baki": 0, "nota": "", "kemaskini": now, "langkah": []})
                    self.job = None

    def stopped(self):
        """the brain ends with work on the board: "Stopped", not minutes counting on"""
        with self.lock:
            if self.job:
                now = time.time()
                self.write({**self.job, "tamat": now, "gagal": "Stopped", "pct": None, "baki": 0, "nota": "", "kemaskini": now, "langkah": []})
                self.job = None

    def tick(self):
        while True:
            time.sleep(2)
            try: self.update(CHAT.busy, CHAT.status)
            except Exception: pass


PAPAN = Papan()


def status(line): CHAT.set(status=line)


def mcp_env():
    env = {}
    if A["token"] and os.environ.get(A["token"]): env[A["token"]] = os.environ[A["token"]]
    for k in A.get("pass", ()):
        if os.environ.get(k): env[k] = os.environ[k]
    return env


def tool_label(name):
    t = str(name).split("__")[-1]
    if "list" in t or "describe" in t or "help" in t: return "Finding commands"
    if "inspect" in t or "get" in t or "state" in t or "read" in t: return f"Checking the {A['what']}"
    if "export" in t or "render" in t or "screenshot" in t: return "Looking at the result"
    if "open" in t or "place" in t or "import" in t: return "Opening files"
    if "run" in t or "batch" in t or "exec" in t or "set" in t: return f"Editing the {A['what']}"
    if t in ("Read", "Glob", "Grep"): return "Reading files"
    if t.startswith("Web"): return "Searching the web"
    return "Working"


def watch_stop(p, job):
    """cuts the job off when the panel's Stop is pressed, at the time limit, or when the app closes"""
    while p.poll() is None:
        if (DIR / "stop").exists():
            (DIR / "stop").unlink(missing_ok=True)
            job.cut = "stopped"; jobs.kill_tree(p); log("stopped by the editor"); return
        if job.too_long():
            job.cut = "too_long"; jobs.kill_tree(p); log("the job reached the time limit"); return
        if not parent_alive():
            job.cut = "closed"; jobs.kill_tree(p); log("the app closed during the job"); return
        time.sleep(0.3)


def quiet_job(brain, session):
    """a job no one watches (the usage refresh): no progress line, its session not kept"""
    return Job(brain, LABEL[brain], "", session)


def run_claude(prompt, session, images=(), model="", effort="", job=None):
    job = job or quiet_job("claude", session)
    mcp = {"mcpServers": {A["key"]: {"command": CLI, "args": A["args"](PORT), "env": mcp_env()}}}
    model = model or os.environ.get("ADZIM_CLAUDE_MODEL", "")   # none: the account's own default (each plan has its own)
    args = [exe("claude"), "-p", prompt, "--output-format", "stream-json", "--verbose",
            *(["--model", model] if model else []), *(["--effort", effort] if effort else []),
            "--strict-mcp-config", "--mcp-config", json.dumps(mcp),
            # full access, as the editor chose: every tool (shell, files, the web) without asking
            "--dangerously-skip-permissions",
            "--add-dir", str(Path.home()),
            "--settings", '{"disableAllHooks":true}', "--disable-slash-commands"]
    if session: args += ["--resume", session]
    env = {**os.environ, "MCP_TOOL_TIMEOUT": str(TIMEOUT * 1000)}
    p = subprocess.Popen(args, cwd=WORK, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                         encoding="utf-8", errors="replace", **NO_WINDOW)
    CURRENT["proc"] = p
    threading.Thread(target=watch_stop, args=(p, job), daemon=True).start()
    err = ""
    text, usage = None, {}
    for line in p.stdout:
        try: m = json.loads(line)
        except ValueError: continue
        job.seen_session(m.get("session_id"))
        if m.get("type") == "rate_limit_event":
            info = m.get("rate_limit_info") or {}
            win = info.get("unifiedWindows") or {}
            usage["windows"] = [{"label": {"five_hour": "5-hour", "seven_day": "7-day"}.get(k, k), "used": float(v.get("utilization") or 0),
                                 "resets": v.get("resetsAt")} for k, v in win.items()] or \
                               [{"label": info.get("rateLimitType", "limit"), "used": float(info.get("utilization") or 0), "resets": info.get("resetsAt")}]
        if m.get("type") == "assistant":
            for c in (m.get("message") or {}).get("content") or []:
                if c.get("type") == "tool_use": job.step(tool_label(c.get("name")))
                elif c.get("type") == "text": job.said(c.get("text"))
        if m.get("type") == "result":
            # an error (an expired login, a bad model) comes as the result text, not on stderr
            if m.get("is_error"): text, err = None, str(m.get("result") or "")
            else: text = str(m.get("result") or "")
            u = m.get("usage") or {}; last = (u.get("iterations") or [u])[-1]
            ctx = sum(int(last.get(k) or 0) for k in ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")) + int(last.get("output_tokens") or 0)
            limit = max([int(v.get("contextWindow") or 0) for v in (m.get("modelUsage") or {}).values()] or [0])
            if limit: usage["context"] = {"used": ctx, "limit": limit}
    p.wait()
    if job.cut: raise Cut(job)
    if text is None:
        raise RuntimeError((err or p.stderr.read() or "Claude Code stopped").strip()[-300:])
    return text, job.session, usage


def run_codex(prompt, thread, images=(), model="", effort="", job=None):
    job = job or quiet_job("chatgpt", thread)
    out = tempfile.NamedTemporaryFile(prefix="adzim-", suffix=".txt", delete=False).name
    k = A["key"]
    cfg = ["-c", f'mcp_servers.{k}.command={toml(CLI)}',
           "-c", f'mcp_servers.{k}.args={toml(A["args"](PORT))}',
           "-c", f'mcp_servers.{k}.default_tools_approval_mode="approve"',
           "-c", f'mcp_servers.{k}.tool_timeout_sec={TIMEOUT}',
           "-c", 'approval_policy="never"']
    if mcp_env():
        cfg += ["-c", f"mcp_servers.{k}.env={{ {', '.join(f'{n} = {toml(v)}' for n, v in mcp_env().items())} }}"]
    if model or os.environ.get("ADZIM_CODEX_MODEL"): cfg += ["-m", model or os.environ["ADZIM_CODEX_MODEL"]]
    if effort: cfg += ["-c", f'model_reasoning_effort="{effort}"']
    pics = [a for i in images for a in ("-i", str(i))]
    # full access, as the editor chose: shell commands and files anywhere, with no sandbox and no approvals
    base = [exe("codex"), "exec", "--json", "--ignore-user-config", "--skip-git-repo-check", "--dangerously-bypass-approvals-and-sandbox",
            "-C", str(WORK), "-o", out, *cfg, *pics]
    args = base + (["resume", thread, prompt] if thread else [prompt])
    p = subprocess.Popen(args, cwd=WORK, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                         encoding="utf-8", errors="replace", **NO_WINDOW)
    CURRENT["proc"] = p
    threading.Thread(target=watch_stop, args=(p, job), daemon=True).start()
    err = ""
    for line in p.stdout:
        try: m = json.loads(line)
        except ValueError: continue
        job.seen_session(m.get("thread_id"))
        item = m.get("item") or {}
        if m.get("type") == "item.started": codex_step(job, item)
        if m.get("type") == "item.completed" and item.get("type") == "agent_message": job.said(item.get("text"))
        if m.get("type") in ("error", "turn.failed"): err = json.dumps(m, ensure_ascii=False)[:300]
    p.wait()
    try: text = Path(out).read_text(encoding="utf-8", errors="replace").strip()
    finally: Path(out).unlink(missing_ok=True)
    if job.cut: raise Cut(job)
    new_thread = job.session
    if p.returncode != 0 and not text:
        raise RuntimeError(err or (p.stderr.read() or "Codex stopped").strip()[-300:])
    try: usage = codex_usage(new_thread)
    except Exception as e: usage = {}; log(f"could not read Codex usage: {e}")
    return text, new_thread, usage


def codex_step(job, item):
    """one of Codex's steps starting: a tool, a shell command, a file written or a web search"""
    kind = str(item.get("type", ""))
    if kind == "command_execution": job.step("Running a command")
    elif kind == "file_change": job.step("Writing files")
    elif kind == "web_search": job.step("Searching the web")
    elif "tool" in kind: job.step(tool_label(item.get("tool") or item.get("name") or ""))


def codex_usage(thread):
    """the plan's windows and the context in use, from the newest token_count in this thread's session file"""
    files = sorted((Path.home() / ".codex" / "sessions").glob(f"*/*/*/rollout-*{thread}.jsonl"), key=lambda f: f.stat().st_mtime) if thread else []
    if not files: return {}
    last = None
    for line in files[-1].read_text(encoding="utf-8", errors="replace").splitlines():
        try: m = json.loads(line)
        except ValueError: continue
        if (m.get("payload") or {}).get("type") == "token_count": last = m["payload"]
    if not last: return {}
    usage, rl, info = {}, last.get("rate_limits") or {}, last.get("info") or {}
    names = {300: "5-hour", 10080: "7-day"}
    usage["windows"] = [{"label": names.get(w.get("window_minutes"), f"{w.get('window_minutes')}-min"), "used": float(w.get("used_percent") or 0) / 100,
                         "resets": w.get("resets_at")} for w in (rl.get("primary"), rl.get("secondary")) if w]
    if rl.get("plan_type"): usage["plan"] = str(rl["plan_type"]).capitalize()
    lt, limit = info.get("last_token_usage") or {}, info.get("model_context_window")
    if limit: usage["context"] = {"used": int(lt.get("total_tokens") or 0), "limit": int(limit)}
    return usage


# ---------------------------------------------------------------- the plan's usage, for the panel (usage.json {brain: usage})
def publish_usage(brain, usage):
    saved = read_json(DIR / "usage.json", {})
    saved[brain] = {**usage, "updated": time.time()}
    write_json(DIR / "usage.json", saved)


def refresh_usage(brain, sessions):
    """Refresh pressed: ChatGPT's limits from its newest session file (no request); Claude's from one tiny request
    (Haiku, low effort, its own session: the conversation is not touched), the only way Claude Code reports them"""
    log(f"refresh usage ({brain})")
    CHAT.set(busy=True, status=f"Checking {LABEL[brain]} usage")
    try:
        usage = codex_usage(sessions.get("chatgpt")) if brain == "chatgpt" else {}
        if not usage:
            run = run_claude if brain == "claude" else run_codex
            _, _, usage = run("Reply with just: ok", None, (), "haiku" if brain == "claude" else "", "low")
        if usage: publish_usage(brain, usage)
    except Exception as e:
        log(f"usage refresh failed: {e}")
    CHAT.set(busy=False, status="")


def usage_flag(sessions):
    """the panel's Refresh: a flag file naming the brain"""
    f = DIR / "usage_refresh"
    if f.exists():
        brain = f.read_text().strip(); f.unlink(missing_ok=True)
        if brain in BRAINS: refresh_usage(brain, sessions)


IMAGES = {"jpg", "jpeg", "png", "gif", "webp", "tif", "tiff", "bmp"}


def prompt_for(msgs, brain, last_brain):
    parts = [f"{NAME} (the editor's app). Editor's home: {Path.home()}. Finished files go in {OUT}."]
    if last_brain and last_brain != brain:
        earlier = [l for l in CHAT.lines if l.get("who") in ("me", "adzim")][-CONTEXT_LINES - len(msgs):-len(msgs) or None]
        if earlier:
            parts.append("(The conversation so far, with the other brain:)\n" +
                         "\n".join(f"{'Editor' if l['who'] == 'me' else 'Agent'}: {l['text']}" for l in earlier))
    files = [f for m in msgs for f in m.get("files") or []]
    if files: parts.append("Attached files (on this computer):\n" + "\n".join(f"- {f}" for f in files))
    parts.append("\n\n".join(m.get("text") or "" for m in msgs))
    images = [f for f in files if f.rsplit(".", 1)[-1].lower() in IMAGES and Path(f).is_file()]
    return "\n\n".join(parts), images


CLAUDE_EFFORTS = ["low", "medium", "high", "xhigh", "max"]                  # claude --effort
CLAUDE_MODELS = [("fable", "Fable 5.2"), ("opus", "Opus 5.6"), ("sonnet", "Sonnet 5.6"), ("haiku", "Haiku 5.5")]


def write_catalog():
    """the models and effort levels each brain offers, for the panel's pickers (models.json): Claude Code's aliases,
    and Codex's from `codex debug models` (what this login can use now)"""
    cat = {"claude": [{"id": m, "label": l, "efforts": CLAUDE_EFFORTS} for m, l in CLAUDE_MODELS], "chatgpt": []}
    try:
        r = subprocess.run([exe("codex"), "debug", "models"], **NO_WINDOW, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30)
        for m in json.loads(r.stdout or "{}").get("models", []):
            if m.get("visibility", "list") != "list": continue
            eff = [x["effort"] for x in m.get("supported_reasoning_levels", []) if x.get("effort") != "ultra"]
            cat["chatgpt"].append({"id": m["slug"], "label": m.get("display_name") or m["slug"], "efforts": eff})
    except Exception as e:
        log(f"codex models: {e}")
    write_json(DIR / "models.json", cat)


def wants_go_on(msgs):
    """a message (with no files) that asks to go on with the cut-off job"""
    return len(msgs) == 1 and not msgs[0].get("files") and jobs.wants_continue(msgs[0].get("text"))


def needs_login(err):
    """an error that means the brain is not logged in (or the login expired)"""
    e = str(err).lower()
    return any(w in e for w in ("log in", "login", "logged in", "not authenticated", "unauthorized", "401 ", "sign in"))


# ---- any account, any plan: the models (and effort levels) a brain offers differ by account, so a pick this account
# can't use is tried again with the account's own default
MODEL_WORDS = ("model", "not supported", "unsupported", "not available", "unavailable", "does not have access",
               "no access", "upgrade", "your plan", "effort")


def model_refused(err):
    """an error that means the picked model or effort is not one this account offers"""
    e = str(err).lower()
    return not needs_login(e) and any(w in e for w in MODEL_WORDS)


# ---- the sign-in, without a terminal: ChatGPT (`codex login`) and Claude (`claude auth login`;
# Claude Code is installed first, with Anthropic's own installer, if this computer has none). The
# panel drops a flag file (login, logout: its text names the brain), the login runs here with no window and opens the
# browser at the sign-in page (its URL is passed on too, for an "Open again" button), and each brain's result goes to
# ADZIM_DIR/login.json {brain: {"state": "in"|"out"|"waiting"|"error", "detail", "url", "t"}}.
LOGIN = {"proc": None, "brain": "", "lock": threading.Lock()}
HELPER = {"claude": "Claude Code", "chatgpt": "Codex (the ChatGPT helper)"}


def login_state(brain, state, detail="", url=""):
    with LOGIN["lock"]:
        all_ = read_json(DIR / "login.json", {})
        if not isinstance(all_, dict) or "state" in all_: all_ = {}   # the old one-brain file
        all_[brain] = {"state": state, "detail": detail, "url": url, "t": time.time()}
        write_json(DIR / "login.json", all_)


def status_cmd(brain):
    return [exe("claude"), "auth", "status", "--text"] if brain == "claude" else [exe("codex"), "login", "status"]


def check_login(brain):
    """the brain's sign-in on this computer (exit 0 when signed in), written to login.json"""
    try:
        r = subprocess.run(status_cmd(brain), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30, **NO_WINDOW)
        out = (r.stdout + r.stderr).strip().splitlines()
        login_state(brain, "in" if r.returncode == 0 else "out", out[-1] if out else "")
        return r.returncode == 0
    except FileNotFoundError:
        # Claude Code comes with the first sign-in; Codex is in the app's tools
        if brain == "claude": login_state(brain, "out", "")
        else: login_state(brain, "error", "Codex (the ChatGPT helper) is missing from this app's tools.")
    except Exception as e:
        login_state(brain, "error", str(e)[:200])
    return False


def check_logins():
    for b in LOGIN_BRAINS: check_login(b)


def install_claude():
    """Claude Code, with Anthropic's own installer (into ~/.local/bin), when this computer has none: True when it is there"""
    if exe("claude") != "claude" or shutil.which("claude"): return True
    login_state("claude", "waiting", "Installing Claude Code (the first time only, about a minute)…")
    cmd = (["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "irm https://claude.ai/install.ps1 | iex"] if WIN
           else ["bash", "-c", "curl -fsSL https://claude.ai/install.sh | bash"])
    try:
        r = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8", errors="replace",
                           timeout=600, **NO_WINDOW)
        log(f"install Claude Code: exit {r.returncode}: {(r.stdout + r.stderr).strip()[-300:]}")
    except Exception as e:
        log(f"install Claude Code: {e}")
    if exe("claude") != "claude": return True
    login_state("claude", "error", "Claude Code could not be installed. Check the internet connection, then try again.")
    return False


def run_login(brain):
    """the login in the background: it opens the browser; this waits until the editor finishes there (10 min)"""
    if brain == "claude" and not install_claude(): return
    cmd = [exe("claude"), "auth", "login", "--claudeai"] if brain == "claude" else [exe("codex"), "login"]
    try:
        # stdin stays open (and empty): Claude Code's login waits there for a pasted code if the browser's return fails
        p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True, encoding="utf-8", errors="replace", **NO_WINDOW)
    except FileNotFoundError:
        login_state(brain, "error", f"{HELPER[brain]} is missing on this computer."); return
    LOGIN["proc"], LOGIN["brain"] = p, brain
    login_state(brain, "waiting", "Finish signing in in your browser.")
    timer = threading.Timer(600, p.kill); timer.start()
    url = ""
    for line in p.stdout:
        log(f"login ({brain}): {line.rstrip()[:200]}")
        m = re.search(r"https://\S+", line)
        if m and not url:
            url = m.group(0); login_state(brain, "waiting", "Finish signing in in your browser.", url)
        if brain == "claude" and re.search(r"(?i)login successful|logged in", line): break   # done: don't wait on stdin
    timer.cancel()
    if p.poll() is None:
        try: p.wait(timeout=5)
        except subprocess.TimeoutExpired: p.kill()
    LOGIN["proc"], LOGIN["brain"] = None, ""
    if check_login(brain):
        log(f"{LABEL[brain]}: logged in"); write_catalog()   # the models this account can use
    else:
        login_state(brain, "out", "The sign-in was not finished. Try again.")


def flag_brain(name):
    """a flag file's brain (its text), or the first the panel signs in to"""
    t = (DIR / name).read_text(encoding="utf-8", errors="replace").strip() if (DIR / name).exists() else ""
    (DIR / name).unlink(missing_ok=True)
    return t if t in LOGIN_BRAINS else LOGIN_BRAINS[0]


def login_flags():
    """the panel's login screen and menu: login, login_cancel, logout (flag files, present once)"""
    if (DIR / "login").exists():
        b = flag_brain("login")
        if not LOGIN["proc"]: threading.Thread(target=run_login, args=(b,), daemon=True).start()
    if (DIR / "login_cancel").exists():
        (DIR / "login_cancel").unlink(missing_ok=True)
        if LOGIN["proc"]: LOGIN["proc"].kill()
    if (DIR / "logout").exists():
        b = flag_brain("logout")
        cmd = [exe("claude"), "auth", "logout"] if b == "claude" else [exe("codex"), "logout"]
        try: subprocess.run(cmd, capture_output=True, timeout=30, **NO_WINDOW)
        except Exception as e: log(f"logout: {e}")
        check_login(b)


def take_inbox():
    msgs = []
    for f in sorted((DIR / "inbox").glob("*.json")):
        m = read_json(f, None)
        f.unlink(missing_ok=True)
        if m: msgs.append(m)
    return msgs


def parent_alive():
    if WIN:   # os.kill(pid, 0) would send Ctrl+C on Windows: ask the process's exit code instead
        import ctypes
        k = ctypes.windll.kernel32
        h = k.OpenProcess(0x1000, False, PPID)   # PROCESS_QUERY_LIMITED_INFORMATION
        if not h: return False
        code = ctypes.c_ulong()
        ok = k.GetExitCodeProcess(h, ctypes.byref(code)); k.CloseHandle(h)
        return bool(ok) and code.value == 259     # STILL_ACTIVE
    try: os.kill(PPID, 0); return True
    except OSError: return False


def files_note():
    """the guide's part on files: the editor gave both brains full access to this computer"""
    drives = [f"{d}:" for d in "ABCDEFGHIJKLMNOPQRSTUVWXYZ" if WIN and os.path.isdir(f"{d}:\\")] or ["/"]
    return ("\n\n## Files on this computer\n"
            f"You have full access to every file on this computer ({', '.join(drives)}): when the editor asks, find, read, "
            f"copy, move or write any file or folder there with your own tools (reading files, the shell). If {NAME}'s app "
            f"refuses a path, copy the file into {OUT} first and use that copy. Ask before deleting or overwriting anything "
            "the editor did not name.\n")


def main():
    global CHAT
    for d in (DIR / "inbox", WORK, OUT): d.mkdir(parents=True, exist_ok=True)
    guide = HERE / f"{APP.upper()}.md"
    text = (guide.read_text(encoding="utf-8") if guide.is_file() else "") + files_note()
    for name in ("CLAUDE.md", "AGENTS.md"): (WORK / name).write_text(text, encoding="utf-8")
    CHAT = Chat()
    threading.Thread(target=PAPAN.tick, daemon=True).start()
    import atexit; atexit.register(PAPAN.stopped)
    def quit_now(*_):   # launchd ends the brain together with the app: the chat goes with them, a running job is kept
        job = CURRENT.get("job")
        if job and not job.done:
            job.cut = "closed"; UNFINISHED.keep(job)
        write_json(DIR / "sessions.json", {}); CHAT.lines = []; CHAT.set(busy=False, status="")
        log("the app quit: the chat is cleared"); os._exit(0)
    signal.signal(signal.SIGTERM, quit_now)
    threading.Thread(target=write_catalog, daemon=True).start()
    for f in ("login_cancel", "logout"): (DIR / f).unlink(missing_ok=True)   # "login" may be the panel's, just pressed
    threading.Thread(target=check_logins, daemon=True).start()
    CHAT.set(busy=False, status="")
    left = UNFINISHED.get()
    if left and left.get("reason") == "closed":   # the app closed during a job: say so, and how to go on
        CHAT.add("note", jobs.resume_note(left, NAME))
    sessions = read_json(DIR / "sessions.json", {})
    last_brain = sessions.get("last")
    for tool in ("claude", "codex"):
        if exe(tool) == tool: log(f"warning: '{tool}' is not on the PATH")
    log(f"{NAME} brain up: control port {PORT or '?'}, MCP {CLI}")
    while parent_alive():
        if (DIR / "clear").exists():
            (DIR / "clear").unlink(missing_ok=True)
            sessions = {}; write_json(DIR / "sessions.json", sessions); UNFINISHED.drop()
            CHAT.lines = []; CHAT.set(busy=False, status="")
        (DIR / "stop").unlink(missing_ok=True)       # a Stop pressed while idle means nothing
        login_flags()
        usage_flag(sessions)
        msgs = take_inbox()
        if not msgs:
            time.sleep(0.4); continue
        for m in msgs:
            CHAT.add("me", (m.get("text") or "").strip(), m.get("id"), m.get("files") or None)
        settings = read_json(DIR / "settings.json", {})
        brain = settings.get("brain", DEFAULT_BRAIN)
        if brain not in BRAINS: brain = DEFAULT_BRAIN
        pick = lambda key: (settings.get(key) or {}).get(brain, "") if isinstance(settings.get(key), dict) else ""
        model, effort = pick("model"), pick("effort")
        CHAT.set(busy=True, status=f"Thinking ({LABEL[brain]}{' · ' + model if model else ''})")
        prompt, images = prompt_for(msgs, brain, last_brain)
        asked = "\n\n".join((m.get("text") or "").strip() for m in msgs).strip()
        left = UNFINISHED.get()
        session = sessions.get(brain)
        if left and wants_go_on(msgs):
            # "continue": the cut-off job's own session, told what was done; the counts go on from there
            if left.get("brain") == brain and left.get("session"): session = left["session"]
            prompt = jobs.resume_prompt(left, NAME, A["what"], extra=prompt if last_brain and last_brain != brain else "")
            job = Job(brain, LABEL[brain], left["request"], session, status, None, before=left)
            log(f"going on with the cut-off job ({left.get('reason')}, {left.get('steps')} steps)")
        else:
            if left: UNFINISHED.drop()        # a new request: the cut-off job is left as it is
            job = Job(brain, LABEL[brain], asked or "(the attached files)", session, status, None)
        def keep_session(sid, brain=brain):
            sessions[brain] = sid; write_json(DIR / "sessions.json", sessions)
        job.on_session = keep_session
        CURRENT["job"] = job
        job.start_ticking()
        try:
            run = run_claude if brain == "claude" else run_codex
            try:
                text, sid, usage = run(prompt, session, images, model, effort, job)
            except RuntimeError as e:
                # a model or effort this account's plan doesn't offer: once more with the account's own defaults
                if not (model or effort) or not model_refused(e) or job.steps: raise
                log(f"{brain}: {model or '(default model)'} {effort or ''} refused ({e}); again with this account's defaults")
                model, effort = "", ""
                text, sid, usage = run(prompt, job.session, images, model, effort, job)
            if usage: publish_usage(brain, usage)
            sessions[brain] = sid; sessions["last"] = brain; last_brain = brain
            write_json(DIR / "sessions.json", sessions)
            UNFINISHED.drop()
            CHAT.add("adzim", text.strip() or "(no answer)")
        except Cut as cut:
            rec = UNFINISHED.keep(cut.job)
            sessions["last"] = brain; last_brain = brain; write_json(DIR / "sessions.json", sessions)
            if cut.job.partial(): CHAT.add("adzim", cut.job.partial())
            CHAT.add("note", jobs.cut_note(rec, NAME))
        except FileNotFoundError:
            if brain in LOGIN_BRAINS: check_login(brain)   # the panel offers the sign-in (which installs Claude Code)
            CHAT.add("note", f"{LABEL[brain]} is not installed on this computer ({'claude' if brain == 'claude' else 'codex'} command).")
        except Exception as e:
            log(f"error: {e}")
            if needs_login(e):
                if brain in LOGIN_BRAINS: check_login(brain)   # the panel shows its login screen
                CHAT.add("note", f"{LABEL[brain]} needs you to sign in. Press \"Log in with {LABEL[brain]}\", finish signing in "
                                 "in your browser, then send your message again.")
            elif job.steps:
                # it failed part way (a lost connection): what it did is kept, and "continue" goes on with it
                job.cut = "error"; rec = UNFINISHED.keep(job)
                CHAT.add("note", f"{LABEL[brain]} stopped: {e}\n\n" + jobs.cut_note(rec, NAME))
            else:
                CHAT.add("note", f"{LABEL[brain]} stopped: {e}")
        finally:
            job.finish(); CURRENT["job"] = None
        CHAT.set(busy=False, status="")
    # the app quit: its chat goes with it (the launcher clears it again on the next start, after a crash)
    write_json(DIR / "sessions.json", {}); CHAT.lines = []; CHAT.set(busy=False, status="")
    log("the app closed; the chat is cleared and the brain ends")


if __name__ == "__main__":
    try: main()
    except KeyboardInterrupt: pass
