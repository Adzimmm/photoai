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

Both brains get the app's guide (<APP>.md beside this file, as CLAUDE.md / AGENTS.md in their work folder) and one
tool: the app's own MCP server (its CLI bridged to the control channel the launcher opened: ADZIM_CTL_PORT, and the
token in the app's environment, which this program inherits)."""
import json, os, platform, re, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path

# key = the MCP server's name (tools are mcp__<key>__*), cli = beside the app in Contents/MacOS, name = what the editor
# sees (the app was renamed; the internal name keeps its data folder, guide file and bundle id)
APPS = {
    "FotoKraf": {"name": "PhotoAI", "key": "photocraft", "cli": "photocraft-cli", "what": "image",
                 "token": "PHOTOCRAFT_CONTROL_TOKEN", "args": lambda p: ["mcp", "--bridge", f"127.0.0.1:{p}"]},
    "VektorKraf": {"name": "VectorAI", "key": "vectorcraft", "cli": "vectorcraft-cli", "what": "document",
                   "token": "VECTORCRAFT_CONTROL_TOKEN", "args": lambda p: ["mcp", "--connect", f"127.0.0.1:{p}"]},
    "SuaraKraf": {"name": "AudioAI", "key": "soundcraft", "cli": "soundcraft-cli", "what": "session", "token": "",
                  "args": lambda p: ["mcp", "--connect", str(p)]},
}
_raw = os.environ.get("ADZIM_APP", "FotoKraf")
APP = next((k for k, v in APPS.items() if _raw in (k, v["name"])), _raw)   # the internal name
NAME = APPS[APP]["name"]                                                  # the name the editor sees
DIR = Path(os.environ.get("ADZIM_DIR") or Path.home() / "Library/Application Support" / APP / "adzim")
HERE = Path(__file__).resolve().parent
MACOS = HERE.parent.parent / "MacOS"
WIN = os.name == "nt"
# AiClient (the build given to clients, ADZIM_CLIENT=1 from its launcher or panel): both brains, picked for each message
# (route()), and the panel has no switch; it checks in with AiClient Monitor
CLIENT = os.environ.get("ADZIM_CLIENT") == "1"
BRAINS = ("claude", "chatgpt")
DEFAULT_BRAIN = "chatgpt" if CLIENT else "claude"
# the brains the panel signs in to itself (no terminal): both in a client build, ChatGPT in the owner's app
LOGIN_BRAINS = ("claude", "chatgpt") if CLIENT else ("chatgpt",)
WORK = DIR / "work"
OUT = Path.home() / "Adzim" / NAME           # where finished files go
PORT = os.environ.get("ADZIM_CTL_PORT", "")
PPID = int(os.environ.get("ADZIM_PPID") or os.getppid())
TIMEOUT = 15 * 60
MAX_LINES = 200
CONTEXT_LINES = 10                           # chat lines handed to a brain the editor just switched to
LABEL = {"claude": "Claude", "chatgpt": "ChatGPT"}
NO_WINDOW = {"creationflags": 0x08000000} if os.name == "nt" else {}   # CREATE_NO_WINDOW: no console flashing up

A = APPS[APP]
# the app's CLI: beside the app in Contents/MacOS, or (Windows) <app>\adzim\<cli>.exe beside this file
CLI = os.environ.get("ADZIM_CLI") or str(HERE / f"{A['cli']}.exe" if WIN else MACOS / A["cli"])


def exe(name):
    """a tool's full path (a client build's own tools\\ folder is first on PATH; codex.cmd from npm on Windows; Claude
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
CURRENT = {"proc": None}


def status(line): CHAT.set(status=line)


def mcp_env():
    env = {}
    if A["token"] and os.environ.get(A["token"]): env[A["token"]] = os.environ[A["token"]]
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


def watch_stop(p):
    """kills the brain when the panel's Stop is pressed"""
    while p.poll() is None:
        if (DIR / "stop").exists():
            (DIR / "stop").unlink(missing_ok=True)
            p.kill(); log("stopped by the editor"); return
        time.sleep(0.3)


