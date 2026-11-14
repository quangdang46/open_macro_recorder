//! Licensing stub — internal notes.md A2. Ports the C# `KeyGenStub.cs`
//! surface (`LicenseChecker`) plus the licensing-driven seams of
//! `MainForm.cs` / `TrialForm.cs` / `Updater.cs` / `AboutForm.cs` /
//! `UpdateFailForm.cs`.
//!
//! Under the stub there is never a registered license:
//!
//! - `VerifySerialNumber()` -> `NotRegistered`, `Register()` -> `Invalid`,
//!   `GetTrialDaysLeft(40)` -> 40, `GetSerialExpirationDate()` ->
//!   `DateTime.MaxValue` (so the serial is never "expired").
//! - The Help > Register... menu item is therefore always visible
//!   (`_miRegister.Visible = VerifySerialNumber() != OK`).
//! - The window title suffix is always `" (UNLICENSED)"`.
//! - About always shows `UNREGISTERED`.
//! - No real license validation and **no updater network calls at all**
//!   (the original's plaintext-HTTP `getversion.ashx` channel is dropped —
//!   a security improvement, not a regression).
//!
//! Title nuance (C# `MainForm`): `_titleSuffix` is appended to `Text`
//! **once** during `Load` (`Text += _titleSuffix`); every later
//! `UpdateTitle()` writes `_titleBase` *without* the suffix, so the
//! suffix only survives on the initial title. The Slint
//! `main_window.slint` `title` property instead renders
//! `base + title-suffix` permanently — an accepted cosmetic divergence
//! already baked into the committed `.slint`; [`LicenseState::window_title`]
//! documents both forms.
//!
//! TrialForm register feedback: `btnRegister_Click` only reacts when
//! `Register()` returns `Expired` (shows the "Serial expired" upgrade
//! MessageBox, Yes -> upgrade URL). Under the stub the result is always
//! `Invalid`, so clicking Register is a **silent no-op** — the dialog
//! just stays open. See [`trial_register_feedback`].
//!
//! Everything here is data-level and headless-testable; the Slint
//! wrappers (`load_trial_form`, `apply_update_progress_status`,
//! `apply_update_fail_to_form`, ...) live in `dialogs_misc.rs` and are
//! reused, not duplicated.

use openrecorder_engine::settings::Settings;

use crate::dialogs_misc::{
    about_description_text, license_register, license_verify_serial, register_trial_view,
    trial_view, LicenseVerify, TrialView, TRIAL_LENGTH_DAYS,
};

// ===========================================================================
// LicenseState — the `LicenseChecker` stub as app state
// ===========================================================================

/// Licensing state. `registered` is always `false` — there is exactly one
/// construction path ([`LicenseState::stub`]) because the KeyGen stub can
/// never produce `VerifyResult.OK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LicenseState {
    registered: bool,
}

impl LicenseState {
    /// The only state the stub can be in (internal notes.md A2).
    pub const STUB: Self = Self { registered: false };

    /// Convenience constructor — identical to [`LicenseState::STUB`].
    pub fn stub() -> Self {
        Self::STUB
    }

    /// `VerifySerialNumber() == VerifyResult.OK` — always `false`.
    pub fn registered(&self) -> bool {
        self.registered
    }

