//! Glue for the misc dialogs (`ui/dialogs/misc_*.slint`) — ports of
//! `EditForms/{SettingsForm,ScheduleForm,WelcomeForm,AboutForm,TrialForm,
//! PromptForm,BulkEditTimeoutsForm,ExceptionForm,ColorPickerForm,
//! ImageOverlayForm,UpdateProgress,UpdateFailForm}.cs` and
//! `MiscDialogs.cs` (`Ui.InputBox`, `HotkeyBindDialog`).
//!
//! All logic is data-level and headless-testable: each dialog gets a
//! plain-Rust draft/spec type plus `apply_*`/`from_*` Slint wrappers, so
//! the app shell only has to instantiate the component, wire callbacks
//! and call `.show()`.
//!
//! C# compatibility notes:
//! - `SettingsForm.btnOK_Click` writes every `Settings.*` field after
//!   [`validate_hotkeys`] passes; `trackBar1.Value` maps to
//!   `PlaybackSpeed = 10 - Value` (Value 0 -> 9, unreachable with the
//!   1..=9 slider but kept verbatim).
//! - `PromptForm` has a single OK button — there is no Cancel; callers
//!   that need "value even on dismiss" (C# `PlaybackForm.PromptInt`)
//!   read the properties before closing. See [`PromptSpec`].
//! - `ScheduleForm` is Windows-only (`schtasks.exe`); the engine has no
//!   scheduler types, so [`ScheduleSpec`] is this module's data contract
//!   for the app-scheduler bead. The C# form never validates — the
//!   DateTimePicker is always valid — but our Slint port exposes the
//!   first-run value as text, so [`ScheduleSpec::validate`] is the
//!   dialog-side equivalent.
//! - Licensing is the internal notes.md A2 stub: `VerifySerialNumber()` is
//!   always `NotRegistered`, `Register()` always `Invalid`,
//!   `GetTrialDaysLeft(40)` returns 40. Title suffix stays
//!   `" (UNLICENSED)"` (`main_window.slint` `title-suffix`).
//! - `HotkeyBindDialog` is a C#-port invention for the
//!   launcher-absent path (the original always launched
//!   `MacroLauncher.exe` and exited); its grid is a display-only model.

use openrecorder_engine::host::PlatformHost;
use openrecorder_engine::primitives::HotkeyModifiers;
use openrecorder_engine::settings::Settings;
use openrecorder_engine::settings_store::MAX_RECENT_FILES;
use slint::{Color, Model as _, ModelRc, SharedString, VecModel};

use crate::edit_flow::DelayResetMode;
use crate::hotkey::{key_name, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};
use crate::{
    AboutForm, BulkEditTimeoutsForm, ColorPickerForm, ExceptionForm, HotkeyBindDialog,
    HotkeyBindRow, ImageOverlayForm, InputBoxForm, PromptForm, ScheduleForm, SettingsForm,
    TrialForm, UpdateFailForm, UpdateProgressForm, WelcomeForm,
};

// ===========================================================================
// SettingsForm (499x377) — four tabs, ~30 controls -> `Settings` (36 fields)
// ===========================================================================

/// One `(vk, modifiers)` hotkey chord — the `HotkeyControl` state pair.
/// `mods` uses the `HotkeyModifiers` bit values (Alt=1 Ctrl=2 Shift=4 Win=8),
/// identical to the Slint `modifier-flags` int.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyChord {
    pub vk: i32,
    pub mods: HotkeyModifiers,
}

impl HotkeyChord {
    pub const EMPTY: Self = Self {
        vk: 0,
        mods: HotkeyModifiers::NONE,
    };

    fn from_settings(vk: i32, mods: HotkeyModifiers) -> Self {
        Self { vk, mods }
    }

    fn mods_i32(self) -> i32 {
        self.mods.0 as i32
    }

    fn from_i32(vk: i32, mods: i32) -> Self {
        Self {
            vk,
            mods: HotkeyModifiers(mods),
        }
    }
}

/// `trackBar1` bounds (TransparentTrackBar Min=1 Max=9).
pub const SPEED_POSITION_MIN: i32 = 1;
pub const SPEED_POSITION_MAX: i32 = 9;
/// `tbNumberOfPlaybacks` Maximum.
pub const MAX_NUMBER_OF_PLAYBACKS: i32 = 99999;

/// Verbatim `lnkSmartRec_LinkClicked` MessageBox text.
pub const SMART_REC_INFO_TEXT: &str = "By default Macro Recorder records mouse actions in absolute\r\ncoordinates (i.e. coordinates relative to the top left corner of the screen).\r\n\r\nCheck this option and Macro Recorder will\r\nattempt to record window-relative coordinates when necessary.\r\n\r\nE.g. - when you perform actions with your desktop or taskbar,\r\nMacro Recorder will record absolute screen coordinates. But as soon\r\nas you switch to a specific window, Macro Recorder will start\r\nrecording your actions in window-relative coordinates.\r\nSee the manual for more info.";

/// The 24 in-out properties of `misc_settings.slint` as plain Rust state —
/// the editable half of `SettingsForm`. Window-geometry fields are NOT
/// part of the dialog (C# doesn't edit them either).
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsDraft {
    // ---- General tab ----
    pub auto_play_shell_open: bool,
    pub auto_close_shell_open: bool,
    pub disable_startup_screen: bool,
    pub play_rec_forms_on_right: bool,
    pub hide_rec_confirmation: bool,
    // ---- Recording tab ----
    pub enable_mouse_rec: bool,
    pub enable_keyboard_rec: bool,
    pub spy_mode: bool,
    /// `rbRecMouse.Checked` (the "record movement also" radio).
    pub record_mouse_moves: bool,
    pub record_mouse_relative_coords: bool,
    pub record_mouse_offsets: bool,
    pub inverted_mouse: bool,
    // ---- Playback tab ----
    pub hide_play_wnd: bool,
    pub block_keyboard: bool,
    pub pause_on_mouse: bool,
    pub dont_restore_position: bool,
    pub playback_ignore_timeouts: bool,
    /// `trackBar1.Value` (1..=9); maps to `PlaybackSpeed = 10 - value`.
    pub speed_position: i32,
    pub number_of_playbacks: i32,
    // ---- Keyboard shortcuts tab ----
    pub pause_play: HotkeyChord,
    pub abort_play: HotkeyChord,
    pub record: HotkeyChord,
    pub abort_rec: HotkeyChord,
    pub step_by_step: HotkeyChord,
}