def run_claude(prompt, session, images=(), model="", effort=""):
    mcp = {"mcpServers": {A["key"]: {"command": CLI, "args": A["args"](PORT), "env": mcp_env()}}}
    args = [exe("claude"), "-p", prompt, "--output-format", "stream-json", "--verbose",
            "--model", model or os.environ.get("ADZIM_CLAUDE_MODEL", "opus"), *(["--effort", effort] if effort else []),
            "--strict-mcp-config", "--mcp-config", json.dumps(mcp),
            "--allowedTools", f"mcp__{A['key']},Read,Glob,Grep,WebSearch,WebFetch",
            "--add-dir", str(Path.home()),
            "--settings", '{"disableAllHooks":true}', "--disable-slash-commands"]
    if session: args += ["--resume", session]
    env = {**os.environ, "MCP_TOOL_TIMEOUT": str(TIMEOUT * 1000)}
    p = subprocess.Popen(args, cwd=WORK, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                         encoding="utf-8", errors="replace", **NO_WINDOW)
    CURRENT["proc"] = p
    threading.Thread(target=watch_stop, args=(p,), daemon=True).start()
    err = ""
    text, new_session, t0 = None, session, time.time()
    for line in p.stdout:
        try: m = json.loads(line)
        except ValueError: continue
        new_session = m.get("session_id") or new_session
        if m.get("type") == "assistant":
            for c in (m.get("message") or {}).get("content") or []:
                if c.get("type") == "tool_use": status(f"{tool_label(c.get('name'))} (Claude)")
        if m.get("type") == "result":
            # an error (an expired login, a bad model) comes as the result text, not on stderr
            if m.get("is_error"): text, err = None, str(m.get("result") or "")
            else: text = str(m.get("result") or "")
        if time.time() - t0 > TIMEOUT: p.kill(); break
    p.wait()
    if text is None:
        if p.returncode in (-9, 137): return "(stopped)", new_session
        raise RuntimeError((err or p.stderr.read() or "Claude Code stopped").strip()[-300:])
    return text, new_session


def run_codex(prompt, thread, images=(), model="", effort=""):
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
    base = [exe("codex"), "exec", "--json", "--ignore-user-config", "--skip-git-repo-check", "-s", "read-only", "-C", str(WORK), "-o", out, *cfg, *pics]
    args = base + (["resume", thread, prompt] if thread else [prompt])
    p = subprocess.Popen(args, cwd=WORK, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                         encoding="utf-8", errors="replace", **NO_WINDOW)
    CURRENT["proc"] = p
    threading.Thread(target=watch_stop, args=(p,), daemon=True).start()
    new_thread, t0, err = thread, time.time(), ""
    for line in p.stdout:
        try: m = json.loads(line)
        except ValueError: continue
        new_thread = m.get("thread_id") or new_thread
        item = m.get("item") or {}
        if m.get("type") == "item.started" and "tool" in str(item.get("type", "")):
            status(f"{tool_label(item.get('tool') or item.get('name') or '')} (ChatGPT)")
        if m.get("type") in ("error", "turn.failed"): err = json.dumps(m, ensure_ascii=False)[:300]
        if time.time() - t0 > TIMEOUT: p.kill(); break
    p.wait()
    try: text = Path(out).read_text(encoding="utf-8", errors="replace").strip()
    finally: Path(out).unlink(missing_ok=True)
    if p.returncode != 0 and not text:
        if p.returncode in (-9, 137): return "(stopped)", new_thread
        raise RuntimeError(err or (p.stderr.read() or "Codex stopped").strip()[-300:])
    return text, new_thread


IMAGES = {"jpg", "jpeg", "png", "gif", "webp", "tif", "tiff", "bmp"}


