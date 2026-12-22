//! PhotoAI's launcher on Windows: what `adzim/app-launcher.zsh` does on the Mac.
//!
//! Installed as `<App>\PhotoAI.exe` beside the engine (`photocraft.exe`) and `adzim\` (the brain `kraf_otak.py` with
//! `agent_jobs.py`, its guide `FOTOKRAF.md`, `build.json`, `photocraft-cli.exe`). The tools (uv.exe, codex.exe) are in
//! `<App>\tools`, or in `<App>\..\tools` when AI Suite's apps share one folder. It:
//! 1. hands its files to the PhotoAI already open, if there is one, and ends (the engine passes them on);
//! 2. else starts the Agent's chat empty (in `%APPDATA%\PhotoAI\adzim`; the engine keeps its settings in
//!    `%APPDATA%\PhotoAI`, apart from an official PhotoCraft's);
//! 3. opens the engine's control channel with a fresh token (64 hex), which the Agent's MCP server uses;
//! 4. puts the tools first on PATH, starts the app and waits. The Agent panel starts the brain itself (through
//!    uv.exe) and writes its pid to `adzim\brain.pid`; when the app quits, that brain is ended too.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::{File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The editor's name for the app: its settings and finished-files folders.
const APP: &str = "PhotoAI";
/// The brain's and the panel's internal name for it (`APPS` in kraf_otak.py; the guide is `FOTOKRAF.md`).
const INTERNAL: &str = "FotoKraf";
const ENGINE: &str = "photocraft.exe";
const CLI: &str = "photocraft-cli.exe";
/// The control channel's port (FOTOKRAF_PORT overrides it, as on the Mac).
const PORT: u16 = 9888;

/// CREATE_NO_WINDOW: console programs (taskkill, tasklist, powershell) run without a window.
#[cfg(windows)]
fn no_window(c: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000)
}
#[cfg(not(windows))]
fn no_window(c: &mut Command) -> &mut Command {
    c
}

/// 64 hex digits from the OS's randomness (std's RandomState keys come from it).
fn token() -> String {
    (0..4)
        .map(|i| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(i);
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// A message box without any extra crate: PowerShell's.
fn alert(title: &str, text: &str) {
    let ps = format!(
        "Add-Type -AssemblyName PresentationFramework; [System.Windows.MessageBox]::Show('{}', '{}') | Out-Null",
        text.replace('\'', "''"),
        title.replace('\'', "''")
    );
    let _ = no_window(Command::new("powershell.exe").args(["-NoProfile", "-Command", &ps])).status();
}

fn log_file(p: &Path) -> Stdio {
    OpenOptions::new().create(true).append(true).open(p).map_or_else(|_| Stdio::null(), Stdio::from)
}

/// Ends this app's brain (the pid the panel wrote), with everything it started (uv → python → claude). Only when that
/// pid is still a uv or python process: a pid left from a crash may belong to something else by now.
fn end_brain(dir: &Path) {
    let pid_file = dir.join("brain.pid");
    let Some(pid) = std::fs::read_to_string(&pid_file).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) else {
        return;
    };
    let image = no_window(Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]).stdin(Stdio::null()).stderr(Stdio::null()))
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
        .unwrap_or_default();
    if image.contains("\"uv.exe\"") || image.contains("\"python") {
        let _ = no_window(Command::new("taskkill").args(["/F", "/T", "/PID", &pid]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).status();
    }
    let _ = std::fs::remove_file(pid_file);
}

/// The tools folder: the app's own when it holds uv.exe, else the one AI Suite's apps share.
fn tools_dir(here: &Path) -> PathBuf {
    let own = here.join("tools");
    match here.parent().map(|p| p.join("tools")) {
        Some(shared) if !own.join("uv.exe").is_file() => shared,
        _ => own,
    }
}

/// Whether another process holds the lock on `path` (no file: nobody does).
fn is_locked(path: &Path) -> bool {
    OpenOptions::new().read(true).write(true).open(path).is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
}

/// This launcher's place: `Some` = it opens PhotoAI (and holds the lock until it ends), `None` = a PhotoAI is open and
/// takes the files. `engine_lock` is the lock the running engine holds in its settings folder. When another launcher
/// is opening or closing PhotoAI just now (several files opened at once), waits for that first.
fn take_turn(engine_lock: &Path, own_lock: &Path) -> Option<File> {
    let until = Instant::now() + Duration::from_secs(20);
    let own = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(own_lock).ok();
    while Instant::now() < until {
        if is_locked(engine_lock) {
            return None;
        }
        match own.as_ref().map(File::try_lock) {
            Some(Ok(())) => return own,
            Some(Err(TryLockError::WouldBlock)) => std::thread::sleep(Duration::from_millis(100)),
            _ => break,
        }
    }
    None
}