impl SettingsDraft {
    /// `SettingsForm_Load`: seed every control from `Settings`.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            auto_play_shell_open: settings.auto_play_shell_open,
            auto_close_shell_open: settings.auto_close_shell_open,
            disable_startup_screen: settings.disable_startup_screen,
            play_rec_forms_on_right: settings.play_rec_forms_on_the_right,
            hide_rec_confirmation: settings.hide_recording_confirmation,
            enable_mouse_rec: settings.enable_mouse_recording,
            enable_keyboard_rec: settings.enable_keyboard_recording,
            spy_mode: settings.spy_mode,
            record_mouse_moves: settings.record_mouse_moves,
            record_mouse_relative_coords: settings.record_relative_mouse_coords,
            record_mouse_offsets: settings.record_mouse_offsets,
            inverted_mouse: settings.invert_mouse_buttons,
            hide_play_wnd: settings.hide_play_wnd,
            block_keyboard: settings.block_input_on_playback,
            pause_on_mouse: settings.pause_on_mouse,
            dont_restore_position: settings.dont_restore_mouse_position_after_playback,
            playback_ignore_timeouts: settings.playback_ignore_timeouts,
            speed_position: speed_position_from_playback_speed(settings.playback_speed),
            number_of_playbacks: settings.number_of_playbacks,
            pause_play: HotkeyChord::from_settings(
                settings.pause_play_key,
                settings.pause_play_key_mod,
            ),
            abort_play: HotkeyChord::from_settings(
                settings.abort_play_key,
                settings.abort_play_key_mod,
            ),
            record: HotkeyChord::from_settings(settings.record_key, settings.record_key_mod),
            abort_rec: HotkeyChord::from_settings(
                settings.abort_rec_key,
                settings.abort_rec_key_mod,
            ),
            step_by_step: HotkeyChord::from_settings(
                settings.step_by_step_play_key,
                settings.step_by_step_play_key_mod,
            ),
        }
    }

    /// `btnOK_Click` write-back — call only after [`validate_hotkeys`]
    /// succeeds (the C# handler returns early on failure and leaves the
    /// form open). Does NOT persist; the caller runs
    /// `settings_store::save_settings`.
    pub fn apply_to_settings(&self, settings: &mut Settings) {
        settings.record_mouse_moves = self.record_mouse_moves;
        settings.playback_speed = playback_speed_from_position(self.speed_position);
        settings.number_of_playbacks = self.number_of_playbacks.clamp(0, MAX_NUMBER_OF_PLAYBACKS);
        settings.auto_play_shell_open = self.auto_play_shell_open;
        settings.enable_mouse_recording = self.enable_mouse_rec;
        settings.enable_keyboard_recording = self.enable_keyboard_rec;
        settings.auto_close_shell_open = self.auto_close_shell_open;
        settings.invert_mouse_buttons = self.inverted_mouse;
        settings.disable_startup_screen = self.disable_startup_screen;
        settings.pause_play_key = self.pause_play.vk;
        settings.pause_play_key_mod = self.pause_play.mods;
        settings.abort_play_key = self.abort_play.vk;
        settings.abort_play_key_mod = self.abort_play.mods;
        settings.abort_rec_key = self.abort_rec.vk;
        settings.abort_rec_key_mod = self.abort_rec.mods;
        settings.record_key = self.record.vk;
        settings.record_key_mod = self.record.mods;
        settings.step_by_step_play_key = self.step_by_step.vk;
        settings.step_by_step_play_key_mod = self.step_by_step.mods;
        settings.spy_mode = self.spy_mode;
        settings.playback_ignore_timeouts = self.playback_ignore_timeouts;
        settings.hide_play_wnd = self.hide_play_wnd;
        settings.dont_restore_mouse_position_after_playback = self.dont_restore_position;
        settings.record_relative_mouse_coords = self.record_mouse_relative_coords;
        settings.record_mouse_offsets = self.record_mouse_offsets;
        settings.pause_on_mouse = self.pause_on_mouse;
        settings.block_input_on_playback = self.block_keyboard;
        settings.play_rec_forms_on_the_right = self.play_rec_forms_on_right;
        settings.hide_recording_confirmation = self.hide_rec_confirmation;
    }

    /// `ValidateHotkeys` — the five duplicate-chord checks in the C#
    /// order, returning the verbatim MessageBox text of the first hit.
    /// Chords compare on `(vk, modifiers)` exactly like
    /// `Hotkey == Hotkey && HotkeyModifiersNative == HotkeyModifiersNative`.
    pub fn validate_hotkeys(&self) -> Result<(), HotkeyConflict> {
        let pairs = [
            (
                self.pause_play,
                self.record,
                "Sorry, you can't assign the same hotkey to 'Record' and 'Play/Pause'",
            ),
            (
                self.step_by_step,
                self.pause_play,
                "Sorry, you can't assign the same hotkey to 'Step-by-step play' and 'Play/Pause'",
            ),
            (
                self.step_by_step,
                self.record,
                "Sorry, you can't assign the same hotkey to 'Record' and 'Step-by-step play'",
            ),
            (
                self.pause_play,
                self.abort_play,
                "Sorry, you can't assign the same hotkey to 'Abort playback' and 'Play/Pause'",
            ),
            (
                self.record,
                self.abort_rec,
                "Sorry, you can't assign the same hotkey to 'Record' and 'Abort record'",
            ),
        ];
        for (a, b, message) in pairs {
            if a == b {
                return Err(HotkeyConflict { message });
            }
        }
        Ok(())
    }

    /// `btnOK_Click` end-to-end: validate, then write into `settings`.
    /// Returns the conflict (dialog stays open) or `Ok` after applying.
    pub fn commit(&self, settings: &mut Settings) -> Result<(), HotkeyConflict> {
        self.validate_hotkeys()?;
        self.apply_to_settings(settings);
        Ok(())
    }
}

/// `Settings.PlaybackSpeed -> trackBar1.Value` (`10 - speed`), clamped to
/// the trackbar range like the WinForms setter would require.
fn speed_position_from_playback_speed(speed: i32) -> i32 {
    (10 - speed).clamp(SPEED_POSITION_MIN, SPEED_POSITION_MAX)
}

/// `trackBar1.Value -> Settings.PlaybackSpeed` (`btnOK_Click` verbatim:
/// Value 0 -> 9, else `10 - Value`).
pub fn playback_speed_from_position(position: i32) -> i32 {
    if position == 0 {
        9
    } else {
        10 - position
    }
}

/// First failing pair of [`SettingsDraft::validate_hotkeys`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyConflict {
    /// Verbatim `MessageBox.Show` text (title is always `"Error"`).
    pub message: &'static str,
}

// ---- Slint wrappers -------------------------------------------------------

/// Read the live form state into a [`SettingsDraft`].
pub fn settings_draft_from_form(form: &SettingsForm) -> SettingsDraft {
    SettingsDraft {
        auto_play_shell_open: form.get_auto_play_shell_open(),
        auto_close_shell_open: form.get_auto_close_shell_open(),
        disable_startup_screen: form.get_disable_startup_screen(),
        play_rec_forms_on_right: form.get_play_rec_forms_on_right(),
        hide_rec_confirmation: form.get_hide_rec_confirmation(),
        enable_mouse_rec: form.get_enable_mouse_rec(),
        enable_keyboard_rec: form.get_enable_keyboard_rec(),
        spy_mode: form.get_spy_mode(),
        record_mouse_moves: form.get_record_mouse_moves(),
        record_mouse_relative_coords: form.get_record_mouse_relative_coords(),
        record_mouse_offsets: form.get_record_mouse_offsets(),
        inverted_mouse: form.get_inverted_mouse(),
        hide_play_wnd: form.get_hide_play_wnd(),
        block_keyboard: form.get_block_keyboard(),
        pause_on_mouse: form.get_pause_on_mouse(),
        dont_restore_position: form.get_dont_restore_position(),
        playback_ignore_timeouts: form.get_playback_ignore_timeouts(),
        speed_position: form.get_speed_position() as i32,
        number_of_playbacks: form.get_number_of_playbacks(),
        pause_play: HotkeyChord::from_i32(
            form.get_hk_pause_play_vk(),
            form.get_hk_pause_play_mods(),
        ),
        abort_play: HotkeyChord::from_i32(
            form.get_hk_abort_play_vk(),
            form.get_hk_abort_play_mods(),
        ),
        record: HotkeyChord::from_i32(form.get_hk_record_vk(), form.get_hk_record_mods()),
        abort_rec: HotkeyChord::from_i32(form.get_hk_abort_rec_vk(), form.get_hk_abort_rec_mods()),
        step_by_step: HotkeyChord::from_i32(
            form.get_hk_step_by_step_vk(),
            form.get_hk_step_by_step_mods(),
        ),
    }
}

/// Push a draft into the form (`SettingsForm_Load` equivalent). The
/// checkbox/radio enablement and autoplay->autoclose coupling live in the
/// `.slint` `changed` handlers, matching the C# `*_CheckedChanged` methods.
pub fn apply_settings_draft_to_form(draft: &SettingsDraft, form: &SettingsForm) {
    form.set_auto_play_shell_open(draft.auto_play_shell_open);
    form.set_auto_close_shell_open(draft.auto_close_shell_open);
    form.set_disable_startup_screen(draft.disable_startup_screen);
    form.set_play_rec_forms_on_right(draft.play_rec_forms_on_right);
    form.set_hide_rec_confirmation(draft.hide_rec_confirmation);
    form.set_enable_mouse_rec(draft.enable_mouse_rec);
    form.set_enable_keyboard_rec(draft.enable_keyboard_rec);
    form.set_spy_mode(draft.spy_mode);
    form.set_record_mouse_moves(draft.record_mouse_moves);
    form.set_record_mouse_relative_coords(draft.record_mouse_relative_coords);
    form.set_record_mouse_offsets(draft.record_mouse_offsets);
    form.set_inverted_mouse(draft.inverted_mouse);
    form.set_hide_play_wnd(draft.hide_play_wnd);
    form.set_block_keyboard(draft.block_keyboard);
    form.set_pause_on_mouse(draft.pause_on_mouse);
    form.set_dont_restore_position(draft.dont_restore_position);
    form.set_playback_ignore_timeouts(draft.playback_ignore_timeouts);
    form.set_speed_position(draft.speed_position as f32);
    form.set_number_of_playbacks(draft.number_of_playbacks);
    form.set_hk_pause_play_vk(draft.pause_play.vk);
    form.set_hk_pause_play_mods(draft.pause_play.mods_i32());
    form.set_hk_abort_play_vk(draft.abort_play.vk);
    form.set_hk_abort_play_mods(draft.abort_play.mods_i32());
    form.set_hk_record_vk(draft.record.vk);
    form.set_hk_record_mods(draft.record.mods_i32());
    form.set_hk_abort_rec_vk(draft.abort_rec.vk);
    form.set_hk_abort_rec_mods(draft.abort_rec.mods_i32());
    form.set_hk_step_by_step_vk(draft.step_by_step.vk);
    form.set_hk_step_by_step_mods(draft.step_by_step.mods_i32());
}

/// `SettingsForm_Load` + `btnOK_Click` in one: load `settings` into the
/// form and return the draft to commit on `ok()`.
pub fn load_settings_form(form: &SettingsForm, settings: &Settings) {
    apply_settings_draft_to_form(&SettingsDraft::from_settings(settings), form);
}

/// `btnOK_Click`: read the form, validate hotkeys, apply to `settings`.
/// On conflict returns `Err` and leaves `settings` untouched (the shell
/// shows `conflict.message` as a MessageBox and keeps the dialog open).
pub fn save_settings_form(
    form: &SettingsForm,
    settings: &mut Settings,
) -> Result<(), HotkeyConflict> {
    settings_draft_from_form(form).commit(settings)
}

