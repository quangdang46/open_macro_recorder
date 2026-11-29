//! `.mcr` file association — port of `FileAssociate.CreateAssociation`
//! (`MacroRecorder/FileAssociate.cs`) invoked from `Program.Main` on every
//! first-instance start (Program.cs:51).
//!
//! C# writes, under `HKCU\Software\Classes`:
//!
//! - `.mcr` default value = `"OpenMacroRecorder"` (prog id)
//! - `OpenMacroRecorder\DefaultIcon` default = `<exe path>,0`
//! - `OpenMacroRecorder\shell\open\command` default = `<exe path> "%1"`
//!
//! internal notes.md E2: Windows gets the identical HKCU writes (interop with
//! an installed original is one-way but harmless — last writer wins, same
//! as running the original). macOS association requires a bundled `.app`
//! (`Info.plist` `CFBundleDocumentTypes` / LaunchServices
//! `LSSetDefaultRoleHandlerForContentType`) and is deferred to the
//! bundling bead — [`register_mcr_association`] is a documented no-op
//! there. Linux is unsupported (B1).

use std::io;
use std::path::Path;

/// Prog id / display name written as the `.mcr` default value — the C#
/// `"OpenMacroRecorder"` literal.
pub const MCR_PROG_ID: &str = "OpenMacroRecorder";
/// Extension registered by [`register_mcr_association`].
pub const MCR_EXTENSION: &str = ".mcr";

/// `std::env::current_exe()` on Windows can return a verbatim `\\?\`
/// path (long-path installs); C# `Assembly.GetExecutingAssembly().
/// Location` never does, so the prefix is stripped before the path is
/// formatted into registry values.
fn registry_exe_path(exe: &Path) -> String {
    let s = exe.display().to_string();
    s.strip_prefix("\\\\?\\").map(str::to_string).unwrap_or(s)
}

/// `DefaultIcon` value: `location + ",0"` — the exe path followed by the
/// icon index, verbatim C# (no quoting).
pub fn icon_value(exe: &Path) -> String {
    format!("{},0", registry_exe_path(exe))
}

/// `shell\open\command` value: `location + " \"%1\""` — verbatim C#,
/// including the *unquoted* exe path (a C# quirk: paths with spaces break
/// the association; preserved for fidelity).
pub fn open_command_value(exe: &Path) -> String {
    format!("{} \"%1\"", registry_exe_path(exe))
}

/// Register `.mcr` -> `exe`. On Windows this performs the same HKCU writes
/// as `FileAssociate.CreateAssociation`; on other platforms it is a no-op
/// (see module docs).
///
/// Errors are returned rather than swallowed so the caller can log them.
/// NOTE: unlike the C# path — where `RegistryKey.SetValue` failures throw
/// into `Program.Main`'s catch-all ExceptionForm — the port currently only
/// `eprintln!`s and continues (documented divergence, internal notes BE4).
pub fn register_mcr_association(exe: &Path) -> io::Result<()> {
    register_impl(exe)
}

#[cfg(windows)]
fn register_impl(exe: &Path) -> io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (classes, _) = hkcu.create_subkey("Software\\Classes")?;
    let (ext, _) = classes.create_subkey(MCR_EXTENSION)?;
    ext.set_value("", &MCR_PROG_ID)?;
    let (prog, _) = classes.create_subkey(MCR_PROG_ID)?;
    let (icon, _) = prog.create_subkey("DefaultIcon")?;
    icon.set_value("", &icon_value(exe))?;
    let (command, _) = prog.create_subkey("shell\\open\\command")?;
    command.set_value("", &open_command_value(exe))?;
    Ok(())
}

/// macOS/Linux: association is bundle-deferred (E2) — nothing to write.
#[cfg(not(windows))]
fn register_impl(_exe: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_values_match_csharp_format() {
        let exe = Path::new("C:\\Program Files\\OpenRecorder\\openrecorder.exe");
        assert_eq!(
            icon_value(exe),
            "C:\\Program Files\\OpenRecorder\\openrecorder.exe,0"
        );
        // C# `location + " \"%1\""` — exe path is NOT quoted (quirk kept).
        assert_eq!(
            open_command_value(exe),
            "C:\\Program Files\\OpenRecorder\\openrecorder.exe \"%1\""
        );
    }

    /// `std::env::current_exe()` on Windows can return a verbatim `\\?\`
    /// path; C# `Assembly.GetExecutingAssembly().Location` never does, so
    /// the port strips the prefix before writing registry values
    /// (internal notes AC17). NOTE: `\\?\UNC\server\share` also starts with
    /// the prefix and strips to `UNC\server\share` (not the canonical
    /// `\\server\share`) — acceptable because `current_exe` does not
    /// produce verbatim UNC paths for normal installs.
    #[test]
    fn registry_values_strip_verbatim_prefix() {
        let exe = Path::new("\\\\?\\C:\\Program Files\\OpenRecorder\\openrecorder.exe");
        assert_eq!(
            icon_value(exe),
            "C:\\Program Files\\OpenRecorder\\openrecorder.exe,0"
        );
        assert_eq!(
            open_command_value(exe),
            "C:\\Program Files\\OpenRecorder\\openrecorder.exe \"%1\""
        );
        // A path that merely CONTAINS `\\?\` is not stripped — only the
        // leading prefix is.
        let exe2 = Path::new("C:\\dir\\\\?\\file.exe");
        assert_eq!(icon_value(exe2), "C:\\dir\\\\?\\file.exe,0");
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_registration_is_noop() {
        assert!(register_mcr_association(Path::new("/usr/bin/openrecorder")).is_ok());
    }
}
