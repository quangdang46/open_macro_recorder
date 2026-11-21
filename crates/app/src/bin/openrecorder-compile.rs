//! `openrecorder-compile` — compile a `.mcr` into a standalone exe
//! (internal notes.md E5). Port of the `CompileMacro.cs` CLI surface:
//!
//! ```text
//! openrecorder-compile <input.mcr> -o <output.exe>
//!     [--runner <path/to/openrecorder-run>]
//!     [--abortkey <vk|name>] [--abortkeymod <0-15>]
//!     [--pausekey <vk|name>] [--pausekeymod <0-15>]
//!     [--hideplaybox] [--blockinput]
//! ```
//!
//! Key arguments accept a Windows VK code or a key name understood by
//! `vk_by_key_name` (e.g. `--abortkey Q --abortkeymod 2`). Numeric VK
//! codes must fit the `u16` range the backends consume (`vk as u16`
//! truncates in the SendInput/hotkey paths); negative values are legal
//! — the engine's `vk <= 0` guard skips registration, failing closed.
//! Long options also accept the `--name=value` form.
//! Defaults come from `CompiledExeSettings::default()` (Q+Ctrl abort,
//! P+Ctrl pause).

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use openrecorder_app as app;
use openrecorder_engine as eng;

struct Args {
    input: PathBuf,
    output: Option<PathBuf>,
    runner: Option<PathBuf>,
    settings: eng::CompiledExeSettings,
}

const USAGE: &str = "usage: openrecorder-compile <input.mcr> -o <output.exe> \
     [--runner <path>] [--abortkey <vk|name>] [--abortkeymod <n>] \
     [--pausekey <vk|name>] [--pausekeymod <n>] [--hideplaybox] [--blockinput]\n\
     (long options also accept --name=value; VK codes must be within -65535..=65535)";

fn parse_key(value: &str) -> Result<i32> {
    let vk = if let Ok(vk) = value.parse::<i32>() {
        vk
    } else {
        let vk = eng::vk_by_key_name(value);
        if vk != 0 {
            vk
        } else {
            bail!("unrecognised key `{value}` — pass a VK code or a key name")
        }
    };
    // The original stores whatever `(Keys)` int it is given verbatim in
    // the compiled-exe trailer, but the runner's backends consume VK
    // codes as `u16` (`vk as u16` truncates in the SendInput and hotkey
    // paths) — an out-of-range value would silently wrap onto a
    // different key. Reject it here instead. Negatives stay legal:
    // `PlaybackEngine` skips `vk <= 0` registration, so `-1` fails
    // closed rather than wrapping.
    if !(-0xFFFF..=0xFFFF).contains(&vk) {
        bail!("VK code {vk} out of range — expected -65535..=65535");
    }
    Ok(vk)
}

fn parse_mod(value: &str) -> Result<i32> {
    let v: i32 = value
        .parse()
        .with_context(|| format!("--*mod expects a HotkeyModifiers bitmask 0-15, got `{value}`"))?;
    if !(0..=15).contains(&v) {
        bail!("--*mod expects a HotkeyModifiers bitmask 0-15, got {v}");
    }
    Ok(v)
}