// ===========================================================================
// PromptForm (292x120, TopMost) — generic integer/string/multiline prompt
// ===========================================================================

/// `PromptForm.PromptMode` (Integer=0, String=1, StringMultiLine=2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptMode {
    Integer,
    String,
    StringMultiLine,
}

impl PromptMode {
    fn to_i32(self) -> i32 {
        match self {
            Self::Integer => 0,
            Self::String => 1,
            Self::StringMultiLine => 2,
        }
    }

    fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::String,
            2 => Self::StringMultiLine,
            _ => Self::Integer,
        }
    }
}

/// Designer defaults: Min=0, Max=100000, Value=1, Text="OK".
pub const PROMPT_DEFAULT_MIN: i32 = 0;
pub const PROMPT_DEFAULT_MAX: i32 = 100000;
pub const PROMPT_DEFAULT_INT: i32 = 1;
pub const PROMPT_DEFAULT_OK_TEXT: &str = "OK";
/// `PromptForm` ctor `Text` when `PromptText` was never assigned.
pub const PROMPT_DEFAULT_TITLE: &str = "Enter a value";

/// The full prompt configuration — mirrors the `PromptForm` public
/// properties (`Mode`, `PromptText`, `OkButtonText`, `MinValue`,
/// `MaxValue`, `IntValue`, `StringValue`).
#[derive(Debug, Clone, PartialEq)]
pub struct PromptSpec {
    pub mode: PromptMode,
    /// Empty -> the slint shows "Enter a value:" / title "Enter a value".
    pub prompt_text: String,
    /// C# `promptForm.Text` override — only `FindCommand` sets it
    /// ("Find command"); empty -> title follows `prompt_text` like the
    /// `PromptText` setter does (`lblPrompt.Text` + `this.Text`).
    pub window_title: String,
    pub ok_button_text: String,
    pub min_value: i32,
    pub max_value: i32,
    pub int_value: i32,
    pub string_value: String,
}

impl PromptSpec {
    /// `new PromptForm { Mode = mode }` with designer defaults.
    pub fn new(mode: PromptMode) -> Self {
        Self {
            mode,
            prompt_text: String::new(),
            window_title: String::new(),
            ok_button_text: PROMPT_DEFAULT_OK_TEXT.to_string(),
            min_value: PROMPT_DEFAULT_MIN,
            max_value: PROMPT_DEFAULT_MAX,
            int_value: PROMPT_DEFAULT_INT,
            string_value: String::new(),
        }
    }

    // ---- verbatim call sites -------------------------------------------

    /// `MainForm.FindCommand` — string mode; the only caller that sets
    /// `promptForm.Text = "Find command"` after `PromptText`.
    pub fn for_find() -> Self {
        Self {
            mode: PromptMode::String,
            prompt_text: "Enter label, filename, window-title, coordinates, anything".to_string(),
            window_title: "Find command".to_string(),
            ..Self::new(PromptMode::String)
        }
    }

    /// `MainForm.BulkEditCoordsViaPrompt` — integer, -2000..=2000.
    pub fn for_bulk_coord_delta(is_x: bool) -> Self {
        Self {
            mode: PromptMode::Integer,
            prompt_text: if is_x {
                "Shift all mouse commands X-coordinate by:"
            } else {
                "Shift all mouse commands Y-coordinate by:"
            }
            .to_string(),
            min_value: -2000,
            max_value: 2000,
            ..Self::new(PromptMode::Integer)
        }
    }

    /// `MainForm.PlayNTimes` — integer, OK button reads "Play".
    pub fn for_play_count() -> Self {
        Self {
            mode: PromptMode::Integer,
            prompt_text: "Enter the number of playbacks".to_string(),
            ok_button_text: "Play".to_string(),
            ..Self::new(PromptMode::Integer)
        }
    }

    /// `PlaybackForm.PromptInt` — integer with a caller-chosen default.
    /// NOTE: C# reads `IntValue` even when the dialog is dismissed; the
    /// shell should read [`PromptSpec::int_result`] before closing.
    pub fn for_playback_int(prompt_text: &str, default: i32) -> Self {
        Self {
            mode: PromptMode::Integer,
            prompt_text: prompt_text.to_string(),
            int_value: default,
            ..Self::new(PromptMode::Integer)
        }
    }

    /// `PlaybackForm.PromptString` — string or multiline.
    pub fn for_playback_string(prompt_text: &str, multiline: bool) -> Self {
        Self {
            mode: if multiline {
                PromptMode::StringMultiLine
            } else {
                PromptMode::String
            },
            prompt_text: prompt_text.to_string(),
            ..Self::new(PromptMode::String)
        }
    }

    /// `IntValue` — clamped into `[min_value, max_value]` like the
    /// WinForms `NumericUpDown` would hold it.
    pub fn int_result(&self) -> i32 {
        self.int_value.clamp(self.min_value, self.max_value)
    }

    /// `StringValue`.
    pub fn string_result(&self) -> String {
        self.string_value.clone()
    }
}

/// Read the live form into a spec (values already clamped by the widget;
/// re-clamped here for headless callers).
pub fn prompt_spec_from_form(form: &PromptForm) -> PromptSpec {
    PromptSpec {
        mode: PromptMode::from_i32(form.get_mode()),
        prompt_text: form.get_prompt_text().to_string(),
        window_title: form.get_window_title().to_string(),
        ok_button_text: form.get_ok_button_text().to_string(),
        min_value: form.get_min_value(),
        max_value: form.get_max_value(),
        int_value: form.get_int_value(),
        string_value: form.get_string_value().to_string(),
    }
}

/// Push a spec into a fresh form (`PromptForm_Shown` visibility rules are
/// in the `.slint`).
pub fn apply_prompt_spec_to_form(spec: &PromptSpec, form: &PromptForm) {
    form.set_mode(spec.mode.to_i32());
    form.set_prompt_text(spec.prompt_text.as_str().into());
    form.set_window_title(spec.window_title.as_str().into());
    form.set_ok_button_text(spec.ok_button_text.as_str().into());
    form.set_min_value(spec.min_value);
    form.set_max_value(spec.max_value);
    form.set_int_value(spec.int_value);
    form.set_string_value(spec.string_value.as_str().into());
}

// ===========================================================================
// ScheduleForm (425x248) — scheduled-task data contract (no engine types)
// ===========================================================================

/// `frequency` radio index: 0=Daily 1=Weekly 2=Monthly 3=One time 4=Every.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleFrequency {
    Daily,
    Weekly,
    Monthly,
    OneTime,
    Every,
}

impl ScheduleFrequency {
    fn to_i32(self) -> i32 {
        match self {
            Self::Daily => 0,
            Self::Weekly => 1,
            Self::Monthly => 2,
            Self::OneTime => 3,
            Self::Every => 4,
        }
    }

    fn from_i32(v: i32) -> Self {
        match v {
            0 => Self::Daily,
            1 => Self::Weekly,
            2 => Self::Monthly,
            4 => Self::Every,
            _ => Self::OneTime,
        }
    }
}

/// `dateTimePicker1` value — `CustomFormat "yyyy-MM-dd  HH:mm"` (the C#
/// format string literally contains TWO spaces between date and time).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstRunDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl FirstRunDateTime {
    /// Parse `"yyyy-MM-dd  HH:mm"` (one or more whitespace chars accepted
    /// between the date and time parts).
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split_whitespace();
        let date = parts.next()?;
        let time = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let mut d = date.split('-');
        let (y, m, day) = (d.next()?, d.next()?, d.next()?);
        if d.next().is_some() {
            return None;
        }
        let mut t = time.split(':');
        let (h, min) = (t.next()?, t.next()?);
        if t.next().is_some() {
            return None;
        }
        let year: i32 = y.parse().ok()?;
        let month: u32 = m.parse().ok()?;
        let day: u32 = day.parse().ok()?;
        let hour: u32 = h.parse().ok()?;
        let minute: u32 = min.parse().ok()?;
        let dt = Self {
            year,
            month,
            day,
            hour,
            minute,
        };
        dt.is_valid().then_some(dt)
    }

    /// Format exactly like `dateTimePicker1.Value.ToString("yyyy-MM-dd  HH:mm")`.
    pub fn format(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}  {:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute
        )
    }

    pub fn is_valid(&self) -> bool {
        (1..=12).contains(&self.month)
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
            && self.hour <= 23
            && self.minute <= 59
    }

    /// `DateTimePicker` default — current local date/time.
    pub fn now() -> Self {
        // Civil-from-days (Howard Hinnant's algorithm) on the UTC date;
        // the original uses local time but the difference is immaterial
        // for a "first run" default the user can edit.
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let days = (secs / 86_400) as i64;
        let sod = secs % 86_400;
        let (y, m, d) = civil_from_days(days);
        Self {
            year: y,
            month: m,
            day: d,
            hour: (sod / 3600) as u32,
            minute: ((sod % 3600) / 60) as u32,
        }
    }

    /// `DayOfWeek` as C# `DayName` expects it (0=Sunday..6=Saturday).
    fn day_of_week(&self) -> u32 {
        // 1970-01-01 was a Thursday (4).
        let days = days_from_civil(self.year, self.month, self.day);
        ((days + 4).rem_euclid(7)) as u32
    }
}

fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Inverse of [`days_from_civil`] → (year, month, day).
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((if m <= 2 { y + 1 } else { y }) as i32, m, d)
}

/// `ScheduleForm`'s editable state — the five frequency choices plus the
/// Every-interval nudges and the first-run timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleSpec {
    pub frequency: ScheduleFrequency,
    /// `hours` NumericUpDown (0..=23, "hr").
    pub hours: i32,
    /// `minutes` NumericUpDown (1..=59, "min").
    pub minutes: i32,
    pub first_run: FirstRunDateTime,
}

impl ScheduleSpec {
    /// Designer defaults: One time, 0 hr, 1 min, picker = now.
    pub fn new() -> Self {
        Self {
            frequency: ScheduleFrequency::OneTime,
            hours: 0,
            minutes: 1,
            first_run: FirstRunDateTime::now(),
        }
    }

    /// `btnOK_Click` gate: the C# menu only opens the form for a saved
    /// file, but the dialog itself never checked — we expose the check so
    /// headless callers can enforce "requires saved file" uniformly.
    pub fn validate(&self, macro_file_path: &str) -> Result<(), ScheduleError> {
        if macro_file_path.trim().is_empty() {
            return Err(ScheduleError::MissingMacroFile);
        }
        if !self.first_run.is_valid() {
            return Err(ScheduleError::InvalidFirstRun);
        }
        Ok(())
    }

    /// `TaskName()` — `Path.GetFileName(MacroFilePath) + " - Macro"`.
    pub fn task_name(macro_file_path: &str) -> String {
        let file_name = macro_file_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(macro_file_path);
        format!("{file_name} - Macro")
    }

    /// Port of `btnOK_Click`'s `schtasks.exe` argument string. Windows-only
    /// in C#; returned verbatim so a Windows backend can spawn it. Returns
    /// `None` when `validate` would fail.
    pub fn schtasks_args(
        &self,
        macro_file_path: &str,
        exe_path: &str,
    ) -> Result<String, ScheduleError> {
        self.validate(macro_file_path)?;
        let time = format!("{:02}:{:02}", self.first_run.hour, self.first_run.minute);
        let date = format!(
            "{:04}/{:02}/{:02}",
            self.first_run.year, self.first_run.month, self.first_run.day
        );
        let task = Self::task_name(macro_file_path);
        // /tr "\"exe\" \"macro\" /a /c"
        let run = format!("/tr \"\\\"{exe_path}\\\" \\\"{macro_file_path}\\\" /a /c\"");
        let schedule = match self.frequency {
            ScheduleFrequency::Daily => format!("/sc DAILY /st {time}"),
            ScheduleFrequency::Weekly => {
                const DAY_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
                format!(
                    "/sc WEEKLY /d {} /st {time}",
                    DAY_NAMES[self.first_run.day_of_week() as usize]
                )
            }
            ScheduleFrequency::Monthly => {
                format!("/sc MONTHLY /d {} /m * /st {time}", self.first_run.day)
            }
            ScheduleFrequency::OneTime => format!("/sc ONCE /st {time} /sd {date}"),
            ScheduleFrequency::Every => {
                let h = self.hours.max(0);
                let m = self.minutes.max(0);
                if m > 0 {
                    format!("/sc MINUTE /mo {} /st {time}", h * 60 + m)
                } else {
                    format!("/sc HOURLY /mo {} /st {time}", h.max(1))
                }
            }
        };
        // C# appends " /f" + runLevel (" /rl HIGHEST").
        Ok(format!(
            "/create /tn \"{task}\" {run} {schedule} /f /rl HIGHEST"
        ))
    }
}

impl Default for ScheduleSpec {
    fn default() -> Self {
        Self::new()
    }
}

/// `linkLabel1_LinkClicked` — `Process.Start("control.exe", "schedtasks")`.
pub const OPEN_TASK_SCHEDULER_EXE: &str = "control.exe";
pub const OPEN_TASK_SCHEDULER_ARGS: &str = "schedtasks";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleError {
    /// Dialog shown without a saved `.mcr` (menu guards this upstream).
    MissingMacroFile,
    /// `first-run-text` did not parse as `yyyy-MM-dd  HH:mm`.
    InvalidFirstRun,
}

/// Form-facing draft: `first_run` stays text (the `.slint` has no date
/// picker); convert with [`ScheduleSpec::try_from_draft`].
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleDraft {
    pub frequency: ScheduleFrequency,
    pub hours: i32,
    pub minutes: i32,
    /// `first-run-text`, CustomFormat `"yyyy-MM-dd  HH:mm"`.
    pub first_run_text: String,
    pub macro_file_path: String,
}

impl ScheduleDraft {
    pub fn from_spec(spec: &ScheduleSpec, macro_file_path: &str) -> Self {
        Self {
            frequency: spec.frequency,
            hours: spec.hours,
            minutes: spec.minutes,
            first_run_text: spec.first_run.format(),
            macro_file_path: macro_file_path.to_string(),
        }
    }

    /// Parse + range-check into a [`ScheduleSpec`].
    pub fn to_spec(&self) -> Result<ScheduleSpec, ScheduleError> {
        let first_run =
            FirstRunDateTime::parse(&self.first_run_text).ok_or(ScheduleError::InvalidFirstRun)?;
        Ok(ScheduleSpec {
            frequency: self.frequency,
            hours: self.hours.clamp(0, 23),
            minutes: self.minutes.clamp(0, 59),
            first_run,
        })
    }
}

// ---- Slint wrappers -------------------------------------------------------

pub fn schedule_draft_from_form(form: &ScheduleForm) -> ScheduleDraft {
    ScheduleDraft {
        frequency: ScheduleFrequency::from_i32(form.get_frequency()),
        hours: form.get_hours(),
        minutes: form.get_minutes(),
        first_run_text: form.get_first_run_text().to_string(),
        macro_file_path: form.get_macro_file_path().to_string(),
    }
}

pub fn apply_schedule_draft_to_form(draft: &ScheduleDraft, form: &ScheduleForm) {
    form.set_frequency(draft.frequency.to_i32());
    form.set_hours(draft.hours);
    form.set_minutes(draft.minutes);
    form.set_first_run_text(draft.first_run_text.as_str().into());
    form.set_macro_file_path(draft.macro_file_path.as_str().into());
}

// ===========================================================================
// WelcomeForm (386x137) — startup screen
// ===========================================================================

/// What the user did before the dialog closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WelcomeAction {
    /// `btnRecord` — start recording a new macro.
    Record,
    /// `listRecent` pick — open this `.mcr` (dialog already closed in C#).
    OpenRecent(String),
    /// `btnClose` / window close.
    Closed,
}

/// Welcome screen state: recent list (capped at 5 like `RecentFiles`) plus
/// the "Don't show this at startup" checkbox.
#[derive(Debug, Clone, PartialEq)]
pub struct WelcomeDraft {
    pub recent_files: Vec<String>,
    pub disable_startup: bool,
}

impl WelcomeDraft {
    /// `WelcomeForm_Load`: seed from the recent-files store (already in
    /// menu order); the "none found" disabled row is view-side.
    pub fn from_recent_files(files: &[String]) -> Self {
        Self {
            recent_files: files.iter().take(MAX_RECENT_FILES).cloned().collect(),
            disable_startup: false,
        }
    }

    /// `WelcomeForm_FormClosed`: `Settings.DisableStartupScreen =
    /// cbDisable.Checked` — written on EVERY close path.
    pub fn commit_disable_startup(&self, settings: &mut Settings) {
        settings.disable_startup_screen = self.disable_startup;
    }
}

// ---- Slint wrappers -------------------------------------------------------

pub fn welcome_draft_from_form(form: &WelcomeForm) -> WelcomeDraft {
    let recent_files = form
        .get_recent_files()
        .iter()
        .map(|s| s.to_string())
        .collect();
    WelcomeDraft {
        recent_files,
        disable_startup: form.get_disable_startup(),
    }
}

pub fn apply_welcome_draft_to_form(draft: &WelcomeDraft, form: &WelcomeForm) {
    form.set_recent_files(ModelRc::new(VecModel::from(
        draft
            .recent_files
            .iter()
            .map(|f| SharedString::from(f.as_str()))
            .collect::<Vec<_>>(),
    )));
    form.set_disable_startup(draft.disable_startup);
}

// ===========================================================================
// AboutForm (379x198) — licensing stub compatibility
// ===========================================================================

/// `lblVersion` — the designer placeholder is `"2.2.2.2"` but the C#
/// ctor overwrites it with `Assembly.GetExecutingAssembly().GetName()
/// .Version` = `"0.1.0.0"` (`Properties/AssemblyInfo.cs:16`), so the
/// runtime text is the assembly version, not the designer value.
pub const ABOUT_VERSION_TEXT: &str = "0.1.0.0";
/// `lblDescription` when `VerifySerialNumber() != OK` (always, under the
/// stub).
pub const ABOUT_UNREGISTERED_TEXT: &str = "UNREGISTERED";

