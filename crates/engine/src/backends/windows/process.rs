//! Process enumeration for the Windows backend — port of
//! `Host.ProcessExists` (`IfProcessExistsCommand.FindProcessByName`):
//! strip a trailing ".exe", exact `ProcessName` match first, then a scan of
//! all processes with regex or `Ext.Like` wildcard matching.
//!
//! Process names come from a Toolhelp32 snapshot (`PROCESSENTRY32W
//! .szExeFile` minus the ".exe" suffix) — the Windows equivalent of
//! `Process.ProcessName`.

use regex::Regex;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

use crate::backends::windows_pure::strip_exe_suffix;
use crate::command::like;

/// All process names (without the ".exe" extension), like
/// `Process.GetProcesses().Select(p => p.ProcessName)`.
pub(crate) fn process_names() -> Vec<String> {
    let mut names = Vec::new();
    // SAFETY: snapshot handle is closed on all paths below.
    unsafe {
        let snap = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(h) => h,
            Err(_) => return names,
        };
        if snap.is_invalid() {
            return names;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                // szExeFile is NUL-terminated UTF-16.
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let base = strip_exe_suffix(&exe);
                if !base.is_empty() {
                    names.push(base.to_string());
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    names
}

/// `Host.ProcessExists` — exact match on the stripped name first, then
/// `Regex(processName)` (case-sensitive, like the C# `new Regex(name)`)
/// or `Like(processName)` over every process name. `processName` itself is
/// matched raw for the regex/Like passes, matching the C# which passes the
/// original (unstripped) argument there.
fn process_name_matches(names: &[String], process_name: &str, treat_as_regex: bool) -> bool {
    let stripped = strip_exe_suffix(process_name);
    if names.iter().any(|n| n.eq_ignore_ascii_case(stripped)) {
        return true;
    }
    if treat_as_regex {
        // C# `new Regex(processName)` — case-sensitive; invalid pattern ->
        // the whole check fails (outer catch).
        let Ok(re) = Regex::new(process_name) else {
            return false;
        };
        names.iter().any(|n| re.is_match(n))
    } else {
        names.iter().any(|n| like(n, process_name))
    }
}

/// `PlatformHost::process_exists`.
pub fn process_exists(process_name: &str, treat_as_regex: bool) -> bool {
    process_name_matches(&process_names(), process_name, treat_as_regex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        vec!["notepad".into(), "chrome".into(), "Code".into()]
    }

    #[test]
    fn exact_match_case_insensitive() {
        assert!(process_name_matches(&names(), "Notepad", false));
        assert!(process_name_matches(&names(), "NOTEPAD.EXE", false));
        assert!(!process_name_matches(&names(), "firefox", false));
    }

    #[test]
    fn wildcard_like() {
        assert!(process_name_matches(&names(), "*chrom*", false));
        assert!(process_name_matches(&names(), "co?e", false));
        assert!(!process_name_matches(&names(), "co?d", false));
    }

    #[test]
    fn regex_is_case_sensitive_like_csharp() {
        assert!(process_name_matches(&names(), "Notep.", true));
        assert!(!process_name_matches(&names(), "notep.", true));
        assert!(!process_name_matches(&names(), "([", true));
    }
}
