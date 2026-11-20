//! `openrecorder-run` — the compiled-macro runner (MacroRunner/Program.cs
//! port) AND the template binary `openrecorder-compile` embeds into exes.
//!
//! ```text
//! openrecorder-run [file.mcrpack|file.exe|file.mcr]
//! ```
//!
//! With no argument the runner extracts the payload appended after
//! `PAYLOAD_MAGIC` in its own executable image (the compiled-exe layout).
//! A compiled exe ALWAYS plays its embedded payload and ignores argv —
//! the reference `extp_etl` `Main()` takes no args. The positional file
//! form is an `openrecorder-run`-template-only extension (that binary
//! has no embedded payload): it plays a compiled exe's payload, a
//! `.mcrpack`, or a plain `.mcr`.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use openrecorder_app as app;

const USAGE: &str = "usage: openrecorder-run [file.mcrpack|file.exe|file.mcr]";

fn payload_arg() -> Result<Option<(String, app::PayloadSource)>> {
    // `--` ends option scanning so dash-leading filenames work
    // (`openrecorder-run -- -odd.mcr`); the original runner ignores
    // argv entirely, so this only widens our file-arg extension.
    let argv: Vec<String> = openrecorder_app::cli::env_args_lossy().skip(1).collect();
    let dd = argv.iter().position(|a| a == "--");
    let positional: Vec<&String> = match dd {
        // `--` ends option scanning: everything after it is positional,
        // and non-flag args before it still count (`foo.mcr -- bar.mcr`
        // is two positionals -> usage error, not a silent drop).
        Some(i) => argv[..i]
            .iter()
            .filter(|a| !a.starts_with('-'))
            .chain(argv[i + 1..].iter())
            .collect(),
        None => argv.iter().filter(|a| !a.starts_with('-')).collect(),
    };
    let Some(path) = positional.first() else {
        return Ok(None);
    };
    if positional.len() > 1 {
        anyhow::bail!("{USAGE}");
    }
    app::read_payload_file(&PathBuf::from(path)).map(Some)
}

fn payload_self() -> Result<String> {
    let exe = std::env::current_exe().context("cannot locate own executable")?;
    let bytes = std::fs::read(&exe)
        .with_context(|| format!("cannot read own executable {}", exe.display()))?;
    match app::extract_embedded_payload(&bytes) {
        Some(payload) => Ok(openrecorder_engine::mcr::decode_csharp_bytes(payload)),
        None => anyhow::bail!("No embedded macro found."),
    }
}

fn run() -> Result<i32> {
    // Compiled macros inject input — macOS needs the same TCC grants as
    // the recorder (platform addition; prompts are async one-shots).
    #[cfg(target_os = "macos")]
    {
        use openrecorder_engine::backends::macos::permissions;
        permissions::request_accessibility();
        permissions::request_input_monitoring();
        permissions::request_screen_recording();
    }
    // The reference `extp_etl` runner's `Main()` takes no args and always
    // plays the embedded payload — so a COMPILED exe ignores argv even
    // when given a file (`compiled.exe other.mcr` still plays the
    // embedded macro). The positional file form is an extension for the
    // bare `openrecorder-run` template only, which has no payload.
    let self_err = match payload_self() {
        Ok(payload) => return Ok(app::play_payload(&payload)),
        Err(e) => e,
    };
    match payload_arg()? {
        Some((payload, source)) => Ok(app::play_payload_source(&payload, source)),
        None => {
            // Mirror MacroRunner's "No embedded macro found." -> exit 1.
            if self_err.to_string() == "No embedded macro found." {
                eprintln!("{self_err}");
                Ok(1)
            } else {
                Err(self_err)
            }
        }
    }
}

fn main() -> ExitCode {
    // `-h`/`--help` only applies when there is nothing to play: the
    // original `extp_etl` runner ignores argv entirely, so a compiled
    // exe invoked as `macro.exe --help` must still play its embedded
    // payload, and `runner file.mcr -h` plays the file.
    let args: Vec<String> = openrecorder_app::cli::env_args_lossy().skip(1).collect();
    let help = args.iter().any(|a| a == "-h" || a == "--help");
    let has_positional = args.iter().any(|a| !a.starts_with('-'));
    // Honour `-h` only when there is genuinely nothing to play: no
    // positional payload AND no embedded one. Any other self-read
    // failure falls through to run(), which reports the real error.
    if help
        && !has_positional
        && matches!(
            payload_self(),
            Err(ref e) if e.to_string() == "No embedded macro found."
        )
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    // Panic net: a backend/engine panic must not unwind out of `main`
    // with a bare abort — report it like the other binaries' catch-all.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(Ok(code)) => ExitCode::from(code as u8),
        Ok(Err(e)) => {
            eprintln!("openrecorder-run: {e:#}");
            ExitCode::FAILURE
        }
        Err(payload) => {
            let text = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            eprintln!("openrecorder-run: panic: {text}");
            ExitCode::FAILURE
        }
    }
}