/// `AboutForm` ctor: `VerifySerialNumber() == OK` ->
/// `"Registered to: \n" + UserName`, else `"UNREGISTERED"`.
pub fn about_description_text(registered_user: Option<&str>) -> String {
    match registered_user {
        Some(user) => format!("Registered to: \n{user}"),
        None => ABOUT_UNREGISTERED_TEXT.to_string(),
    }
}

/// Load the form: version + description (stub -> always UNREGISTERED).
pub fn load_about_form(form: &AboutForm) {
    form.set_version_text(ABOUT_VERSION_TEXT.into());
    form.set_description_text(about_description_text(None).as_str().into());
}

// ===========================================================================
// TrialForm (305x217) — licensing stub compatibility
// ===========================================================================

/// `GetTrialDaysLeft(40)` argument — the trial length.
pub const TRIAL_LENGTH_DAYS: i32 = 40;
/// `btnPurchase` URL (`Process.Start`).
pub const TRIAL_PURCHASE_URL: &str = "http://www.OpenMacroRecorder.com/macro-recorder/purchase/";
/// `btnRegister` upgrade URL (only reachable when Register() == Expired —
/// never under the stub).
pub const TRIAL_UPGRADE_URL: &str = "http://www.OpenMacroRecorder.com/macro-recorder/upgrade/";

/// KeyGen `VerifyResult` (stub surface).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseVerify {
    Ok,
    NotRegistered,
    Expired,
    Invalid,
}

/// `LicenseChecker` stub equivalents (internal notes.md A2):
/// `VerifySerialNumber()` -> `NotRegistered`, `Register()` -> `Invalid`,
/// `GetTrialDaysLeft(n)` -> `n`.
pub fn license_verify_serial(_stored_serial: Option<&str>) -> LicenseVerify {
    LicenseVerify::NotRegistered
}

pub fn license_register(_username: &str, _serial: &str) -> LicenseVerify {
    LicenseVerify::Invalid
}

/// The caption/state block `TrialForm`'s ctor computes from the license
/// checker.
#[derive(Debug, Clone, PartialEq)]
pub struct TrialView {
    /// Appended to `lblTitle` (" You have N trial days left.").
    pub trial_note: String,
    pub show_serial_expired: bool,
    pub show_trial_expired: bool,
    /// `btnEvaluate.Enabled` (also disabled by `DisableEvaluateBtn`).
    pub evaluate_enabled: bool,
}

/// Port of the `TrialForm` ctor branch logic. Under the stub,
/// `days_left == TRIAL_LENGTH_DAYS` and `serial_expired == false`, so the
/// result is always the "N trial days left" caption with Evaluate enabled.
pub fn trial_view(days_left: i32, serial_verify_expired: bool) -> TrialView {
    if serial_verify_expired {
        TrialView {
            trial_note: String::new(),
            show_serial_expired: true,
            show_trial_expired: false,
            evaluate_enabled: false,
        }
    } else if days_left <= 0 {
        TrialView {
            trial_note: String::new(),
            show_serial_expired: false,
            show_trial_expired: true,
            evaluate_enabled: false,
        }
    } else {
        TrialView {
            trial_note: format!(" You have {days_left} trial days left."),
            show_serial_expired: false,
            show_trial_expired: false,
            evaluate_enabled: true,
        }
    }
}

/// `help.register` path: `new TrialForm()` + `DisableEvaluateBtn()`.
pub fn register_trial_view() -> TrialView {
    TrialView {
        evaluate_enabled: false,
        ..trial_view(TRIAL_LENGTH_DAYS, false)
    }
}

/// Trial/register form fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrialDraft {
    pub username: String,
    pub serial: String,
}

// ---- Slint wrappers -------------------------------------------------------

/// Push the stub trial view + empty fields into the form.
pub fn load_trial_form(form: &TrialForm, view: &TrialView) {
    form.set_trial_note(view.trial_note.as_str().into());
    form.set_show_serial_expired(view.show_serial_expired);
    form.set_show_trial_expired(view.show_trial_expired);
    form.set_evaluate_enabled(view.evaluate_enabled);
    form.set_username("".into());
    form.set_serial("".into());
}

pub fn trial_draft_from_form(form: &TrialForm) -> TrialDraft {
    TrialDraft {
        username: form.get_username().to_string(),
        serial: form.get_serial().to_string(),
    }
}

/// `btnRegister_Click`: `LicenseChecker.Register(user, serial)` — always
/// `Invalid` under the stub, so the Expired->upgrade-prompt branch is dead
/// code (kept for compatibility, see [`license_register`]).
pub fn trial_register_attempt(draft: &TrialDraft) -> LicenseVerify {
    license_register(&draft.username, &draft.serial)
}

// ===========================================================================
// BulkEditTimeoutsForm (309x268) — ResetDelaysMode + milliseconds
// ===========================================================================

/// `ntbMilliseconds.Maximum`.
pub const BULK_MAX_MILLISECONDS: i32 = 100000;

/// Form-facing draft. `mode` is the radio index: 0=All, 1=NotLess,
/// 2=NotGreater (the `.slint` `mode` property; C# enum order is
/// All=0, NotLess=1, NotGreater=2 — same thing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulkTimeoutsDraft {
    pub mode: i32,
    pub milliseconds: i32,
}

impl BulkTimeoutsDraft {
    /// `btnOk_Click` read-back: mode from the checked radio, value from
    /// the up-down (already range-limited by the widget).
    pub fn to_result(self) -> (DelayResetMode, i32) {
        (delay_mode_from_dialog(self.mode), self.milliseconds)
    }
}

/// Dialog radio index -> [`DelayResetMode`] (`edit_flow::bulk_set_delays`
/// argument). Out-of-range values can't occur from the radios; they map
/// to `All` defensively.
pub fn delay_mode_from_dialog(mode: i32) -> DelayResetMode {
    match mode {
        1 => DelayResetMode::NotLess,
        2 => DelayResetMode::NotGreater,
        _ => DelayResetMode::All,
    }
}

/// [`DelayResetMode`] -> dialog radio index.
pub fn delay_mode_to_dialog(mode: DelayResetMode) -> i32 {
    match mode {
        DelayResetMode::All => 0,
        DelayResetMode::NotLess => 1,
        DelayResetMode::NotGreater => 2,
    }
}

// ---- Slint wrappers -------------------------------------------------------

pub fn bulk_draft_from_form(form: &BulkEditTimeoutsForm) -> BulkTimeoutsDraft {
    BulkTimeoutsDraft {
        mode: form.get_mode(),
        milliseconds: form.get_milliseconds(),
    }
}

pub fn apply_bulk_draft_to_form(draft: &BulkTimeoutsDraft, form: &BulkEditTimeoutsForm) {
    form.set_mode(draft.mode);
    form.set_milliseconds(draft.milliseconds.clamp(0, BULK_MAX_MILLISECONDS));
}

// ===========================================================================
// ExceptionForm (643x333) — read-only error text + copy-details
// ===========================================================================

/// `btnCopy_Click`: `Clipboard.SetText(txException.Text)` then disables
/// the button (`btnCopy.Enabled = false` — hence `copy-enabled` prop).
pub fn exception_copy_details(host: &dyn PlatformHost, text: &str) {
    host.clipboard_set_text(text);
}

/// After a successful copy the C# button disables itself; the shell
/// should flip `copy-enabled` to false (kept as a data helper for tests).
pub fn exception_mark_copied(copy_enabled: &mut bool) {
    *copy_enabled = false;
}

// ---- Slint wrappers -------------------------------------------------------

pub fn exception_draft_from_form(form: &ExceptionForm) -> (String, bool) {
    (
        form.get_exception_text().to_string(),
        form.get_copy_enabled(),
    )
}

pub fn apply_exception_to_form(form: &ExceptionForm, text: &str) {
    form.set_exception_text(text.into());
    form.set_copy_enabled(true);
}

// ===========================================================================
// ColorPickerForm (284x122) — live cursor-color sampler (50ms poll, F2)
// ===========================================================================

/// `timer1_Tick`/`KeyUp(F2)` result: cursor position + pixel as `0xRRGGBB`.
/// (`PlatformHost::get_pixel_rgb` already returns the post-`SwitchColorFormatBGRRGB`
/// 0xRRGGBB layout — no BGR swap needed here.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorSample {
    pub x: i32,
    pub y: i32,
    pub rgb: u32,
}

/// `timer1_Tick` body: sample the pixel under the cursor. `None` when the
/// host can't report the cursor position or the pixel (unsupported
/// backend — the C# WinApi calls never fail, ours can).
pub fn sample_cursor_pixel(host: &dyn PlatformHost) -> Option<ColorSample> {
    let (x, y) = host.get_cursor_pos()?;
    let rgb = host.get_pixel_rgb(x, y)?;
    Some(ColorSample { x, y, rgb })
}

fn rgb_to_color(rgb: u32) -> Color {
    Color::from_rgb_u8(
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    )
}