fn parse_args() -> Result<Args> {
    let mut args = Args {
        input: PathBuf::new(),
        output: None,
        runner: None,
        // The original embeds the LIVE Settings hotkeys/flags
        // (`MainForm.CompileToEXE` reads `Settings.AbortPlayKey` etc.), so
        // seed from the user's settings.json rather than bare defaults —
        // explicit --* flags still override below.
        settings: eng::CompiledExeSettings::from(&eng::load_settings()),
    };
    let argv: Vec<String> = openrecorder_app::cli::env_args_lossy().skip(1).collect();
    // `--` ends option scanning (dash-leading input paths).
    let (argv, tail_positional) = match argv.iter().position(|a| a == "--") {
        Some(i) => (argv[..i].to_vec(), argv[i + 1..].to_vec()),
        None => (argv, Vec::new()),
    };
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    // Option values must not swallow a following flag (`-o --runner x`
    // used to treat `--runner` as the output path). `inline_val`
    // carries a `--name=value` tail (split on the FIRST '=' so values
    // containing '=' survive); the `numeric` arm additionally accepts a
    // dash-leading next arg that parses as an integer, so
    // `--abortkey -1` works while `--abortkey --runner` still errors
    // instead of eating the flag.
    macro_rules! opt_value {
        ($inline:expr, $flag:literal) => {{
            match $inline {
                Some(v) => v.to_string(),
                None => {
                    i += 1;
                    match argv.get(i) {
                        Some(v) if !v.starts_with('-') => v.clone(),
                        _ => bail!("{} requires a value\n{USAGE}", $flag),
                    }
                }
            }
        }};
        ($inline:expr, $flag:literal, numeric) => {{
            match $inline {
                Some(v) => v.to_string(),
                None => {
                    i += 1;
                    match argv.get(i) {
                        Some(v) if !v.starts_with('-') || v.parse::<i32>().is_ok() => v.clone(),
                        _ => bail!("{} requires a value\n{USAGE}", $flag),
                    }
                }
            }
        }};
    }
    while i < argv.len() {
        let arg = argv[i].as_str();
        // `--name=value` — only long options split on '='; `-o=x` stays
        // an unknown option.
        let (name, inline_val) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (arg, None),
        };
        match name {
            "-o" | "--output" => {
                args.output = Some(PathBuf::from(opt_value!(inline_val, "-o")));
            }
            "--runner" => {
                args.runner = Some(PathBuf::from(opt_value!(inline_val, "--runner")));
            }
            "--abortkey" => {
                args.settings.abort_play_key =
                    parse_key(&opt_value!(inline_val, "--abortkey", numeric))?;
            }
            "--abortkeymod" => {
                args.settings.abort_play_key_mod = eng::HotkeyModifiers(parse_mod(&opt_value!(
                    inline_val,
                    "--abortkeymod",
                    numeric
                ))?);
            }
            "--pausekey" => {
                args.settings.pause_play_key =
                    parse_key(&opt_value!(inline_val, "--pausekey", numeric))?;
            }
            "--pausekeymod" => {
                args.settings.pause_play_key_mod = eng::HotkeyModifiers(parse_mod(&opt_value!(
                    inline_val,
                    "--pausekeymod",
                    numeric
                ))?);
            }
            "--hideplaybox" | "--blockinput" | "-h" | "--help" if inline_val.is_some() => {
                bail!("unknown option `{arg}`\n{USAGE}");
            }
            "--hideplaybox" => args.settings.hide_play_wnd = true,
            "--blockinput" => args.settings.block_input_on_playback = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            _ if name.starts_with('-') => bail!("unknown option `{arg}`\n{USAGE}"),
            _ => positional.push(arg.to_string()),
        }
        i += 1;
    }
    positional.extend(tail_positional);
    if positional.len() != 1 {
        bail!("{USAGE}");
    }
    args.input = PathBuf::from(&positional[0]);
    let output = args
        .output
        .clone()
        .context(format!("missing -o <output.exe>\n{USAGE}"))?;
    args.output = Some(output);
    Ok(args)
}

fn run() -> Result<()> {
    let args = parse_args()?;
    let input = args.input;
    let requested = args.output.clone().expect("checked in parse_args");
    // `saveFileDialog1.DefaultExt = "exe"` — the UI path appends `.exe`
    // to an extension-less name; the CLI matches it.
    let output = if requested.extension().is_none() {
        let mut name = requested
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new(""))
            .to_os_string();
        name.push(".exe");
        requested.with_file_name(name)
    } else {
        requested
    };
    app::ensure_output_differs(&input, &output)?;

    // `MainForm.CompileToEXE` shows the trial reminder BEFORE touching
    // the runner template (MainForm.cs:1144 precedes
    // `AssemblyDefinition.ReadAssembly` at :1164), so it appears even
    // when the template is missing. `compile_macro` is
    // read+parse+`compile_commands` — do the read/parse here so the
    // command count (and the reminder) are known up front.
    // `verifyResult != VerifyResult.OK` gates the 30-command cap — the
    // CLI reads the same persisted licence (`license.json` / HKCU
    // import) the UI uses.
    let record = eng::load_license();
    let licensed = eng::verify_credentials(&record.email, &record.code) == eng::VerifyResult::Ok;
    let text = eng::mcr::read_text_csharp(&input.to_string_lossy())
        .with_context(|| format!("cannot read {}", input.display()))?;
    let commands = eng::mcr::parse_commands(&text)
        .with_context(|| format!("cannot parse {}", input.display()))?;
    if !licensed && commands.len() > app::TRIAL_COMMAND_LIMIT {
        eprintln!("{}", app::TRIAL_LIMIT_MESSAGE);
    }

    let runner = match &args.runner {
        Some(p) => p.clone(),
        None => app::default_runner_template().context(
            "cannot find `openrecorder-run` next to this executable — \
             pass --runner <path> or build the workspace",
        )?,
    };
    // `-o` naming the runner template would overwrite it with
    // template+payload, corrupting every future compile (and making a
    // bare `openrecorder-run` self-play that macro). `paths_same`
    // normalizes `.`/`..` spellings so `subdir/../openrecorder-run`
    // can't bypass the check for a not-yet-existing output.
    if app::paths_same(&output, &runner) {
        bail!("output path is the runner template: {}", output.display());
    }

    let report = app::compile_commands(&commands, &output, &runner, &args.settings, licensed)?;
    println!(
        "Build successful: {} command(s) compiled to {}",
        report.compiled_commands,
        output.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("openrecorder-compile: {e:#}");
            ExitCode::FAILURE
        }
    }
}