    /// `licenseChecker.UserName` when registered — `None` under the stub
    /// (`UserName` is `string.Empty` anyway).
    pub fn registered_user(&self) -> Option<&'static str> {
        None
    }

    /// `AppState::is_licensed` / `main_window.slint` `is-licensed` —
    /// drives the inverse of the Register menu visibility.
    pub fn is_licensed(&self) -> bool {
        self.registered
    }

    /// `_titleSuffix`: `" (licensed to {user})"` when registered, else
    /// `" (UNLICENSED)"` — always the latter under the stub.
    pub fn title_suffix(&self) -> String {
        title_suffix_for(self.registered_user())
    }

    /// C# `UpdateTitle` base (`_titleBase`) — the title *without* the
    /// license suffix. `file_path == None` + untouched -> `"Macro Recorder"`;
    /// `None` + touched -> `"OpenMacroRecorder - Untitled"`; a path ->
    /// `"OpenMacroRecorder - {path}"`.
    pub fn title_base(&self, file_path: Option<&str>, document_touched: bool) -> String {
        match file_path {
            Some(path) if !path.is_empty() => format!("OpenMacroRecorder - {path}"),
            _ if document_touched => "OpenMacroRecorder - Untitled".to_string(),
            _ => "Macro Recorder".to_string(),
        }
    }

    /// Title right after `Load` (`UpdateTitle()` + `Text += _titleSuffix`)
    /// and what `main_window.slint` renders permanently: base + suffix.
    pub fn window_title(&self, file_path: Option<&str>, document_touched: bool) -> String {
        format!(
            "{}{}",
            self.title_base(file_path, document_touched),
            self.title_suffix()
        )
    }

    /// `_miRegister.Visible = VerifySerialNumber() != VerifyResult.OK` —
    /// always `true` under the stub.
    pub fn register_menu_visible(&self) -> bool {
        self.verify_serial() != LicenseVerify::Ok
    }

    /// `AboutForm` ctor `lblDescription` — `"Registered to: \n{user}"` or
    /// `"UNREGISTERED"` (delegates to the `dialogs_misc` port).
    pub fn about_description(&self) -> String {
        about_description_text(self.registered_user())
    }

    /// `LicenseChecker.VerifySerialNumber()` — always `NotRegistered`.
    pub fn verify_serial(&self) -> LicenseVerify {
        license_verify_serial(None)
    }

    /// `LicenseChecker.Register(user, serial)` — always `Invalid`.
    pub fn register(&self, username: &str, serial: &str) -> LicenseVerify {
        license_register(username, serial)
    }

    /// `GetTrialDaysLeft(40)` — always the full trial length.
    pub fn trial_days_left(&self) -> i32 {
        TRIAL_LENGTH_DAYS
    }

    /// `GetSerialExpirationDate() < DateTime.Now` — `MaxValue` is never
    /// before now, so always `false` (the `Updater` UpdateFailForm branch
    /// and the TrialForm serial-expired branch are dead code under the stub).
    pub fn serial_expired(&self) -> bool {
        false
    }

    /// Plain `new TrialForm()` ctor view — the "N trial days left"
    /// caption with Evaluate enabled.
    pub fn trial_view(&self) -> TrialView {
        trial_view(
            self.trial_days_left(),
            self.verify_serial() == LicenseVerify::Expired,
        )
    }

    /// Help > Register... path: `new TrialForm()` + `DisableEvaluateBtn()`.
    pub fn register_view(&self) -> TrialView {
        register_trial_view()
    }
}

/// `_titleSuffix` computation shared by [`LicenseState::title_suffix`] and
/// tests: `Some(user)` -> `" (licensed to {user})"`, `None` ->
/// `" (UNLICENSED)"`.
pub fn title_suffix_for(registered_user: Option<&str>) -> String {
    match registered_user {
        Some(user) => format!(" (licensed to {user})"),
        None => " (UNLICENSED)".to_string(),
    }
}

// ===========================================================================
// Help > Register... -> TrialForm
// ===========================================================================

/// `MainForm.ShowRegister`: `new TrialForm()` then `DisableEvaluateBtn()`,
/// shown modally. Returns the view-state for `load_trial_form`; the shell
/// instantiates `TrialForm`, wires `ok()`/close and calls `.show()`.
pub fn register_requested(license: &LicenseState) -> TrialView {
    license.register_view()
}

/// `TrialForm.btnRegister_Click` upgrade prompt — only reachable when
/// `Register()` returns `Expired` (never under the stub). Carries the
/// verbatim MessageBox text; `Yes` opens [`TRIAL_UPGRADE_URL`].
pub const TRIAL_SERIAL_EXPIRED_MESSAGE: &str = "Gosh, sorry, your serial number is not valid for this version. Would you like to purchase an upgrade? It's only half the price for you.";
pub const TRIAL_SERIAL_EXPIRED_TITLE: &str = "Serial expired";

/// What the shell should do after `btnRegister_Click`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialRegisterFeedback {
    /// `Register() == Expired` and the user clicked Yes on the
    /// "Serial expired" MessageBox -> open the upgrade URL.
    OpenUpgradeUrl,
    /// `Register() == Expired` but the user declined (or any other
    /// non-Expired result, including the stub's `Invalid`): C# shows
    /// nothing — silent no-op, dialog stays open.
    Silent,
}