/// Write a [`ColorSample`] into the readout fields (`lblX`/`lblY` text +
/// `lblColor.BackColor`). `last-*` properties are only set by
/// [`confirm_color_picker`] — they record the committed F2 sample.
pub fn apply_color_sample_to_form(form: &ColorPickerForm, sample: &ColorSample) {
    form.set_cursor_x(sample.x.to_string().as_str().into());
    form.set_cursor_y(sample.y.to_string().as_str().into());
    form.set_sampled_color(rgb_to_color(sample.rgb));
}

/// `timer1_Tick` equivalent — poll once and update the form. Returns the
/// sample (or `None` when unsupported) so callers can also stash it.
pub fn poll_color_picker(form: &ColorPickerForm, host: &dyn PlatformHost) -> Option<ColorSample> {
    let sample = sample_cursor_pixel(host)?;
    apply_color_sample_to_form(form, &sample);
    Some(sample)
}

/// `ColorPickerForm_KeyUp` F2 path: re-sample at confirm time, write the
/// `last-*` props and return the committed `(x, y, rgb)`.
pub fn confirm_color_picker(
    form: &ColorPickerForm,
    host: &dyn PlatformHost,
) -> Option<ColorSample> {
    let sample = sample_cursor_pixel(host)?;
    apply_color_sample_to_form(form, &sample);
    form.set_last_x(sample.x);
    form.set_last_y(sample.y);
    form.set_last_rgb(sample.rgb as i32);
    Some(sample)
}

// ===========================================================================
// ImageOverlayForm — fullscreen rubber-band region select
// ===========================================================================

/// `SelectedRectangle` — normalized (x, y always the top-left) like the
/// Slint drag math (`min`/`abs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayRegion {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl OverlayRegion {
    /// `EditFindImageOverlayForm_MouseUp`: rectangle from the press point
    /// to the current cursor, normalized.
    pub fn from_drag(start: (f32, f32), current: (f32, f32)) -> Self {
        Self {
            x: start.0.min(current.0),
            y: start.1.min(current.1),
            width: (current.0 - start.0).abs(),
            height: (current.1 - start.1).abs(),
        }
    }

    /// C# `new Rectangle(0,0,0,0)` initial value — a click without drag.
    pub fn empty() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        }
    }
}

/// Rust knows the monitor metrics; size the overlay to the screen before
/// showing (the `.slint` defaults to 1920x1080).
pub fn apply_overlay_screen_size(form: &ImageOverlayForm, width: f32, height: f32) {
    form.set_screen_width(width);
    form.set_screen_height(height);
}

// ===========================================================================
// HotkeyBindDialog (520x400) — launcher-absent grid (display-only)
// ===========================================================================

/// One input triple for the bind grid (the C#-port dialog only *shows* the
/// rows; binding itself lives in the launcher).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyBindEntry {
    /// `.mcr` path ("Macro file" column).
    pub file: String,
    /// Windows VK code ("Hotkey" column; <=0 renders "None").
    pub vk: i32,
    /// Modifier flags Alt=1 Ctrl=2 Shift=4 Win=8 ("Modifiers" column).
    pub modifier: i32,
}

/// `Hotkey.ToString`-style modifier list for the "Modifiers" column —
/// same flag order as [`crate::hotkey::hotkey_string`] (Shift, Ctrl, Alt,
/// Windows), `"None"` when empty. Display-only; the port's grid never
/// edits bindings.
pub fn modifiers_display(modifier: i32) -> String {
    let mut parts = Vec::new();
    if modifier & MOD_SHIFT != 0 {
        parts.push("Shift");
    }
    if modifier & MOD_CTRL != 0 {
        parts.push("Ctrl");
    }
    if modifier & MOD_ALT != 0 {
        parts.push("Alt");
    }
    if modifier & MOD_WIN != 0 {
        parts.push("Windows");
    }
    if parts.is_empty() {
        "None".to_string()
    } else {
        parts.join("+")
    }
}

/// Build the `HotkeyBindRow` model: file verbatim, hotkey =
/// [`key_name`] (`"None"` when vk <= 0 like `Hotkey.Empty`), modifiers =
/// [`modifiers_display`].
pub fn hotkey_bind_rows(entries: &[HotkeyBindEntry]) -> Vec<HotkeyBindRow> {
    entries
        .iter()
        .map(|e| HotkeyBindRow {
            file: e.file.as_str().into(),
            hotkey: if e.vk <= 0 {
                "None".into()
            } else {
                key_name(e.vk).into()
            },
            modifiers: modifiers_display(e.modifier).into(),
        })
        .collect()
}

// ---- Slint wrapper --------------------------------------------------------

pub fn apply_hotkey_bind_rows(form: &HotkeyBindDialog, entries: &[HotkeyBindEntry]) {
    form.set_rows(ModelRc::new(VecModel::from(hotkey_bind_rows(entries))));
}

// ===========================================================================
// Ui.InputBox (380x130, MiscDialogs.cs) — generic text prompt
// ===========================================================================

/// `Interaction.InputBox` replacement state.
#[derive(Debug, Clone, PartialEq)]
pub struct InputBoxDraft {
    pub prompt_text: String,
    pub input_text: String,
    /// `def` argument — seeds `input_text`; kept as its own prop for compatibility
    /// (note: `default-text` is currently unbound in `misc_input_box.slint`,
    /// the edit binds `input-text` — set both).
    pub default_text: String,
    pub ok_text: String,
    pub cancel_text: String,
}

impl InputBoxDraft {
    /// `Ui.InputBox(owner, prompt, title, def)` — title is the window
    /// caption (set by the shell; the slint title is static "Input").
    pub fn new(prompt: &str, default: &str) -> Self {
        Self {
            prompt_text: prompt.to_string(),
            input_text: default.to_string(),
            default_text: default.to_string(),
            ok_text: "OK".to_string(),
            cancel_text: "Cancel".to_string(),
        }
    }
}

/// `dlg.ShowDialog() == DialogResult.OK ? tb.Text : null`.
pub fn input_box_result(accepted: bool, text: String) -> Option<String> {
    accepted.then_some(text)
}

// ---- Slint wrappers -------------------------------------------------------

pub fn input_box_draft_from_form(form: &InputBoxForm) -> InputBoxDraft {
    InputBoxDraft {
        prompt_text: form.get_prompt_text().to_string(),
        input_text: form.get_input_text().to_string(),
        default_text: form.get_default_text().to_string(),
        ok_text: form.get_ok_text().to_string(),
        cancel_text: form.get_cancel_text().to_string(),
    }
}

pub fn apply_input_box_draft_to_form(draft: &InputBoxDraft, form: &InputBoxForm) {
    form.set_prompt_text(draft.prompt_text.as_str().into());
    form.set_input_text(draft.input_text.as_str().into());
    form.set_default_text(draft.default_text.as_str().into());
    form.set_ok_text(draft.ok_text.as_str().into());
    form.set_cancel_text(draft.cancel_text.as_str().into());
}

// ===========================================================================
// UpdateProgress / UpdateFailForm — updater dialogs (no network here)
// ===========================================================================

/// `UpdateProgress` default caption text.
pub const UPDATE_PROGRESS_DEFAULT_STATUS: &str = "Downloading, please wait...";

pub fn apply_update_progress_status(form: &UpdateProgressForm, status: &str) {
    form.set_status_text(status.into());
}

/// `UpdateFailForm` radio: 0=CheckPricing (default), 1=Dismiss,
/// 2=EnterSerial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateFailChoice {
    CheckPricing,
    Dismiss,
    EnterSerial,
}

impl UpdateFailChoice {
    fn to_i32(self) -> i32 {
        match self {
            Self::CheckPricing => 0,
            Self::Dismiss => 1,
            Self::EnterSerial => 2,
        }
    }

    fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Dismiss,
            2 => Self::EnterSerial,
            _ => Self::CheckPricing,
        }
    }
}

/// `rbDismiss` -> `Settings.CheckForUpdates = false`; `rbCheckPricing` ->
/// opens the purchase URL (shell's job); `rbEnterSerial` -> `Register()`
/// (always `Invalid` under the stub — result discarded in C#).
pub fn update_fail_apply_choice(choice: UpdateFailChoice, settings: &mut Settings) {
    if choice == UpdateFailChoice::Dismiss {
        settings.check_for_updates = false;
    }
}

/// `btnOK_Click` read-back.
pub fn update_fail_draft_from_form(form: &UpdateFailForm) -> (UpdateFailChoice, String, String) {
    (
        UpdateFailChoice::from_i32(form.get_choice()),
        form.get_username().to_string(),
        form.get_serial().to_string(),
    )
}

