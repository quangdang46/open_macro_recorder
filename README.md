<p align="center">
  <img src="assets/readme/banner.svg" alt="OpenMacroRecorder — free, open-source macro recorder and desktop automation in Rust" width="100%">
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/Rust-stable-orange.svg" alt="Rust">
  <img src="https://img.shields.io/badge/UI-Slint-2379f4.svg" alt="Slint UI">
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg" alt="Windows, macOS, Linux">
  <a href="https://github.com/quangdang46/open-macro-recorder/stargazers"><img src="https://img.shields.io/github/stars/quangdang46/open-macro-recorder?style=social" alt="GitHub stars"></a>
</p>

# OpenMacroRecorder

**Free, open-source macro recorder and desktop automation tool, written in Rust.**

OpenMacroRecorder records your mouse and keyboard, lets you edit the recorded
steps in a visual command list, and plays them back reliably — the classic
macro-recorder workflow, rebuilt as a fast, cross-platform native app with
[Rust](https://www.rust-lang.org/) and [Slint](https://slint.dev/).

It is a clean-room, feature-compatibility reimplementation of the OpenMacroRecorder Macro
Recorder experience: the same `.mcr` macro format, the same 48 commands, the
same dialogs and hotkeys — so existing macros keep working, on Windows, macOS,
and Linux.

> **Status: active development.** The engine, playback, recording, and most
> features work today (900+ automated tests). The UI is feature-complete in
> code; final real-desktop verification on Windows/macOS is still in
> progress. See [Project status](#project-status) for an honest breakdown.

<p align="center">
  <img src="assets/readme/workflow.svg" alt="How it works: record mouse and keyboard, edit 48 commands, then play anywhere — hotkeys, scheduler, or a standalone compiled EXE" width="100%">
</p>

## Features

- **Record & play back** mouse moves, clicks, keystrokes, and delays with
  global hotkeys (record / play / pause / stop)
- **48 macro commands**, including:
  - Mouse & keyboard input, clipboard, and text typing
  - Loops, conditions (`IF` window / pixel / image / message), `GOTO`,
    subroutines, and variables
  - **Find image / find pixel** on screen (with a built-in WMF/EMF/EMF+
    metafile renderer for image matching)
  - Window management: activate, close, move, wait for window
  - File, registry, process, and system actions
  - `RUN CSHARP` scripts executed through an installed .NET runtime
  - .NET-flavoured regular expressions (lookaround, backreferences,
    balancing groups, conditionals, …)
- **Visual editor** — command list with drag-and-drop, per-command edit
  dialogs, indent guides, and a macro launcher with per-macro hotkeys
- **Compile macros to standalone EXE** files you can share and run anywhere
- **Scheduler** — run macros on a schedule (Windows Task Scheduler, macOS,
  and Linux crontab backends)
- **`.mcr` file compatibility** — open, edit, and save macros in the classic
  format, including file association and double-click playback
- **Cross-platform backends** — Windows (Win32 low-level hooks), macOS
  (event taps), and Linux/X11 (XInput2 recording, EWMH window control,
  screen capture); Wayland sessions are detected and reported honestly

## Why OpenMacroRecorder?

Most macro recorders are Windows-only, closed-source, or abandoned.
OpenMacroRecorder aims to be the open alternative:

| | OpenMacroRecorder |
|---|---|
| Price | Free, MIT-licensed |
| Platforms | Windows, macOS, Linux |
| Macro format | `.mcr` compatible |
| Compile to EXE | Yes |
| Image/pixel search | Yes |
| Source | 100% Rust, no Electron |

## Build from source

Requirements: a recent stable [Rust toolchain](https://rustup.rs/) and, for
the GUI, a machine with **more than 8 GB of RAM** (the Slint UI crate is
memory-hungry to compile).

```bash
git clone https://github.com/quangdang46/open-macro-recorder.git
cd open-macro-recorder

# Engine + CLI tools (lightweight)
cargo build --release -p openrecorder-engine -p openrecorder-app

# Full app including the GUI
cargo build --release --workspace
```

On Linux you also need the usual X11/Wayland development libraries
(`libxkbcommon-dev`, `libfontconfig-dev`, XCB/X11 dev packages, PipeWire dev
headers) — see `docs/` for platform notes.

Run the tests:

```bash
cargo test -p openrecorder-engine -p openrecorder-app
```

## Project layout

```
crates/
  engine/   Core: command model, .mcr parse/serialize, playback, recording,
            settings, platform backends, image/metafile matching
  ui/       Slint frontend: recorder, editor dialogs, launcher, play strip
  app/      CLI, .mcr association, scheduler, compile-to-EXE + runner
docs/       Compatibility notes, divergences, and verification reports
```

The engine is UI-independent and fully testable headlessly; the Slint UI is a
thin shell over it.

## Project status

Working today: recording/playback on Windows, macOS, and Linux/X11; all 48
commands; `.mcr` round-trip; compile-to-EXE; scheduler backends; launcher;
image/pixel search including WMF/EMF/EMF+ metafile rendering; .NET regex
compatibility; `RUN CSHARP` via `dotnet`.

Still in progress: final pixel-level UI verification and screenshots,
real-desktop smoke tests on Windows/macOS, native Wayland input/capture
(portal/libei), and metafile glyph-text rendering. Known differences from the
original are tracked openly in [`docs/internal notes.md`](docs/internal notes.md).

## Contributing

Issues and pull requests are welcome. Please keep changes focused, add tests
for engine behaviour, and check `docs/internal notes.md` before "fixing" a quirk
— some odd behaviours are deliberate compatibility with the original.

## License

[MIT](LICENSE) © OpenMacroRecorder contributors.

---

*OpenMacroRecorder is an independent open-source project and is not
affiliated with or endorsed by OpenMacroRecorder. "OpenMacroRecorder" is a trademark
of its respective owner; it is mentioned only to describe format
compatibility.*