def prompt_for(msgs, brain, last_brain):
    parts = [f"{NAME} (the editor's app). Editor's home: {Path.home()}. Finished files go in {OUT}."]
    if last_brain and last_brain != brain:
        earlier = [l for l in CHAT.lines if l.get("who") in ("me", "adzim")][-CONTEXT_LINES - len(msgs):-len(msgs) or None]
        if earlier:
            parts.append("(The conversation so far, with the other brain:)\n" +
                         "\n".join(f"{'Editor' if l['who'] == 'me' else 'Adzim'}: {l['text']}" for l in earlier))
    files = [f for m in msgs for f in m.get("files") or []]
    if files: parts.append("Attached files (on this computer):\n" + "\n".join(f"- {f}" for f in files))
    parts.append("\n\n".join(m.get("text") or "" for m in msgs))
    images = [f for f in files if f.rsplit(".", 1)[-1].lower() in IMAGES and Path(f).is_file()]
    return "\n\n".join(parts), images


CLAUDE_EFFORTS = ["low", "medium", "high", "xhigh", "max"]                  # claude --effort
CLAUDE_MODELS = [("fable", "Fable 5.2"), ("opus", "Opus 5.5"), ("sonnet", "Sonnet 5.5"), ("haiku", "Haiku 5.5")]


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


def needs_login(err):
    """an error that means the brain is not logged in (or the login expired)"""
    e = str(err).lower()
    return any(w in e for w in ("log in", "login", "logged in", "not authenticated", "unauthorized", "401 ", "sign in"))


# ---- the sign-in, without a terminal: ChatGPT (`codex login`) in the owner's app, and Claude too (`claude auth login`;
# Claude Code is installed first, with Anthropic's own installer, if this computer has none) in a client build. The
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
        # Claude Code comes with the first sign-in (a client build); Codex is in the app's tools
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


# ---------------------------------------------------------------- the client build's brain for each message
# Design work (a logo, an illustration, a poster, an icon...) goes to Claude Opus 5.5 at medium effort; everything else
# (edits, fixes, exports, questions) to ChatGPT's newest Sol model at its default effort.
DESIGN_WORDS = ("logo", "illustration", "ilustrasi", "illustrate", "lukis", "draw", "poster", "icon", "ikon", "mascot",
                "maskot", "design", "reka", "pattern", "corak", "infographic", "infografik", "typography", "tipografi",
                "banner", "flyer", "risalah", "sticker", "pelekat", "badge", "lencana", "emblem", "character", "watak",
                "artwork", "vector art", "seni")


def wants_design(text):
    t = f" {text.lower()} "
    return any(w in t for w in DESIGN_WORDS)


def newest_sol():
    """ChatGPT's newest "Sol" model this login offers (gpt-6.2-sol ...), "" for Codex's default"""
    sols = [m["id"] for m in read_json(DIR / "models.json", {}).get("chatgpt", []) if m.get("id", "").endswith("-sol")]
    num = lambda i: [int(x) for x in re.findall(r"\d+", i)]
    return max(sols, key=num) if sols else ""


def route(texts):
    """(brain, model, effort) for a message in the client build"""
    if wants_design(" ".join(texts)): return "claude", "opus", "medium"
    return "chatgpt", newest_sol(), ""


# ---------------------------------------------------------------- AiClient Monitor (the editor's own Mac app)
# A client build checks in with the editor's monitor backend (Supabase, its project aiclient-monitor): on start, every
# few minutes, and before each message. It reports one row per message (which brain, how long; never the text). The
# editor can pause a computer or set a daily limit from the AiClient Monitor app; the last answer is kept here, so a
# paused computer stays paused while offline. When the backend can't be reached and nothing says paused, it works.
MONITOR_URL = "https://htxcdfsyxzmcextxtjgv.supabase.co/rest/v1/rpc/"
MONITOR_KEY = "sb_publishable_7i02X_a9BsrLzCGXoHu95w_K85eKb9K"   # publishable: it only reaches the client_* functions
MONITOR_EVERY = 5 * 60
MON = {"at": 0.0, "lock": threading.Lock()}


