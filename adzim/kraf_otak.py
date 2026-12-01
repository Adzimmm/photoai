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
import json, os, signal, subprocess, sys, tempfile, threading, time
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
WORK = DIR / "work"
OUT = Path.home() / "Adzim" / NAME           # where finished files go
PORT = os.environ.get("ADZIM_CTL_PORT", "")
PPID = int(os.environ.get("ADZIM_PPID") or os.getppid())
TIMEOUT = 15 * 60
MAX_LINES = 200
CONTEXT_LINES = 10                           # chat lines handed to a brain the editor just switched to
LABEL = {"claude": "Claude", "chatgpt": "ChatGPT"}

A = APPS[APP]
CLI = os.environ.get("ADZIM_CLI") or str(MACOS / A["cli"])


def log(msg): print(time.strftime("%H:%M:%S"), msg, flush=True)


def read_json(path, default):
    try: return json.loads(Path(path).read_text())
    except (OSError, ValueError): return default


def write_json(path, value):
    tmp = Path(str(path) + ".tmp")
    tmp.write_text(json.dumps(value, ensure_ascii=False))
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
    args = ["claude", "-p", prompt, "--output-format", "stream-json", "--verbose",
            "--model", model or os.environ.get("ADZIM_CLAUDE_MODEL", "opus"), *(["--effort", effort] if effort else []),
            "--strict-mcp-config", "--mcp-config", json.dumps(mcp),
            "--allowedTools", f"mcp__{A['key']},Read,Glob,Grep,WebSearch,WebFetch",
            "--add-dir", str(Path.home()),
            "--settings", '{"disableAllHooks":true}', "--disable-slash-commands"]
    if session: args += ["--resume", session]
    env = {**os.environ, "MCP_TOOL_TIMEOUT": str(TIMEOUT * 1000)}
    p = subprocess.Popen(args, cwd=WORK, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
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
    cfg = ["-c", f'mcp_servers.{k}.command="{CLI}"',
           "-c", f'mcp_servers.{k}.args={json.dumps(A["args"](PORT))}',
           "-c", f'mcp_servers.{k}.default_tools_approval_mode="approve"',
           "-c", f'mcp_servers.{k}.tool_timeout_sec={TIMEOUT}',
           "-c", 'approval_policy="never"']
    if mcp_env():
        cfg += ["-c", f"mcp_servers.{k}.env={{ {', '.join(f'{n} = {json.dumps(v)}' for n, v in mcp_env().items())} }}"]
    if model or os.environ.get("ADZIM_CODEX_MODEL"): cfg += ["-m", model or os.environ["ADZIM_CODEX_MODEL"]]
    if effort: cfg += ["-c", f'model_reasoning_effort="{effort}"']
    pics = [a for i in images for a in ("-i", str(i))]
    base = ["codex", "exec", "--json", "--ignore-user-config", "--skip-git-repo-check", "-s", "read-only", "-C", str(WORK), "-o", out, *cfg, *pics]
    args = base + (["resume", thread, prompt] if thread else [prompt])
    p = subprocess.Popen(args, cwd=WORK, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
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
    try: text = Path(out).read_text().strip()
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
    if files: parts.append("Attached files (on this Mac):\n" + "\n".join(f"- {f}" for f in files))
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
        r = subprocess.run(["codex", "debug", "models"], capture_output=True, text=True, timeout=30)
        for m in json.loads(r.stdout or "{}").get("models", []):
            if m.get("visibility", "list") != "list": continue
            eff = [x["effort"] for x in m.get("supported_reasoning_levels", []) if x.get("effort") != "ultra"]
            cat["chatgpt"].append({"id": m["slug"], "label": m.get("display_name") or m["slug"], "efforts": eff})
    except Exception as e:
        log(f"codex models: {e}")
    write_json(DIR / "models.json", cat)


def take_inbox():
    msgs = []
    for f in sorted((DIR / "inbox").glob("*.json")):
        m = read_json(f, None)
        f.unlink(missing_ok=True)
        if m: msgs.append(m)
    return msgs


def parent_alive():
    try: os.kill(PPID, 0); return True
    except OSError: return False


def main():
    global CHAT
    for d in (DIR / "inbox", WORK, OUT): d.mkdir(parents=True, exist_ok=True)
    guide = HERE / f"{APP.upper()}.md"
    if guide.is_file():
        for name in ("CLAUDE.md", "AGENTS.md"): (WORK / name).write_text(guide.read_text())
    CHAT = Chat()
    def quit_now(*_):   # launchd ends the brain together with the app: the chat goes with them
        write_json(DIR / "sessions.json", {}); CHAT.lines = []; CHAT.set(busy=False, status="")
        log("the app quit: the chat is cleared"); os._exit(0)
    signal.signal(signal.SIGTERM, quit_now)
    threading.Thread(target=write_catalog, daemon=True).start()
    CHAT.set(busy=False, status="")
    sessions = read_json(DIR / "sessions.json", {})
    last_brain = sessions.get("last")
    log(f"{NAME} brain up: control port {PORT or '?'}, MCP {CLI}")
    while parent_alive():
        if (DIR / "clear").exists():
            (DIR / "clear").unlink(missing_ok=True)
            sessions = {}; write_json(DIR / "sessions.json", sessions)
            CHAT.lines = []; CHAT.set(busy=False, status="")
        (DIR / "stop").unlink(missing_ok=True)       # a Stop pressed while idle means nothing
        msgs = take_inbox()
        if not msgs:
            time.sleep(0.4); continue
        for m in msgs:
            CHAT.add("me", (m.get("text") or "").strip(), m.get("id"), m.get("files") or None)
        settings = read_json(DIR / "settings.json", {})
        brain = settings.get("brain", "claude")
        if brain not in LABEL: brain = "claude"
        pick = lambda key: (settings.get(key) or {}).get(brain, "") if isinstance(settings.get(key), dict) else ""
        model, effort = pick("model"), pick("effort")
        CHAT.set(busy=True, status=f"Thinking ({LABEL[brain]}{' · ' + model if model else ''})")
        prompt, images = prompt_for(msgs, brain, last_brain)
        try:
            run = run_claude if brain == "claude" else run_codex
            text, sid = run(prompt, sessions.get(brain), images, model, effort)
            sessions[brain] = sid; sessions["last"] = brain; last_brain = brain
            write_json(DIR / "sessions.json", sessions)
            CHAT.add("adzim", text.strip() or "(no answer)")
        except FileNotFoundError:
            CHAT.add("note", f"{LABEL[brain]} is not installed on this Mac ({'claude' if brain == 'claude' else 'codex'} command).")
        except Exception as e:
            log(f"error: {e}")
            CHAT.add("note", f"{LABEL[brain]} stopped: {e}")
        CHAT.set(busy=False, status="")
    # the app quit: its chat goes with it (the launcher clears it again on the next start, after a crash)
    write_json(DIR / "sessions.json", {}); CHAT.lines = []; CHAT.set(busy=False, status="")
    log("the app closed; the chat is cleared and the brain ends")


if __name__ == "__main__":
    try: main()
    except KeyboardInterrupt: pass