/// `btnRegister_Click`: `Register(...) == VerifyResult.Expired &&
/// MessageBox.Show(...) == Yes` -> `Process.Start(upgrade url)`.
/// `yes_on_expired_prompt` is the MessageBox result *when* the prompt was
/// shown (it is not shown at all for non-Expired results).
pub fn trial_register_feedback(
    result: LicenseVerify,
    yes_on_expired_prompt: bool,
) -> TrialRegisterFeedback {
    if result == LicenseVerify::Expired && yes_on_expired_prompt {
        TrialRegisterFeedback::OpenUpgradeUrl
    } else {
        TrialRegisterFeedback::Silent
    }
}

// ===========================================================================
// Help > Check for updates... -> Updater stub
// ===========================================================================

/// `Updater.IsNewVersionAvailable` under the stub: **no network calls are
/// made at all** (internal notes.md A2), so this is always `false` — the same
/// outcome as the C# `catch { return false; }` WebClient failure path.
pub fn is_new_version_available() -> bool {
    false
}

/// `Updater.UpdateApplication` early-out: skipped entirely when
/// `Settings.CheckForUpdates == false` AND the last check was < 5 days ago
/// (`(DateTime.Now - _lastUpdateCheck).Days < 5`). Note the C# condition —
/// a manual "Check for updates..." sets `CheckForUpdates = true` first, so
/// it always proceeds.
pub fn update_check_skipped(check_for_updates: bool, days_since_last_check: i64) -> bool {
    !check_for_updates && days_since_last_check < 5
}

/// The UI step `Updater.UpdateApplication`/`PromptAndInstallUpdates`
/// reduces to. Order matters: `NewVersionPrompt` precedes any
/// `UpdateProgress`; `ExpiredLicense` replaces the prompt entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCheck {
    /// No UI at all: probe returned false and `ShowLatestVerMsg == false`,
    /// or the early-out gate skipped the check.
    Silent,
    /// `MessageBox.Show("You are using the latest version!")` — the
    /// `ShowLatestVerMsg` tail when no new version was found.
    LatestVersion,
    /// `UpdateFailForm` ("Updates expired") — only when a *licensed*
    /// serial's free-upgrades window expired
    /// (`VerifySerialNumber() == OK && GetSerialExpirationDate() < now`).
    /// Dead code under the stub (`verify_serial` is never `Ok`).
    ExpiredLicense,
    /// `PromptAndInstallUpdates` MessageBox (Yes/No/Cancel) —
    /// "New version of Macro Recorder is available...".
    NewVersionPrompt,
}

/// Verbatim `PromptAndInstallUpdates` MessageBox text/title.
pub const UPDATE_PROMPT_MESSAGE: &str =
    "New version of Macro Recorder is available. Would you like to download it?\n\nClick 'cancel' to disable updates forever.";
pub const UPDATE_PROMPT_TITLE: &str = "Macro Recorder: New version";
/// `ShowLatestVerMsg` MessageBox text.
pub const UPDATE_LATEST_VERSION_MESSAGE: &str = "You are using the latest version!";

/// `Updater.UpdateApplication` reduced to its next UI step.
/// `show_latest_ver_msg` is `Updater.ShowLatestVerMsg` (`CheckUpdates()`
/// sets it `true`). `new_version_available` is the
/// [`is_new_version_available`] probe result — injectable for tests.
pub fn check_for_updates_with(
    license: &LicenseState,
    new_version_available: bool,
    show_latest_ver_msg: bool,
) -> UpdateCheck {
    if !new_version_available {
        return if show_latest_ver_msg {
            UpdateCheck::LatestVersion
        } else {
            UpdateCheck::Silent
        };
    }
    // `licenseChecker.VerifySerialNumber() == OK && GetSerialExpirationDate()
    //  < DateTime.Now` -> UpdateFailForm; otherwise the download prompt.
    if license.verify_serial() == LicenseVerify::Ok && license.serial_expired() {
        UpdateCheck::ExpiredLicense
    } else {
        UpdateCheck::NewVersionPrompt
    }
}

/// [`check_for_updates_with`] with the stub probe ([`is_new_version_available`]
/// -> always `false`, so this always yields `LatestVersion`/`Silent`).
pub fn check_for_updates(license: &LicenseState, show_latest_ver_msg: bool) -> UpdateCheck {
    check_for_updates_with(license, is_new_version_available(), show_latest_ver_msg)
}