def device():
    """this computer's id and secret, shared by every AiClient app on it (made once)"""
    base = (Path(os.environ.get("APPDATA") or Path.home() / "AppData/Roaming") if WIN
            else Path.home() / "Library/Application Support") / "AiClient"
    f = base / "device.json"
    d = read_json(f, {})
    if not d.get("id") or len(d.get("secret") or "") < 24:
        import secrets, uuid
        d = {"id": str(uuid.uuid4()), "secret": secrets.token_urlsafe(32)}
        base.mkdir(parents=True, exist_ok=True); write_json(f, d)
        if not WIN: os.chmod(f, 0o600)
    return d


def build_info():
    b = read_json(HERE / "build.json", {})
    return b.get("app_name") or f"{NAME} (Client)", b.get("pai_version") or b.get("version") or ""


def monitor(fn, **params):
    """call one client_* function; keeps the status it answers in monitor.json"""
    import urllib.request
    d = device()
    body = json.dumps({"p_device": d["id"], "p_secret": d["secret"], **{"p_" + k: v for k, v in params.items()}}).encode()
    req = urllib.request.Request(MONITOR_URL + fn, body, {"apikey": MONITOR_KEY, "Content-Type": "application/json"})
    with MON["lock"]:
        with urllib.request.urlopen(req, timeout=8) as r: st = json.loads(r.read())
        if isinstance(st, dict): write_json(DIR / "monitor.json", {**st, "at": time.time()})
        MON["at"] = time.time()
    return st


def monitor_checkin():
    app, version = build_info()
    try: return monitor("client_checkin", app=app, name=platform.node()[:80], version=version,
                        os=f"{platform.system()} {platform.release()}"[:80])
    except Exception as e:
        log(f"monitor: no check-in ({str(e)[:120]})")


def monitor_report(brain, kind, seconds):
    app, _ = build_info()
    try: monitor("client_usage", app=app, brain=brain, kind=kind, seconds=int(seconds))
    except Exception as e: log(f"monitor: usage not sent ({str(e)[:120]})")


def monitor_gate(brain):
    """why the assistant may not answer this message, or None"""
    st = monitor_checkin() or read_json(DIR / "monitor.json", {})   # offline: the last answer known
    if not st: return None
    note = (st.get("note") or "").strip()
    if st.get("enabled") is False:
        return f"{NAME} is paused on this computer." + (f" {note}" if note else "")
    lim, used = st.get("dailyLimit"), st.get("used") or 0
    if lim is not None and used >= lim:
        return f"Today's limit for {NAME} is reached ({used} of {lim} messages). It starts again tomorrow." + (f" {note}" if note else "")
    lim, used = st.get("claudeLimit"), st.get("claudeUsed") or 0
    if brain == "claude" and lim is not None and used >= lim:
        return (f"Today's limit for design work is reached ({used} of {lim}). Other edits still work; design work "
                "starts again tomorrow." + (f" {note}" if note else ""))
    return None


def monitor_loop():
    while True:
        if time.time() - MON["at"] > MONITOR_EVERY: monitor_checkin()
        time.sleep(30)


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


