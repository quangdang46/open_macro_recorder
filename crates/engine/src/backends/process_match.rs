//! Shared `Host.ProcessExists` name matching — port of
//! `IfProcessExistsCommand.FindProcessByName`: strip ONE trailing ".exe",
//! exact process-name match first (case-insensitive), then a scan of all
//! process names with a case-sensitive regex or the `Ext.Like` wildcard.
//! Used by both the Windows and macOS backends so the three-stage
//! algorithm can't drift between platforms.

use regex::Regex;

use crate::backends::windows_pure::strip_exe_suffix;
use crate::command::like;

/// `Host.ProcessExists` core: exact match on the stripped name first, then
/// `Regex(processName)` (case-sensitive, like the C# `new Regex(name)`)
/// or `Like(processName)` over every process name. C#
/// `IfProcessExistsCommand.FindProcessByName` / `WindowsBackend.
/// ProcessExists` strip a trailing `.exe` ONLY for the exact-name pass
/// (`GetProcessesByName`/`comm.Equals`) — the regex and wildcard passes
/// use the RAW `processName`, so `foo.exe` stays a literal `.exe`
/// pattern there.
pub(crate) fn process_name_matches(
    names: &[String],
    process_name: &str,
    treat_as_regex: bool,
) -> bool {
    let stripped = strip_exe_suffix(process_name);
    if names.iter().any(|n| n.eq_ignore_ascii_case(stripped)) {
        return true;
    }
    if treat_as_regex {
        // C# `new Regex(processName)` — case-sensitive, unstripped;
        // invalid pattern -> the whole check fails (outer catch).
        let Ok(re) = Regex::new(process_name) else {
            return false;
        };
        names.iter().any(|n| re.is_match(n))
    } else {
        names.iter().any(|n| like(n, process_name))
    }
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
        // C# `new Regex(name)` has no IgnoreCase: "Notep." must NOT match
        // "notepad" but "notep." must.
        assert!(!process_name_matches(&names(), "Notep.", true));
        assert!(process_name_matches(&names(), "notep.", true));
        assert!(!process_name_matches(&names(), "([", true));
    }
}