pub fn apply_update_fail_to_form(
    form: &UpdateFailForm,
    choice: UpdateFailChoice,
    username: &str,
    serial: &str,
) {
    form.set_choice(choice.to_i32());
    form.set_username(username.into());
    form.set_serial(serial.into());
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(vk: i32, mods: HotkeyModifiers) -> HotkeyChord {
        HotkeyChord { vk, mods }
    }

    // ---------------- SettingsForm ---------------------------------------

    #[test]
    fn settings_round_trip_preserves_all_fields() {
        let mut s = Settings::default();
        s.playback_speed = 3;
        s.number_of_playbacks = 7;
        s.spy_mode = true;
        s.record_mouse_offsets = true;
        s.step_by_step_play_key = 0x71;
        s.hide_recording_confirmation = true;
        let draft = SettingsDraft::from_settings(&s);
        let mut back = Settings::default();
        draft.apply_to_settings(&mut back);
        // serde equality on the persisted shape (window geometry is
        // serde-skipped and untouched by the dialog).
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            serde_json::to_string(&back).unwrap()
        );
    }

    #[test]
    fn speed_position_mapping_matches_csharp() {
        // trackBar = 10 - PlaybackSpeed.
        assert_eq!(speed_position_from_playback_speed(5), 5);
        assert_eq!(speed_position_from_playback_speed(1), 9);
        assert_eq!(speed_position_from_playback_speed(9), 1);
        // btnOK_Click: Value==0 -> 9, else 10 - Value.
        assert_eq!(playback_speed_from_position(0), 9);
        assert_eq!(playback_speed_from_position(5), 5);
        assert_eq!(playback_speed_from_position(9), 1);
        // Out-of-range speeds clamp into the trackbar range (higher
        // speed -> lower slider position).
        assert_eq!(speed_position_from_playback_speed(0), SPEED_POSITION_MAX);
        assert_eq!(speed_position_from_playback_speed(12), SPEED_POSITION_MIN);
    }

    #[test]
    fn validate_hotkeys_reports_first_conflict_in_csharp_order() {
        let mut d = SettingsDraft::from_settings(&Settings::default());
        assert!(d.validate_hotkeys().is_ok());
        // pause_play == record -> first message.
        d.record = d.pause_play;
        let err = d.validate_hotkeys().unwrap_err();
        assert_eq!(
            err.message,
            "Sorry, you can't assign the same hotkey to 'Record' and 'Play/Pause'"
        );
        // step_by_step == pause_play (and record differs now).
        let mut d = SettingsDraft::from_settings(&Settings::default());
        d.step_by_step = d.pause_play;
        assert_eq!(
            d.validate_hotkeys().unwrap_err().message,
            "Sorry, you can't assign the same hotkey to 'Step-by-step play' and 'Play/Pause'"
        );
        // step_by_step == record.
        let mut d = SettingsDraft::from_settings(&Settings::default());
        d.step_by_step = d.record;
        assert_eq!(
            d.validate_hotkeys().unwrap_err().message,
            "Sorry, you can't assign the same hotkey to 'Record' and 'Step-by-step play'"
        );
        // pause_play == abort_play.
        let mut d = SettingsDraft::from_settings(&Settings::default());
        d.abort_play = d.pause_play;
        assert_eq!(
            d.validate_hotkeys().unwrap_err().message,
            "Sorry, you can't assign the same hotkey to 'Abort playback' and 'Play/Pause'"
        );
        // record == abort_rec.
        let mut d = SettingsDraft::from_settings(&Settings::default());
        d.abort_rec = d.record;
        assert_eq!(
            d.validate_hotkeys().unwrap_err().message,
            "Sorry, you can't assign the same hotkey to 'Record' and 'Abort record'"
        );
        // Same vk but different modifiers is NOT a conflict.
        let mut d = SettingsDraft::from_settings(&Settings::default());
        d.abort_rec = chord(d.record.vk, HotkeyModifiers::ALT);
        assert!(d.validate_hotkeys().is_ok());
        // commit applies on success and leaves settings untouched on
        // conflict.
        let mut d = SettingsDraft::from_settings(&Settings::default());
        d.pause_play = chord(0x70, HotkeyModifiers::CONTROL | HotkeyModifiers::SHIFT);
        let mut s = Settings::default();
        d.commit(&mut s).unwrap();
        assert_eq!(s.pause_play_key, 0x70);
        let mut d2 = SettingsDraft::from_settings(&s);
        d2.record = d2.pause_play;
        let before = serde_json::to_string(&s).unwrap();
        assert!(d2.commit(&mut s).is_err());
        assert_eq!(serde_json::to_string(&s).unwrap(), before);
    }

    #[test]
    fn commit_writes_hotkey_mods_as_flags() {
        let mut d = SettingsDraft::from_settings(&Settings::default());
        d.pause_play = chord(0x70, HotkeyModifiers::CONTROL | HotkeyModifiers::SHIFT);
        let mut s = Settings::default();
        d.commit(&mut s).unwrap();
        assert_eq!(s.pause_play_key, 0x70);
        assert_eq!(
            s.pause_play_key_mod,
            HotkeyModifiers::CONTROL | HotkeyModifiers::SHIFT
        );
    }

    // ---------------- PromptForm -----------------------------------------

    #[test]
    fn prompt_specs_match_call_sites() {
        let find = PromptSpec::for_find();
        assert_eq!(find.mode, PromptMode::String);
        assert_eq!(
            find.prompt_text,
            "Enter label, filename, window-title, coordinates, anything"
        );
        // FindCommand is the only caller setting promptForm.Text.
        assert_eq!(find.window_title, "Find command");
        // Other prompts leave the title tracking PromptText (C# setter
        // writes both lblPrompt.Text and this.Text).
        assert!(PromptSpec::for_bulk_coord_delta(true)
            .window_title
            .is_empty());
        let bulk = PromptSpec::for_bulk_coord_delta(true);
        assert_eq!(bulk.mode, PromptMode::Integer);
        assert_eq!(bulk.min_value, -2000);
        assert_eq!(bulk.max_value, 2000);
        assert!(bulk.prompt_text.contains("X-coordinate"));
        let play = PromptSpec::for_play_count();
        assert_eq!(play.ok_button_text, "Play");
        let pb = PromptSpec::for_playback_string("msg", true);
        assert_eq!(pb.mode, PromptMode::StringMultiLine);
    }

    #[test]
    fn prompt_int_result_clamps_to_range() {
        let mut spec = PromptSpec::for_bulk_coord_delta(false);
        spec.int_value = 99999;
        assert_eq!(spec.int_result(), 2000);
        spec.int_value = -99999;
        assert_eq!(spec.int_result(), -2000);
        spec.int_value = 42;
        assert_eq!(spec.int_result(), 42);
    }

    // ---------------- ScheduleForm ---------------------------------------

    #[test]
    fn first_run_parse_format_round_trip() {
        let text = "2024-02-29  13:45";
        let dt = FirstRunDateTime::parse(text).unwrap();
        assert_eq!(dt.year, 2024);
        assert_eq!(dt.month, 2);
        assert_eq!(dt.day, 29); // leap day valid
        assert_eq!(dt.format(), text);
        // Single space also parses (tolerant input).
        assert!(FirstRunDateTime::parse("2024-01-05 09:30").is_some());
        // Invalid dates rejected.
        assert!(FirstRunDateTime::parse("2023-02-29 10:00").is_none());
        assert!(FirstRunDateTime::parse("2024-13-01 10:00").is_none());
        assert!(FirstRunDateTime::parse("2024-01-01 24:00").is_none());
        assert!(FirstRunDateTime::parse("not a date").is_none());
        assert!(FirstRunDateTime::parse("2024-01-01").is_none());
        assert!(FirstRunDateTime::parse("2024-01-01 10:00 extra").is_none());
    }

    #[test]
    fn weekday_matches_known_dates() {
        // 2024-01-01 was a Monday; 1970-01-01 Thursday.
        let mon = FirstRunDateTime {
            year: 2024,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
        };
        assert_eq!(mon.day_of_week(), 1);
        let thu = FirstRunDateTime {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
        };
        assert_eq!(thu.day_of_week(), 4);
    }

    fn spec_for(f: ScheduleFrequency) -> ScheduleSpec {
        ScheduleSpec {
            frequency: f,
            hours: 2,
            minutes: 30,
            first_run: FirstRunDateTime {
                year: 2024,
                month: 3,
                day: 15, // Friday
                hour: 9,
                minute: 5,
            },
        }
    }

    #[test]
    fn schtasks_args_match_csharp_format() {
        let path = "/tmp/demo.mcr";
        let exe = "/opt/openrecorder";
        // Daily: /sc DAILY /st HH:mm.
        let args = spec_for(ScheduleFrequency::Daily)
            .schtasks_args(path, exe)
            .unwrap();
        assert_eq!(
            args,
            "/create /tn \"demo.mcr - Macro\" /tr \"\\\"/opt/openrecorder\\\" \\\"/tmp/demo.mcr\\\" /a /c\" /sc DAILY /st 09:05 /f /rl HIGHEST"
        );
        // Weekly: day-of-week of 2024-03-15 = FRI.
        let args = spec_for(ScheduleFrequency::Weekly)
            .schtasks_args(path, exe)
            .unwrap();
        assert!(args.contains("/sc WEEKLY /d FRI /st 09:05"), "{args}");
        // Monthly: /d <day> /m *.
        let args = spec_for(ScheduleFrequency::Monthly)
            .schtasks_args(path, exe)
            .unwrap();
        assert!(args.contains("/sc MONTHLY /d 15 /m * /st 09:05"), "{args}");
        // One time: /sc ONCE /st .. /sd yyyy/MM/dd.
        let args = spec_for(ScheduleFrequency::OneTime)
            .schtasks_args(path, exe)
            .unwrap();
        assert!(args.contains("/sc ONCE /st 09:05 /sd 2024/03/15"), "{args}");
        // Every with minutes>0 -> MINUTE /mo h*60+m.
        let args = spec_for(ScheduleFrequency::Every)
            .schtasks_args(path, exe)
            .unwrap();
        assert!(args.contains("/sc MINUTE /mo 150 /st 09:05"), "{args}");
        // Every with minutes==0 -> HOURLY /mo max(1,h).
        let mut spec = spec_for(ScheduleFrequency::Every);
        spec.minutes = 0;
        spec.hours = 0;
        let args = spec.schtasks_args(path, exe).unwrap();
        assert!(args.contains("/sc HOURLY /mo 1 /st 09:05"), "{args}");
    }

    #[test]
    fn schedule_requires_saved_file_and_valid_date() {
        let spec = spec_for(ScheduleFrequency::Daily);
        assert_eq!(
            spec.validate("").unwrap_err(),
            ScheduleError::MissingMacroFile
        );
        assert_eq!(
            spec.validate("   ").unwrap_err(),
            ScheduleError::MissingMacroFile
        );
        assert!(spec.validate("/tmp/x.mcr").is_ok());
        // Draft with unparseable text fails; valid text round-trips.
        let mut draft = ScheduleDraft::from_spec(&spec, "/tmp/x.mcr");
        draft.first_run_text = "garbage".into();
        assert_eq!(draft.to_spec().unwrap_err(), ScheduleError::InvalidFirstRun);
        let ok = ScheduleDraft::from_spec(&spec, "/tmp/x.mcr");
        assert_eq!(ok.to_spec().unwrap(), *(&spec));
    }

    // ---------------- WelcomeForm ----------------------------------------

    #[test]
    fn welcome_recent_files_capped_at_five() {
        let files: Vec<String> = (0..8).map(|i| format!("f{i}.mcr")).collect();
        let draft = WelcomeDraft::from_recent_files(&files);
        assert_eq!(draft.recent_files.len(), MAX_RECENT_FILES);
        assert_eq!(draft.recent_files[0], "f0.mcr");
    }

    #[test]
    fn welcome_disable_startup_commits_on_any_close() {
        let mut s = Settings::default();
        let draft = WelcomeDraft {
            recent_files: vec![],
            disable_startup: true,
        };
        draft.commit_disable_startup(&mut s);
        assert!(s.disable_startup_screen);
    }

    // ---------------- About / Trial --------------------------------------

    #[test]
    fn about_is_unregistered_under_stub() {
        assert_eq!(about_description_text(None), "UNREGISTERED");
        assert_eq!(
            about_description_text(Some("Jane")),
            "Registered to: \nJane"
        );
        // C# ctor shows the assembly version, not the designer "2.2.2.2".
        assert_eq!(ABOUT_VERSION_TEXT, "0.1.0.0");
        // Stub: verify is never OK, register never succeeds.
        assert_eq!(
            license_verify_serial(Some("x")),
            LicenseVerify::NotRegistered
        );
        assert_eq!(license_register("u", "s"), LicenseVerify::Invalid);
    }

    #[test]
    fn trial_view_matches_ctor_branches() {
        // Serial-expired branch.
        let v = trial_view(40, true);
        assert!(v.show_serial_expired && !v.evaluate_enabled && v.trial_note.is_empty());
        // Trial-expired branch.
        let v = trial_view(0, false);
        assert!(v.show_trial_expired && !v.evaluate_enabled);
        // Normal: " You have 40 trial days left."
        let v = trial_view(TRIAL_LENGTH_DAYS, false);
        assert_eq!(v.trial_note, " You have 40 trial days left.");
        assert!(v.evaluate_enabled);
        // help.register disables Evaluate.
        let v = register_trial_view();
        assert!(!v.evaluate_enabled);
        assert!(v.trial_note.contains("40 trial days"));
    }

    // ---------------- BulkEditTimeouts ------------------------------------

    #[test]
    fn bulk_mode_mapping_round_trips() {
        for (idx, mode) in [
            (0, DelayResetMode::All),
            (1, DelayResetMode::NotLess),
            (2, DelayResetMode::NotGreater),
        ] {
            assert_eq!(delay_mode_from_dialog(idx), mode);
            assert_eq!(delay_mode_to_dialog(mode), idx);
        }
        assert_eq!(delay_mode_from_dialog(99), DelayResetMode::All);
        let draft = BulkTimeoutsDraft {
            mode: 2,
            milliseconds: 500,
        };
        assert_eq!(draft.to_result(), (DelayResetMode::NotGreater, 500));
    }

    // ---------------- Exception / ColorPicker / Overlay -------------------

    struct TestHost {
        cursor: Option<(i32, i32)>,
        pixel: Option<u32>,
        clipboard: Mutex<Vec<String>>,
    }

    impl Default for TestHost {
        fn default() -> Self {
            Self {
                cursor: Some((10, 20)),
                pixel: Some(0xA1B2C3),
                clipboard: Mutex::new(Vec::new()),
            }
        }
    }

    impl PlatformHost for TestHost {
        fn get_cursor_pos(&self) -> Option<(i32, i32)> {
            self.cursor
        }
        fn get_pixel_rgb(&self, _x: i32, _y: i32) -> Option<u32> {
            self.pixel
        }
        fn clipboard_set_text(&self, text: &str) {
            self.clipboard.lock().unwrap().push(text.to_string());
        }
    }

    #[test]
    fn exception_copy_details_sets_clipboard() {
        let host = TestHost::default();
        exception_copy_details(&host, "boom\ntrace");
        assert_eq!(host.clipboard.lock().unwrap().as_slice(), ["boom\ntrace"]);
        let mut enabled = true;
        exception_mark_copied(&mut enabled);
        assert!(!enabled);
    }

    #[test]
    fn color_sample_reads_cursor_pixel() {
        let host = TestHost::default();
        let s = sample_cursor_pixel(&host).unwrap();
        assert_eq!(
            s,
            ColorSample {
                x: 10,
                y: 20,
                rgb: 0xA1B2C3
            }
        );
        // No cursor -> None.
        let host2 = TestHost {
            cursor: None,
            ..Default::default()
        };
        assert!(sample_cursor_pixel(&host2).is_none());
        let host3 = TestHost {
            pixel: None,
            ..Default::default()
        };
        assert!(sample_cursor_pixel(&host3).is_none());
    }

    #[test]
    fn overlay_region_normalizes_drag_direction() {
        // Drag up-left.
        let r = OverlayRegion::from_drag((100.0, 100.0), (40.0, 30.0));
        assert_eq!(
            r,
            OverlayRegion {
                x: 40.0,
                y: 30.0,
                width: 60.0,
                height: 70.0
            }
        );
        // Drag down-right.
        let r = OverlayRegion::from_drag((10.0, 20.0), (110.0, 220.0));
        assert_eq!(r.width, 100.0);
        assert_eq!(r.height, 200.0);
        assert_eq!(OverlayRegion::empty().width, 0.0);
    }

    // ---------------- HotkeyBind / InputBox --------------------------------

    #[test]
    fn hotkey_bind_rows_format_columns() {
        let rows = hotkey_bind_rows(&[
            HotkeyBindEntry {
                file: "/a/b.mcr".into(),
                vk: 0x58,
                modifier: MOD_CTRL | MOD_ALT,
            },
            HotkeyBindEntry {
                file: "/c.mcr".into(),
                vk: 0,
                modifier: 0,
            },
        ]);
        assert_eq!(rows[0].file.as_str(), "/a/b.mcr");
        assert_eq!(rows[0].hotkey.as_str(), "X");
        assert_eq!(rows[0].modifiers.as_str(), "Ctrl+Alt");
        assert_eq!(rows[1].hotkey.as_str(), "None");
        assert_eq!(rows[1].modifiers.as_str(), "None");
        assert_eq!(modifiers_display(MOD_SHIFT | MOD_WIN), "Shift+Windows");
    }

    #[test]
    fn input_box_result_and_defaults() {
        let d = InputBoxDraft::new("prompt", "def");
        assert_eq!(d.input_text, "def");
        assert_eq!(d.ok_text, "OK");
        assert_eq!(d.cancel_text, "Cancel");
        assert_eq!(input_box_result(true, "v".into()), Some("v".into()));
        assert_eq!(input_box_result(false, "v".into()), None);
    }

    // ---------------- Update dialogs --------------------------------------

    #[test]
    fn update_fail_dismiss_disables_update_checks() {
        let mut s = Settings::default();
        s.check_for_updates = true;
        update_fail_apply_choice(UpdateFailChoice::Dismiss, &mut s);
        assert!(!s.check_for_updates);
        let mut s = Settings::default();
        update_fail_apply_choice(UpdateFailChoice::CheckPricing, &mut s);
        assert!(s.check_for_updates);
        update_fail_apply_choice(UpdateFailChoice::EnterSerial, &mut s);
        assert!(s.check_for_updates);
    }

    use std::sync::Mutex;
}