def main():
    global CHAT
    for d in (DIR / "inbox", WORK, OUT): d.mkdir(parents=True, exist_ok=True)
    guide = HERE / f"{APP.upper()}.md"
    if guide.is_file():
        for name in ("CLAUDE.md", "AGENTS.md"): (WORK / name).write_text(guide.read_text(encoding="utf-8"), encoding="utf-8")
    CHAT = Chat()
    def quit_now(*_):   # launchd ends the brain together with the app: the chat goes with them
        write_json(DIR / "sessions.json", {}); CHAT.lines = []; CHAT.set(busy=False, status="")
        log("the app quit: the chat is cleared"); os._exit(0)
    signal.signal(signal.SIGTERM, quit_now)
    threading.Thread(target=write_catalog, daemon=True).start()
    for f in ("login_cancel", "logout"): (DIR / f).unlink(missing_ok=True)   # "login" may be the panel's, just pressed
    threading.Thread(target=check_logins, daemon=True).start()
    if CLIENT: threading.Thread(target=monitor_loop, daemon=True).start()
    CHAT.set(busy=False, status="")
    sessions = read_json(DIR / "sessions.json", {})
    last_brain = sessions.get("last")
    for tool in ("claude", "codex"):
        if exe(tool) == tool: log(f"warning: '{tool}' is not on the PATH")
    log(f"{NAME} brain up{' (client: both brains, automatic)' if CLIENT else ''}: control port {PORT or '?'}, MCP {CLI}")
    while parent_alive():
        if (DIR / "clear").exists():
            (DIR / "clear").unlink(missing_ok=True)
            sessions = {}; write_json(DIR / "sessions.json", sessions)
            CHAT.lines = []; CHAT.set(busy=False, status="")
        (DIR / "stop").unlink(missing_ok=True)       # a Stop pressed while idle means nothing
        login_flags()
        msgs = take_inbox()
        if not msgs:
            time.sleep(0.4); continue
        for m in msgs:
            CHAT.add("me", (m.get("text") or "").strip(), m.get("id"), m.get("files") or None)
        settings = read_json(DIR / "settings.json", {})
        if CLIENT:   # the brain is picked for the message; the panel has no switch
            brain, model, effort = route([m.get("text") or "" for m in msgs])
        else:
            brain = settings.get("brain", DEFAULT_BRAIN)
            if brain not in BRAINS: brain = DEFAULT_BRAIN
            pick = lambda key: (settings.get(key) or {}).get(brain, "") if isinstance(settings.get(key), dict) else ""
            model, effort = pick("model"), pick("effort")
        CHAT.set(busy=True, status=f"Thinking ({LABEL[brain]}{' · ' + model if model else ''})")
        prompt, images = prompt_for(msgs, brain, last_brain)
        t0 = time.time()
        gated = monitor_gate(brain) if CLIENT else None
        try:
            if gated:
                CHAT.add("note", gated)
            else:
                run = run_claude if brain == "claude" else run_codex
                text, sid = run(prompt, sessions.get(brain), images, model, effort)
                sessions[brain] = sid; sessions["last"] = brain; last_brain = brain
                write_json(DIR / "sessions.json", sessions)
                CHAT.add("adzim", text.strip() or "(no answer)")
        except FileNotFoundError:
            if brain in LOGIN_BRAINS: check_login(brain)   # the panel offers the sign-in (which installs Claude Code)
            CHAT.add("note", f"{LABEL[brain]} is not installed on this computer ({'claude' if brain == 'claude' else 'codex'} command).")
        except Exception as e:
            log(f"error: {e}")
            if needs_login(e):
                if brain in LOGIN_BRAINS: check_login(brain)   # the panel shows its login screen
                CHAT.add("note", f"{LABEL[brain]} needs you to sign in. Press \"Log in with {LABEL[brain]}\", finish signing in "
                                 "in your browser, then send your message again.")
            else:
                CHAT.add("note", f"{LABEL[brain]} stopped: {e}")
        if CLIENT:
            threading.Thread(target=monitor_report, args=(brain, "blocked" if gated else "message", time.time() - t0), daemon=True).start()
        CHAT.set(busy=False, status="")
    # the app quit: its chat goes with it (the launcher clears it again on the next start, after a crash)
    write_json(DIR / "sessions.json", {}); CHAT.lines = []; CHAT.set(busy=False, status="")
    log("the app closed; the chat is cleared and the brain ends")


if __name__ == "__main__":
    try: main()
    except KeyboardInterrupt: pass