/// The control channel's port: the usual one, or any free one when another program has it.
fn free_port() -> u16 {
    let usual = std::env::var("FOTOKRAF_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(PORT);
    let free = |p: u16| std::net::TcpListener::bind(("127.0.0.1", p)).and_then(|l| l.local_addr()).map(|a| a.port());
    free(usual).or_else(|_| free(0)).unwrap_or(usual)
}

fn main() {
    let exe = std::env::current_exe().unwrap_or_default();
    let here = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let engine = here.join(ENGINE);

    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| here.clone());
    let data = base.join(APP);
    let dir = data.join("adzim");
    let _ = std::fs::create_dir_all(dir.join("inbox"));
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| here.clone());
    let _ = std::fs::create_dir_all(home.join("Adzim").join(APP)); // where the Agent puts finished files

    // the tools first on PATH, for the app, the brain and everything they start
    let tools = tools_dir(&here);
    let path = std::env::join_paths(std::iter::once(tools.clone()).chain(std::env::var_os("PATH").iter().flat_map(std::env::split_paths)))
        .unwrap_or_default();
    let mut app_cmd = Command::new(&engine);
    app_cmd
        .env("PATH", &path)
        .env("ADZIM_DIR", &dir)
        .env("ADZIM_TOOLS", &tools)
        .env("ADZIM_APP", INTERNAL)
        .env("ADZIM_CLI", here.join("adzim").join(CLI))
        // set for an official PhotoCraft on this PC, these would have PhotoAI share its settings or its port
        .env_remove("PHOTOCRAFT_CONFIG_DIR")
        .env_remove("PHOTOCRAFT_CONTROL_PORT")
        .env_remove("PHOTOCRAFT_CONTROL_TOKEN_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null());

    let Some(_turn) = take_turn(&data.join("instance.lock"), &dir.join("launcher.lock")) else {
        // PhotoAI is open already: the engine hands the files over to its window
        if let Err(e) = app_cmd.args(std::env::args_os().skip(1)).stderr(Stdio::null()).spawn() {
            alert(APP, &format!("{APP} could not start: {e}\n{}", engine.display()));
        }
        return;
    };
    // a brain left from a crash, then a fresh start with an empty chat (the brain clears it when the app quits, too)
    end_brain(&dir);
    let _ = std::fs::write(dir.join("state.json"), r#"{"lines": [], "busy": false, "status": ""}"#);
    let _ = std::fs::write(dir.join("sessions.json"), "{}");
    for f in std::fs::read_dir(dir.join("inbox")).into_iter().flatten().flatten() {
        let _ = std::fs::remove_file(f.path());
    }
    for f in ["clear", "stop", "login", "login_cancel", "logout", "login.json"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let app_log = dir.join("app.log");
    if app_log.is_file() {
        let _ = std::fs::rename(&app_log, dir.join("app.prev.log"));
    }

    let port = free_port().to_string();
    let started = Instant::now();
    let status = app_cmd
        .args(["--control", &port])
        .arg("--automation-read-root")
        .arg(&home)
        .arg("--automation-write-root")
        .arg(&home)
        .args(std::env::args_os().skip(1))
        .env("ADZIM_CTL_PORT", &port)
        .env("PHOTOCRAFT_CONTROL_TOKEN", token())
        .stderr(log_file(&app_log))
        .spawn()
        .and_then(|mut c| c.wait());
    match &status {
        Err(e) => alert(APP, &format!("{APP} could not start: {e}\n{}", engine.display())),
        // with a control channel the engine only logs why its window could not open: say so here
        Ok(s) if !s.success() && started.elapsed() < Duration::from_secs(30) => {
            alert(APP, &format!("{APP} could not start ({s}). The reason is in\n{}", app_log.display()));
        }
        Ok(_) => {}
    }
    // the app is gone: its brain too (it also notices by itself, within a second)
    end_brain(&dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("photoai-launcher-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_apps_own_tools_win_over_the_shared_ones() {
        let suite = temp("tools");
        let app = suite.join(APP);
        std::fs::create_dir_all(app.join("tools")).unwrap();
        assert_eq!(tools_dir(&app), suite.join("tools"), "an own folder without uv.exe does not count");
        std::fs::write(app.join("tools").join("uv.exe"), "").unwrap();
        assert_eq!(tools_dir(&app), app.join("tools"));
        let _ = std::fs::remove_dir_all(suite);
    }

    #[test]
    fn a_launch_while_the_app_is_open_hands_over_its_files() {
        let d = temp("turn");
        let (engine, own) = (d.join("instance.lock"), d.join("launcher.lock"));
        let first = take_turn(&engine, &own);
        assert!(first.is_some(), "nothing is open: this launch opens the app");
        let running = File::create(&engine).unwrap();
        running.try_lock().unwrap();
        assert!(take_turn(&engine, &own).is_none());
        drop((running, first));
        assert!(take_turn(&engine, &own).is_some(), "the app has quit");
        let _ = std::fs::remove_dir_all(d);
    }
}
