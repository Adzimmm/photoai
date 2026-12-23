# Installers for PhotoAI alone

These make an installer with only PhotoAI in it. AI Suite does not need them: it installs and updates PhotoAI itself. Use
them to give PhotoAI to somebody without AI Suite.

`app.conf` has PhotoAI's own settings. The other files are the same in all seven apps' repos: change one here, then copy
it to the others.

## Before you start (Windows and Mac)

Put the two repos side by side, with these names:

```
Developer\fotokraf-adzim
Developer\adzim-agent       the Agent's panel and brain
```

## Windows

You need: Rust (rustup, with Visual Studio Build Tools, "Desktop development with C++"), git, PowerShell 7,
Python, and Inno Setup 6 (`winget install JRSoftware.InnoSetup`).

In PowerShell 7, in the folder `fotokraf-adzim`:

```
pwsh adzim\installer\build-windows.ps1
```

The result: `dist\installer\PhotoAI-Setup-0.24.3.exe` (the number is PhotoAI's version).

| Add this | To |
|---|---|
| `-SkipBuild` | use the last build, without compiling |
| `-SkipBuild -Validate` | only check that everything is there; makes nothing |
| `-TestVariant` | make "PhotoAI Test", which installs beside the real app |

AI Suite's own build can make it too, from the app folder it has just built: `build-windows.ps1 -Apps PhotoAI -Installers`
in `filmcraft-adzim\adzim`.

The first time it downloads the tools the Agent uses (about 500 MB), unless `filmcraft-adzim` is beside this repo and
has them already.

What the installer does:

- It installs for one Windows account, without administrator rights, in `%LOCALAPPDATA%\Programs\PhotoAI`. That is not
  AI Suite's folder: neither one updates or removes the other.
- If the PC has PhotoAI from AI Suite, it says so and asks before it adds a second copy. The two use the same settings and
  chat, so do not open both at the same time. In a silent install (`/VERYSILENT`) it stops there, unless you add
  `/alongside=1`.
- Codex (for ChatGPT) and Python come with it. Claude Code does not: the first Claude sign-in in the Agent panel installs
  it.
- To update, run a newer installer. To remove it, use Windows' Settings, Apps. Projects, finished files and settings stay.
- Windows may say that the publisher is unknown: choose More info, then Run anyway.

## Mac

This part was written on Windows and has not run on a Mac yet. Please go through the checklist below the first time.

You need: a Mac with Apple silicon (M1 or later), Apple's Command Line Tools and Rust. In Terminal:

1. `xcode-select --install` (Command Line Tools: git, python3, codesign, lipo)
2. Install Rust from https://rustup.rs, then close Terminal and open it again.
3. Get the two repos, side by side:
   ```
   cd ~/Developer
   git -C fotokraf-adzim pull
   git -C adzim-agent pull
   ```
4. Make the installer (the first build takes long: it compiles everything):
   ```
   cd ~/Developer/fotokraf-adzim
   bash adzim/installer/build-mac.sh
   ```

The result: `dist/installer/PhotoAI-0.24.3-mac.dmg`. Open it and drag PhotoAI into Applications.

Beside it are two files for AI Suite on the Mac, not for people: `PhotoAI-<commit>-mac-arm64.zip`, the same app as a
package, and a `.json` with its entry for AI Suite's list (`suite-mac.json`). The script publishes nothing.

- `--skip-build` uses the last build.
- `--universal` makes one that also runs on Intel Macs (`...-mac-universal.dmg`). It compiles everything twice.

### The first start on another Mac

Without a paid Apple Developer account the app is signed "ad hoc", and macOS stops it the first time. The user opens it
once, clicks Done, then goes to System Settings, Privacy & Security, and clicks Open Anyway. On macOS 14 and older:
right-click the app and choose Open. The disk image has a short text that says this.

### With an Apple Developer account (optional)

Nothing is kept in the repo: the script reads two environment variables, and the password stays in the Mac's keychain.

1. In Xcode, Settings, Accounts, make a "Developer ID Application" certificate. `security find-identity -v -p codesigning`
   shows its name.
2. Keep the notary password in the keychain, once. It asks for your Apple ID, your team ID and an app-specific password:
   ```
   xcrun notarytool store-credentials adzim-notary
   ```
3. Then:
   ```
   export MACOS_SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)"
   export MACOS_NOTARY_PROFILE=adzim-notary
   bash adzim/installer/build-mac.sh --skip-build
   ```

### Checklist for the first time on a Mac

- [ ] `zsh -n adzim/make_app.sh` and `zsh -n adzim/app-launcher.zsh` print nothing.
- [ ] `build-mac.sh` ends with `Done:`.
- [ ] `dist/installer` has the .dmg, the .zip and the .json. The `built` time and `commit` in the .json are right.
- [ ] The .dmg opens and shows PhotoAI and Applications. Drag it, open it from Applications: the window and the icon are right.
- [ ] The Agent panel opens, answers one short message, and the timer and sound work.
- [ ] Quit PhotoAI and open it again: `ps ax | grep agent_boot` shows one brain for it, not two.
- [ ] Your old settings, chats and projects are still there.
- [ ] On another Mac (or another user account): the first start works as the text in the disk image says.
- [ ] With a Developer ID only: `spctl -a -vv /Applications/PhotoAI.app` says accepted, and recording sound and the Agent
      still work. PhotoAI's main program is a small zsh script that starts the app, and Apple's notary may want
      to say something about that.