/// `PromptAndInstallUpdates` MessageBox result (`MessageBoxButtons.YesNoCancel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePromptChoice {
    Yes,
    No,
    Cancel,
}

/// `PromptAndInstallUpdates` tail: `Yes` -> show `UpdateProgress`,
/// download `MacroRecorderSetup.exe` and launch it, then
/// `Environment.Exit(0)`; `Cancel` -> `Settings.CheckForUpdates = false`;
/// `No` -> nothing. Returns `true` when the shell should show
/// `UpdateProgressForm`.
///
/// Stub note: the download/launch/exit is **not** performed — there is no
/// network and no installer (internal notes.md A2). The shell shows the
/// progress dialog for compatibility ([`crate::dialogs_misc::apply_update_progress_status`]
/// with `UPDATE_PROGRESS_DEFAULT_STATUS`) and closes it; it must NOT exit
/// the app.
pub fn apply_update_prompt(choice: UpdatePromptChoice, settings: &mut Settings) -> bool {
    match choice {
        UpdatePromptChoice::Yes => true,
        UpdatePromptChoice::No => false,
        UpdatePromptChoice::Cancel => {
            settings.check_for_updates = false;
            false
        }
    }
}

/// `UpdateFailForm.btnOK_Click` — `rbEnterSerial` calls
/// `LicenseChecker.Register(user, serial)` and **discards the result**
/// (always `Invalid` under the stub; no UI feedback either way).
/// `rbCheckPricing` opens the purchase URL (same URL as
/// [`crate::dialogs_misc::TRIAL_PURCHASE_URL`]) after a 4 s sleep;
/// `rbDismiss` flips `Settings.CheckForUpdates` — the latter two are
/// already handled by [`crate::dialogs_misc::update_fail_apply_choice`].
pub fn update_fail_serial_attempt(username: &str, serial: &str) -> LicenseVerify {
    license_register(username, serial)
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---------------- LicenseState / title -------------------------------

    #[test]
    fn stub_is_never_registered() {
        let lic = LicenseState::stub();
        assert!(!lic.registered());
        assert!(!lic.is_licensed());
        assert_eq!(lic.registered_user(), None);
        assert_eq!(lic.verify_serial(), LicenseVerify::NotRegistered);
        assert_eq!(lic.trial_days_left(), TRIAL_LENGTH_DAYS);
        assert!(!lic.serial_expired());
    }

    #[test]
    fn title_suffix_is_always_unlicensed() {
        let lic = LicenseState::stub();
        assert_eq!(lic.title_suffix(), " (UNLICENSED)");
        assert_eq!(title_suffix_for(None), " (UNLICENSED)");
        assert_eq!(title_suffix_for(Some("Jane")), " (licensed to Jane)");
    }

    #[test]
    fn window_title_formats() {
        let lic = LicenseState::stub();
        // Bead format: "OpenMacroRecorder - {file} (UNLICENSED)".
        assert_eq!(
            lic.window_title(Some("/tmp/m.mcr"), true),
            "OpenMacroRecorder - /tmp/m.mcr (UNLICENSED)"
        );
        assert_eq!(
            lic.window_title(None, true),
            "OpenMacroRecorder - Untitled (UNLICENSED)"
        );
        // C# untouched + untitled base is bare "Macro Recorder"; the suffix
        // is appended once at Load.
        assert_eq!(lic.window_title(None, false), "Macro Recorder (UNLICENSED)");
        // title_base drops the suffix (later UpdateTitle calls in C#).
        assert_eq!(
            lic.title_base(Some("/tmp/m.mcr"), true),
            "OpenMacroRecorder - /tmp/m.mcr"
        );
        assert_eq!(
            lic.title_base(None, true),
            "OpenMacroRecorder - Untitled"
        );
        assert_eq!(lic.title_base(None, false), "Macro Recorder");
    }

    #[test]
    fn register_menu_visible_iff_unlicensed() {
        let lic = LicenseState::stub();
        // `_miRegister.Visible = VerifySerialNumber() != OK`.
        assert!(lic.register_menu_visible());
        assert!(!lic.is_licensed());
    }

    #[test]
    fn about_is_unregistered() {
        let lic = LicenseState::stub();
        assert_eq!(lic.about_description(), "UNREGISTERED");
    }

    // ---------------- TrialForm -------------------------------------------

    #[test]
    fn register_requested_disables_evaluate() {
        let lic = LicenseState::stub();
        let view = register_requested(&lic);
        assert!(!view.evaluate_enabled);
        assert_eq!(view.trial_note, " You have 40 trial days left.");
        assert!(!view.show_serial_expired && !view.show_trial_expired);
    }

    #[test]
    fn trial_view_normal_has_evaluate() {
        let lic = LicenseState::stub();
        let view = lic.trial_view();
        assert!(view.evaluate_enabled);
        assert_eq!(view.trial_note, " You have 40 trial days left.");
    }

    #[test]
    fn register_attempt_is_silent_invalid() {
        let lic = LicenseState::stub();
        // btnRegister_Click: Register() == Invalid -> no MessageBox, dialog
        // stays open — the silent no-op path.
        let result = lic.register("jane", "SERIAL");
        assert_eq!(result, LicenseVerify::Invalid);
        assert_eq!(
            trial_register_feedback(result, true),
            TrialRegisterFeedback::Silent
        );
        // The Expired branch is dead code under the stub but kept for compatibility.
        assert_eq!(
            trial_register_feedback(LicenseVerify::Expired, true),
            TrialRegisterFeedback::OpenUpgradeUrl
        );
        assert_eq!(
            trial_register_feedback(LicenseVerify::Expired, false),
            TrialRegisterFeedback::Silent
        );
    }

    // ---------------- Updater ----------------------------------------------

    #[test]
    fn probe_is_always_unavailable() {
        // No network calls at all (internal notes.md A2).
        assert!(!is_new_version_available());
    }

    #[test]
    fn update_gate_matches_csharp_condition() {
        // `!CheckForUpdates && days < 5` -> skip.
        assert!(update_check_skipped(false, 0));
        assert!(update_check_skipped(false, 4));
        assert!(!update_check_skipped(false, 5));
        assert!(!update_check_skipped(false, 30));
        // CheckForUpdates == true always proceeds (menu sets it first).
        assert!(!update_check_skipped(true, 0));
    }

    #[test]
    fn check_for_updates_stub_shows_latest_version() {
        let lic = LicenseState::stub();
        // Manual check: ShowLatestVerMsg == true -> "latest version" box.
        assert_eq!(check_for_updates(&lic, true), UpdateCheck::LatestVersion);
        // Silent when the flag is off.
        assert_eq!(check_for_updates(&lic, false), UpdateCheck::Silent);
    }

    #[test]
    fn check_for_updates_flow_states() {
        let lic = LicenseState::stub();
        // New version + unlicensed -> download prompt (UpdateFailForm branch
        // needs VerifySerialNumber() == OK, impossible under the stub).
        assert_eq!(
            check_for_updates_with(&lic, true, true),
            UpdateCheck::NewVersionPrompt
        );
        // No new version -> LatestVersion regardless of license state.
        assert_eq!(
            check_for_updates_with(&lic, false, true),
            UpdateCheck::LatestVersion
        );
        assert_eq!(
            check_for_updates_with(&lic, false, false),
            UpdateCheck::Silent
        );
    }

    #[test]
    fn update_prompt_choices() {
        let mut settings = Settings {
            check_for_updates: true,
            ..Default::default()
        };
        // Yes -> show UpdateProgress (download itself is stubbed).
        assert!(apply_update_prompt(UpdatePromptChoice::Yes, &mut settings));
        assert!(settings.check_for_updates);
        // No -> nothing.
        assert!(!apply_update_prompt(UpdatePromptChoice::No, &mut settings));
        assert!(settings.check_for_updates);
        // Cancel -> Settings.CheckForUpdates = false.
        assert!(!apply_update_prompt(
            UpdatePromptChoice::Cancel,
            &mut settings
        ));
        assert!(!settings.check_for_updates);
    }

    #[test]
    fn update_fail_serial_result_is_discarded() {
        // rbEnterSerial: Register() -> Invalid, result ignored, no feedback.
        assert_eq!(
            update_fail_serial_attempt("jane", "SERIAL"),
            LicenseVerify::Invalid
        );
    }
}
