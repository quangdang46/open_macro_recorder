//! Process enumeration for the Windows backend — port of
//! `Host.ProcessExists` (`IfProcessExistsCommand.FindProcessByName`):
//! strip a trailing ".exe", exact `ProcessName` match first, then a scan of
//! all processes with regex or `Ext.Like` wildcard matching.
//!
//! Process names come from a Toolhelp32 snapshot (`PROCESSENTRY32W
//! .szExeFile` minus the ".exe" suffix) — the Windows equivalent of
//! `Process.ProcessName`.

use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_FILES};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

use crate::backends::process_match::{process_name_matches, process_name_matches_checked};
use crate::backends::windows_pure::strip_process_name_extension;

/// All process names (without the ".exe" extension), like
/// `Process.GetProcesses().Select(p => p.ProcessName)`.
///
/// RESIDUAL (needs Windows runtime verification): Toolhelp32 can report
/// an EMPTY `szExeFile` for synthesized system processes (System/Idle —
/// PID 0/4 on modern Windows), while .NET `Process.ProcessName`
/// synthesizes names ("System", "Idle") for them. Those entries are
/// dropped here by the `!base.is_empty()` filter, so
/// `WAIT FOR PROCESS "System"`/`IF PROCESS EXISTS "Idle"` may behave
/// differently than the C#. No special-casing was added — unverifiable
/// on macOS; see docs/internal notes.md.
pub(crate) fn process_names() -> Vec<String> {
    let mut names = Vec::new();
    // SAFETY: snapshot handle is closed on all paths below.
    unsafe {
        // C# `Process.GetProcesses()` has no try/catch in
        // `FindProcessByName` — a snapshot failure propagates as a
        // command error, not a silent "no processes".
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            .unwrap_or_else(|e| panic!("CreateToolhelp32Snapshot failed: {e:?}"));
        if snap.is_invalid() {
            panic!("CreateToolhelp32Snapshot returned an invalid handle.");
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // C# `Process.GetProcesses()` throws on ANY enumeration failure
        // (including Process32First) — only ERROR_NO_MORE_FILES ends the
        // scan cleanly. A transient snapshot error must surface as a
        // command error, not a silent partial/empty process list.
        if let Err(e) = Process32FirstW(snap, &mut entry) {
            panic!("Process32FirstW failed: {e:?}");
        }
        loop {
            // szExeFile is NUL-terminated UTF-16.
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
            // `Process.ProcessName` strips the last extension of any
            // kind, not just ".exe".
            let base = strip_process_name_extension(&exe);
            if !base.is_empty() {
                names.push(base.to_string());
            }
            match Process32NextW(snap, &mut entry) {
                Ok(()) => {}
                Err(e) if e.code() == windows::core::HRESULT::from_win32(ERROR_NO_MORE_FILES.0) => {
                    break
                }
                Err(e) => panic!("Process32NextW failed: {e:?}"),
            }
        }
        let _ = CloseHandle(snap);
    }
    names
}

/// `Host.ProcessExists` — the shared three-stage matcher in
/// `crate::backends::process_match` over the Toolhelp32 process names.
/// C# `IfProcessExistsCommand.FindProcessByName` strips a trailing `.exe`
/// ONCE up front and uses the stripped name for ALL THREE passes.
/// `PlatformHost::process_exists`.
pub fn process_exists(process_name: &str, treat_as_regex: bool) -> bool {
    process_name_matches(&process_names(), process_name, treat_as_regex)
}

/// `PlatformHost::process_exists_checked` — the non-panicking variant
/// for the edit dialog's Test button (`btnTest_Click` catch-all).
/// `process_names()` panics on Toolhelp32 failure (the C#
/// `Process.GetProcesses()` throw propagates); the checked variant must
/// honor the `Option` contract — panic -> `None`, same as the trait
/// default's `catch_unwind`.
pub fn process_exists_checked(process_name: &str, treat_as_regex: bool) -> Option<bool> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        process_name_matches_checked(&process_names(), process_name, treat_as_regex)
    }))
    .ok()
    .flatten()
}
