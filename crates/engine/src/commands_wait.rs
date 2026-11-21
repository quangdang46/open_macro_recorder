//! Ports of the REPEAT command and the WAIT family:
//! `RepeatCommand` + `WaitForUserCommand` (ScreenCommands.cs) and
//! `WaitForWindowCommand` + `WaitForProcessCommand` + `WaitForCursorCommand`
//! (SimpleCommands.cs). `EndRepeatCommand` lives in `commands::flow`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rand::Rng;

use crate::command::{
    parse_integer, pause_execution, CommandContext, CommandKind, ItemColor, MacroCommand,
    RepeatState,
};
use crate::host::{PlatformHost, PlaybackHost};
use crate::primitives::keys_representation;
use crate::primitives::HotkeyModifiers;

/// Port of `RepeatCommand`. Runtime loop state lives in `RepeatState` on
/// `CommandContext::repeaters` (the C# keeps it on the command object).
pub struct RepeatCommand {
    /// `RepeatCount` — the fixed count, or 0 while a dynamic mode is active
    /// (the mode setters zero it, like the C# property setters).
    pub repeat_count: i64,
    prompt_number_repeats: bool,
    clipboard_number_repeats: bool,
    /// `PromptText` — written RAW into `to_line` (the C# does not escape it,
    /// so an embedded `" : "` corrupts the round-trip; preserved flaw).
    pub prompt_text: String,
    random_number_repeats: bool,
    /// `RandomRepeatsUpperLimit` — random count is `rand(0, upper + 1)`
    /// inclusive, i.e. `0..=upper`.
    pub random_repeats_upper_limit: i64,
}

impl Default for RepeatCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl RepeatCommand {
    pub fn new() -> Self {
        Self {
            repeat_count: 0,
            prompt_number_repeats: false,
            clipboard_number_repeats: false,
            prompt_text: "Enter the number of iterations:".to_string(),
            random_number_repeats: false,
            random_repeats_upper_limit: 0,
        }
    }

    pub fn prompt_number_repeats(&self) -> bool {
        self.prompt_number_repeats
    }
    pub fn clipboard_number_repeats(&self) -> bool {
        self.clipboard_number_repeats
    }
    pub fn random_number_repeats(&self) -> bool {
        self.random_number_repeats
    }

    /// C# `PromptNumberRepeats` setter: setting true zeroes `RepeatCount`.
    pub fn set_prompt_number_repeats(&mut self, value: bool) {
        self.prompt_number_repeats = value;
        if value {
            self.repeat_count = 0;
        }
    }
    /// C# `ClipboardNumberRepeats` setter.
    pub fn set_clipboard_number_repeats(&mut self, value: bool) {
        self.clipboard_number_repeats = value;
        if value {
            self.repeat_count = 0;
        }
    }
    /// C# `RandomNumberRepeats` setter.
    pub fn set_random_number_repeats(&mut self, value: bool) {
        self.random_number_repeats = value;
        if value {
            self.repeat_count = 0;
        }
    }
}

impl MacroCommand for RepeatCommand {
    fn process(&mut self, ctx: &mut CommandContext) -> Option<usize> {
        // C# `RepeatersStack.Push(this)` is the FIRST statement of
        // ProcessCommand — before the count is resolved — so a throw in
        // resolution leaves the command on the stack with RepeatCount
        // still at its setter-written value (0 for the dynamic modes).
        // Push first, then write the resolved count into the pushed
        // state — a throw in resolution leaves the phantom entry like
        // the C# (the stack holds the command, count still at its
        // setter-written value).
        //
        // The C# stack holds the COMMAND OBJECT itself, so every entry
        // pushed for the same REPEAT shares `mInternalLoopCounter` and
        // `RepeatCount`. A GOTO back-edge can re-execute REPEAT while an
        // entry is still live (reachable when the repeat has no
        // ENDOREPEAT, so `GotoCommand`'s `num != 0` pop guard doesn't
        // fire) — the new entry must INHERIT the live counter, not
        // start at 0. `EndRepeatCommand`/`GotoCommand`/`ExitLoopCommand`
        // propagate mutations back to same-`command_index` siblings to
        // emulate the sharing.
        let iteration = ctx
            .repeaters
            .iter()
            .find(|r| r.command_index == ctx.index)
            .map(|r| r.iteration)
            .unwrap_or(0);
        ctx.repeaters.push(RepeatState {
            command_index: ctx.index,
            repeat_count: self.repeat_count,
            iteration,
        });
        // Resolved once per REPEAT execution — mirrors the C# assigning
        // RepeatCount inside ProcessCommand.
        if self.prompt_number_repeats {
            // C# `PromptForm` NumericUpDown always opens at Value=1 and
            // `PromptForValue` ignores the dialog result — OK-without-edit
            // yields 1, not 0.
            self.repeat_count = ctx.playback.prompt_int(&self.prompt_text, 1) as i64;
        } else if self.clipboard_number_repeats {
            if let Some(text) = ctx.host.clipboard_get_text() {
                if let Some(v) = parse_integer(&text) {
                    self.repeat_count = v;
                }
            }
        } else if self.random_number_repeats {
            // C# `new Random().Next(0, upper + 1)` throws
            // ArgumentOutOfRangeException when `upper + 1` (unchecked
            // int — i32::MAX wraps to i32::MIN) is not > 0, i.e. for
            // upper < -1 AND for upper == i32::MAX. Values above
            // i32::MAX can't exist in C# (`int.Parse` overflows at parse
            // time); treat them as the same error rather than letting
            // the i64 field wrap into a multi-billion-iteration range.
            let upper = self.random_repeats_upper_limit;
            if upper < -1 || upper >= i32::MAX as i64 {
                ctx.playback.show_message(&format!(
                    "Error executing command '{}':\nparsing \"REPEAT\": random upper limit must be greater than or equal to -1",
                    self.command_name()
                ));
                return None;
            }
            self.repeat_count = rand::rng().random_range(0..=upper.max(0));
        }
        // `RepeatCount` lives on the shared C# command object — the
        // resolved count is visible to EVERY live stack entry pushed for
        // this REPEAT, so mirror it across all of them (not just the
        // top, which may not even be this command's entry after a
        // nested push... it always is here, but the C# semantics are
        // per-command, not per-entry).
        for r in ctx.repeaters.iter_mut() {
            if r.command_index == ctx.index {
                r.repeat_count = self.repeat_count;
            }
        }
        None
    }

    fn command_name(&self) -> &'static str {
        "REPEAT"
    }

    fn describe(&self) -> Vec<String> {
        // C# `FormatListItemInternal` always shows `RepeatCount`; the mode
        // setters zero it, so dynamic modes display "0" until playback
        // resolves the count (which mutates the same property).
        vec!["REPEAT".to_string(), self.repeat_count.to_string()]
    }

    fn to_line(&self) -> String {
        format!(
            "REPEAT : {} : {} : {} : {} : {} : {}",
            self.repeat_count,
            self.prompt_number_repeats as i32,
            self.clipboard_number_repeats as i32,
            self.prompt_text,
            self.random_number_repeats as i32,
            self.random_repeats_upper_limit
        )
    }

    fn kind(&self) -> CommandKind {
        CommandKind::Repeat
    }

    // ---- EditRepeatForm dialog accessors (batch 4) ----

    fn edit_dialog_fields(&self) -> Option<crate::command::EditDialogFields> {
        Some(crate::command::EditDialogFields::Repeat(
            crate::command::RepeatDialogFields {
                repeat_count: self.repeat_count,
                prompt_number_repeats: self.prompt_number_repeats(),
                clipboard_number_repeats: self.clipboard_number_repeats(),
                prompt_text: self.prompt_text.clone(),
                random_number_repeats: self.random_number_repeats(),
                random_repeats_upper_limit: self.random_repeats_upper_limit,
            },
        ))
    }

    fn apply_edit_dialog_fields(&mut self, fields: &crate::command::EditDialogFields) {
        // C# SaveCommand order: RepeatCount first, then the mode
        // properties — their setters zero RepeatCount when enabled, so a
        // dynamic mode always stores count 0 like the original.
        if let crate::command::EditDialogFields::Repeat(f) = fields {
            self.repeat_count = f.repeat_count;
            self.set_prompt_number_repeats(f.prompt_number_repeats);
            self.set_clipboard_number_repeats(f.clipboard_number_repeats);
            self.prompt_text = f.prompt_text.clone();
            self.set_random_number_repeats(f.random_number_repeats);
            self.random_repeats_upper_limit = f.random_repeats_upper_limit;
        }
    }
}

/// Port of `WaitForUserCommand`. `pause_in_milliseconds` is stored
/// `Math.Abs`'d — the C# parser applies `Math.Abs(int.Parse(array[4]))`
/// at load time, so `to_line` serializes the positive value.
pub struct WaitForUserCommand {
    /// `WaitForAnything` — default true (any input resumes).
    pub wait_for_anything: bool,
    /// `Key` — VK code of the resume hotkey. Default 88 ('X').
    pub key: i32,
    /// `Modifiers` — default Alt|Control.
    pub modifiers: HotkeyModifiers,
    /// `PauseInMilliseconds` — 0 waits forever.
    pub pause_in_milliseconds: i64,
}

impl Default for WaitForUserCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl WaitForUserCommand {
    pub fn new() -> Self {
        Self {
            wait_for_anything: true,
            key: 88, // 'X'
            modifiers: HotkeyModifiers::ALT | HotkeyModifiers::CONTROL,
            pause_in_milliseconds: 0,
        }
    }
}

impl MacroCommand for WaitForUserCommand {
    fn process(&mut self, ctx: &mut CommandContext) -> Option<usize> {
        let return_flow = Arc::new(AtomicBool::new(false));
        let abort_macro = Arc::new(AtomicBool::new(false));

        ctx.playback.pause_play_wait_for_user();
        // Drop stale deferred unregisters from a panicked previous wait
        // on this worker thread — they must not fire under a new owner.
        crate::command::clear_wait_user_pending_unregisters();

        let mut watch = None;
        // `(resume_registered, abort_registered)` for the
        // non-WaitForAnything branch — C# guards each tail unregister
        // with the Hotkey's own `Registered` flag.
        let mut registered = None;
        if self.wait_for_anything {
            let flag = return_flow.clone();
            watch = ctx.host.watch_any_input(Box::new(move || {
                flag.store(true, Ordering::SeqCst);
            }));
        } else {
            // Original skips the wait entirely when the hotkey can't register.
            // `key <= 0` can never register (C# `Hotkey.Empty`/`Register`
            // throws → `GetCanRegister` false; Windows `RegisterHotKey`
            // fails) — macOS `try_register_hotkey` would otherwise accept
            // the dead chord and wait forever.
            let flag = return_flow.clone();
            let ok = self.key > 0
                && ctx.host.try_register_hotkey(
                    self.key,
                    self.modifiers,
                    Box::new(move || {
                        flag.store(true, Ordering::SeqCst);
                    }),
                );
            if !ok {
                // C# sets `_returnFlow = true` and FALLS THROUGH to the
                // unregister + PauseExecution(100) + ResumePlayWaitForUser
                // tail — it does not return early.
                return_flow.store(true, Ordering::SeqCst);
            }
            // C# registers the abort hotkey unconditionally in the
            // non-WaitForAnything branch — even when the resume chord
            // failed to register. But `GetCanRegister` returns false for
            // an empty chord (`Hotkey.Empty` -> `Register` throws
            // NotSupportedException), so `AbortPlayKey == 0` never
            // registers — same guard as the resume chord above
            // (`> 0`, not `!= 0`: macOS accepts any vk including 0).
            let abort_flag = abort_macro.clone();
            let resume_flag = return_flow.clone();
            let abort_registered = ctx.settings.abort_play_key > 0
                && ctx.host.try_register_hotkey(
                    ctx.settings.abort_play_key,
                    ctx.settings.abort_play_key_mod,
                    Box::new(move || {
                        abort_flag.store(true, Ordering::SeqCst);
                        resume_flag.store(true, Ordering::SeqCst);
                    }),
                );
            registered = Some((ok, abort_registered));
        }

        // C# reads `PauseInMilliseconds` raw here — a negative value makes
        // `elapsed < timeout` false immediately (the parser already abs'd
        // file-loaded values; programmatic negatives exit like the C#).
        let timeout = self.pause_in_milliseconds;
        let start = ctx.host.tick_count();
        while !return_flow.load(Ordering::SeqCst)
            && (timeout == 0 || ctx.host.tick_count() - start < timeout)
            && !ctx.playback.is_stopped()
        {
            ctx.pause(100, 0);
        }

        // `watch` drops here (RAII stop), like the C# Dispose.
        drop(watch);
        // Original unregisters only its own wait hotkeys; the playback
        // abort/pause hotkeys are restored by ResumePlayWaitForUser.
        // C# guards each with `if (_hotkey.Registered)` — unregistering
        // a chord we failed to register could remove ANOTHER owner's
        // hotkey (unregister is chord-scoped, not per-instance).
        if !self.wait_for_anything {
            if let Some((resume_ok, abort_ok)) = registered {
                // C# unregisters the ABORT chord first, then the resume
                // chord (`WaitForUserCommand.cs:87-94`). The actual
                // unregister is DEFERRED: this command can't reach the
                // engine's `hotkey_ops` mutex through `CommandContext`,
                // so the chords are recorded and `resume_play_wait_for_user`
                // below drains them inside `hotkey_ops` together with
                // the playback-chord re-arm — a raw unregister here could
                // remove a concurrently re-registered engine chord while
                // its slot still claims it armed. (Timing note: the
                // chords therefore stay live through the C#'s
                // `PauseExecution(100)` — a press in that window now
                // also sets the flag, a benign superset of the C#.)
                if abort_ok {
                    crate::command::defer_wait_user_unregister(
                        ctx.settings.abort_play_key,
                        ctx.settings.abort_play_key_mod,
                    );
                }
                if resume_ok {
                    crate::command::defer_wait_user_unregister(self.key, self.modifiers);
                }
            }
        }
        // C# calls PauseExecution(100) without a playback host: no stop check.
        pause_execution(100, 0, None);
        ctx.playback.resume_play_wait_for_user();
        if abort_macro.load(Ordering::SeqCst) {
            ctx.playback.stop_playback();
        }
        None
    }

    fn command_name(&self) -> &'static str {
        "WAIT FOR USER"
    }

    fn describe(&self) -> Vec<String> {
        // C# calls `Hotkey.GetStringRepresentation` directly — no
        // `Empty -> "(none)"` shortcut (unlike `Hotkey.ToString`).
        let hotkey = if self.wait_for_anything {
            "any".to_string()
        } else {
            keys_representation(self.key, self.modifiers)
        };
        vec![
            "WAIT FOR USER".to_string(),
            hotkey,
            self.pause_in_milliseconds.to_string(),
        ]
    }

    fn to_line(&self) -> String {
        format!(
            "WAIT FOR USER : {} : {} : {} : {}",
            self.key, self.modifiers.0, self.wait_for_anything as i32, self.pause_in_milliseconds
        )
    }

    // ---- EditWaitForUserForm dialog accessors (batch 1) ----

    fn edit_dialog_fields(&self) -> Option<crate::command::EditDialogFields> {
        Some(crate::command::EditDialogFields::WaitForUser(
            crate::command::WaitForUserDialogFields {
                wait_for_anything: self.wait_for_anything,
                key: self.key,
                modifiers: self.modifiers,
                pause_in_milliseconds: self.pause_in_milliseconds,
            },
        ))
    }

    fn apply_edit_dialog_fields(&mut self, fields: &crate::command::EditDialogFields) {
        if let crate::command::EditDialogFields::WaitForUser(f) = fields {
            self.pause_in_milliseconds = f.pause_in_milliseconds;
            self.wait_for_anything = f.wait_for_anything;
            if !f.wait_for_anything {
                self.key = f.key;
                self.modifiers = f.modifiers;
            }
        }
    }
}

/// Escape a window/process caption for `to_line` — the C# only replaces
/// `" : "` with `" :: "` here (not the full `escape_text` chain).
fn escape_caption(s: &str) -> String {
    s.replace(" : ", " :: ")
}

/// Shared poll loop for WAIT FOR / WAIT FOR PROCESS: sleep in 500ms slices
/// while the existence check disagrees with the target, the timeout
/// hasn't elapsed and playback isn't stopped.
fn wait_loop(
    host: &dyn PlatformHost,
    playback: &dyn PlaybackHost,
    timeout_ms: i64,
    target: bool,
    mut check: impl FnMut(&dyn PlatformHost) -> bool,
) {
    // Raw `PauseInMilliseconds` like the C# — a negative timeout fails the
    // `elapsed < timeout` test immediately instead of waiting |timeout|.
    let timeout = timeout_ms;
    let start = host.tick_count();
    while (timeout == 0 || host.tick_count() - start < timeout)
        && check(host) != target
        && !playback.is_stopped()
    {
        pause_execution(500, 0, Some(playback));
    }
}

/// Port of `WaitForWindowCommand` (`WAIT FOR : ...`). `command_name` stays
/// "WAIT FOR WINDOW" like the C#, but `to_line` writes the `WAIT FOR` token.
pub struct WaitForWindowCommand {
    pub window_caption: String,
    /// `Exists` — wait for appear (true) or disappear (false). Default true.
    pub exists: bool,
    /// `PauseInMilliseconds` — stored `Math.Abs`'d (the C# parser abses at load).
    pub pause_in_milliseconds: i64,
    pub treat_as_regex: bool,
}

impl Default for WaitForWindowCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl WaitForWindowCommand {
    pub fn new() -> Self {
        Self {
            window_caption: String::new(),
            exists: true,
            pause_in_milliseconds: 0,
            treat_as_regex: false,
        }
    }
}

impl MacroCommand for WaitForWindowCommand {
    fn process(&mut self, ctx: &mut CommandContext) -> Option<usize> {
        let caption = self.window_caption.clone();
        let regex = self.treat_as_regex;
        wait_loop(
            ctx.host,
            &*ctx.playback,
            self.pause_in_milliseconds,
            self.exists,
            move |h| h.window_exists(&caption, regex),
        );
        None
    }

    fn command_name(&self) -> &'static str {
        "WAIT FOR WINDOW"
    }

    fn describe(&self) -> Vec<String> {
        vec![
            "WAIT FOR WINDOW".to_string(),
            self.window_caption.clone(),
            if self.exists { "appear" } else { "disappear" }.to_string(),
        ]
    }

    fn to_line(&self) -> String {
        format!(
            "WAIT FOR : {} : {} : {} : {}",
            escape_caption(&self.window_caption),
            if self.exists { "appear" } else { "disappear" },
            self.pause_in_milliseconds,
            self.treat_as_regex as i32
        )
    }

    // ---- EditWaitForWindowForm dialog accessors (batch 1) ----

    fn edit_dialog_fields(&self) -> Option<crate::command::EditDialogFields> {
        Some(crate::command::EditDialogFields::WaitForWindow(
            crate::command::WaitForWindowDialogFields {
                window_caption: self.window_caption.clone(),
                exists: self.exists,
                pause_in_milliseconds: self.pause_in_milliseconds,
                treat_as_regex: self.treat_as_regex,
            },
        ))
    }

    fn apply_edit_dialog_fields(&mut self, fields: &crate::command::EditDialogFields) {
        if let crate::command::EditDialogFields::WaitForWindow(f) = fields {
            self.window_caption = f.window_caption.clone();
            self.exists = f.exists;
            self.pause_in_milliseconds = f.pause_in_milliseconds;
            self.treat_as_regex = f.treat_as_regex;
        }
    }
}

/// Port of `WaitForProcessCommand` (`WAIT FOR PROCESS : ...`).
pub struct WaitForProcessCommand {
    pub process_name: String,
    /// `Exists` — wait for appear (true) or disappear (false). Default true.
    pub exists: bool,
    /// `PauseInMilliseconds` — stored `Math.Abs`'d (the C# parser abses at load).
    pub pause_in_milliseconds: i64,
    pub treat_as_regex: bool,
}

impl Default for WaitForProcessCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl WaitForProcessCommand {
    pub fn new() -> Self {
        Self {
            process_name: String::new(),
            exists: true,
            pause_in_milliseconds: 0,
            treat_as_regex: false,
        }
    }
}

impl MacroCommand for WaitForProcessCommand {
    fn process(&mut self, ctx: &mut CommandContext) -> Option<usize> {
        // C# calls `IfProcessExistsCommand.FindProcessByName(ProcessName,
        // TreatAsRegex)` directly — the shared matcher strips ONE
        // trailing ".exe" itself for every pass, so the RAW name goes
        // through unchanged in both modes (pre-stripping here would
        // double-strip "foo.exe.exe" and diverge in regex mode).
        let name = self.process_name.clone();
        let regex = self.treat_as_regex;
        wait_loop(
            ctx.host,
            &*ctx.playback,
            self.pause_in_milliseconds,
            self.exists,
            move |h| h.process_exists(&name, regex),
        );
        None
    }

    fn command_name(&self) -> &'static str {
        "WAIT FOR PROCESS"
    }

    fn describe(&self) -> Vec<String> {
        vec!["WAIT FOR PROCESS".to_string(), self.process_name.clone()]
    }

    fn to_line(&self) -> String {
        format!(
            "WAIT FOR PROCESS : {} : {} : {} : {}",
            escape_caption(&self.process_name),
            if self.exists { "appear" } else { "disappear" },
            self.pause_in_milliseconds,
            self.treat_as_regex as i32
        )
    }

    // ---- EditWaitProcessForm dialog accessors (batch 1) ----

    fn edit_dialog_fields(&self) -> Option<crate::command::EditDialogFields> {
        Some(crate::command::EditDialogFields::WaitForProcess(
            crate::command::WaitForProcessDialogFields {
                process_name: self.process_name.clone(),
                exists: self.exists,
                pause_in_milliseconds: self.pause_in_milliseconds,
                treat_as_regex: self.treat_as_regex,
            },
        ))
    }

    fn apply_edit_dialog_fields(&mut self, fields: &crate::command::EditDialogFields) {
        if let crate::command::EditDialogFields::WaitForProcess(f) = fields {
            self.process_name = f.process_name.clone();
            self.exists = f.exists;
            self.pause_in_milliseconds = f.pause_in_milliseconds;
            self.treat_as_regex = f.treat_as_regex;
        }
    }
}

/// Port of `WaitForCursorCommand` — non-editable marker, Red row.
#[derive(Default)]
pub struct WaitForCursorCommand;

impl WaitForCursorCommand {
    pub fn new() -> Self {
        Self
    }
}

impl MacroCommand for WaitForCursorCommand {
    fn process(&mut self, ctx: &mut CommandContext) -> Option<usize> {
        while ctx.host.is_wait_cursor() && !ctx.playback.is_stopped() {
            ctx.pause(500, 0);
        }
        None
    }

    fn command_name(&self) -> &'static str {
        "WAIT FOR CURSOR"
    }

    fn to_line(&self) -> String {
        "WAIT FOR CURSOR".to_string()
    }

    fn item_color(&self) -> ItemColor {
        ItemColor::Red
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{probe, SharedCommand};
    use crate::host::InputWatch;
    use crate::settings::Settings;
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// `PlatformHost` methods take `&self` — counters/logs live behind
    /// atomics/`Mutex`.
    struct MockHost {
        clipboard: Mutex<Option<String>>,
        window_exists_result: bool,
        window_exists_calls: AtomicUsize,
        last_window_regex: AtomicBool,
        process_exists_result: bool,
        last_process_name: Mutex<String>,
        last_process_regex: AtomicBool,
        wait_cursor_remaining: AtomicUsize,
        watch_any_input_calls: AtomicUsize,
        registered: Mutex<Vec<(i32, HotkeyModifiers)>>,
        unregistered: Mutex<Vec<(i32, HotkeyModifiers)>>,
        register_result: bool,
        /// VK codes whose `on_press` fires synchronously on registration.
        fire_on_register: Vec<i32>,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                clipboard: Mutex::new(None),
                window_exists_result: false,
                window_exists_calls: AtomicUsize::new(0),
                last_window_regex: AtomicBool::new(false),
                process_exists_result: false,
                last_process_name: Mutex::new(String::new()),
                last_process_regex: AtomicBool::new(false),
                wait_cursor_remaining: AtomicUsize::new(0),
                watch_any_input_calls: AtomicUsize::new(0),
                registered: Mutex::new(Vec::new()),
                unregistered: Mutex::new(Vec::new()),
                register_result: true,
                fire_on_register: Vec::new(),
            }
        }
    }

    impl PlatformHost for MockHost {
        fn clipboard_get_text(&self) -> Option<String> {
            self.clipboard.lock().unwrap().clone()
        }

        fn try_register_hotkey(
            &self,
            vk: i32,
            mods: HotkeyModifiers,
            mut on_press: Box<dyn FnMut() + Send>,
        ) -> bool {
            self.registered.lock().unwrap().push((vk, mods));
            if self.register_result && self.fire_on_register.contains(&vk) {
                on_press();
            }
            self.register_result
        }

        fn unregister_hotkey(&self, vk: i32, mods: HotkeyModifiers) {
            self.unregistered.lock().unwrap().push((vk, mods));
        }

        fn watch_any_input(
            &self,
            on_input: Box<dyn FnMut() + Send>,
        ) -> Option<Box<dyn InputWatch>> {
            self.watch_any_input_calls.fetch_add(1, Ordering::SeqCst);
            let mut on_input = on_input;
            on_input();
            Some(Box::new(()))
        }

        fn window_exists(&self, _title: &str, treat_as_regex: bool) -> bool {
            self.window_exists_calls.fetch_add(1, Ordering::SeqCst);
            self.last_window_regex
                .store(treat_as_regex, Ordering::SeqCst);
            self.window_exists_result
        }

        fn process_exists(&self, name: &str, treat_as_regex: bool) -> bool {
            *self.last_process_name.lock().unwrap() = name.to_string();
            self.last_process_regex
                .store(treat_as_regex, Ordering::SeqCst);
            self.process_exists_result
        }

        fn is_wait_cursor(&self) -> bool {
            self.wait_cursor_remaining
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        }
    }

    struct MockPlayback {
        stopped: Cell<bool>,
        prompt_value: i32,
        pause_wait_calls: Cell<usize>,
        resume_wait_calls: Cell<usize>,
        stop_calls: Cell<usize>,
    }

    impl MockPlayback {
        fn new() -> Self {
            Self {
                stopped: Cell::new(false),
                prompt_value: 0,
                pause_wait_calls: Cell::new(0),
                resume_wait_calls: Cell::new(0),
                stop_calls: Cell::new(0),
            }
        }
    }

    impl PlaybackHost for MockPlayback {
        fn is_stopped(&self) -> bool {
            self.stopped.get()
        }
        fn pause_playback(&mut self) {}
        fn resume_playback(&mut self) {}
        fn stop_playback(&mut self) {
            self.stop_calls.set(self.stop_calls.get() + 1);
        }
        fn pause_play_wait_for_user(&mut self) {
            self.pause_wait_calls.set(self.pause_wait_calls.get() + 1);
        }
        fn resume_play_wait_for_user(&mut self) {
            self.resume_wait_calls.set(self.resume_wait_calls.get() + 1);
        }
        fn prompt_int(&self, _text: &str, default_value: i32) -> i32 {
            self.prompt_value.max(default_value)
        }
    }

    struct Fixture {
        host: MockHost,
        playback: MockPlayback,
        repeaters: Vec<RepeatState>,
        settings: Settings,
        commands: Vec<SharedCommand>,
        labels: HashMap<String, usize>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                host: MockHost::new(),
                playback: MockPlayback::new(),
                repeaters: Vec::new(),
                settings: Settings::default(),
                commands: Vec::new(),
                labels: HashMap::new(),
            }
        }

        fn ctx(&mut self) -> CommandContext<'_> {
            let (own_kind, own_mouse_event_code) = probe(&self.commands, 2);
            CommandContext {
                index: 2,
                commands: &self.commands,
                label_commands: &self.labels,
                repeaters: &mut self.repeaters,
                host: &self.host,
                playback: &mut self.playback,
                settings: &self.settings,
                own_kind,
                own_mouse_event_code,
                compiled_runner: false,
            }
        }
    }

    #[test]
    fn repeat_pushes_state_with_fixed_count() {
        let mut f = Fixture::new();
        let mut cmd = RepeatCommand::new();
        cmd.repeat_count = 3;
        assert!(cmd.process(&mut f.ctx()).is_none());
        assert_eq!(f.repeaters.len(), 1);
        let s = &f.repeaters[0];
        assert_eq!(s.command_index, 2);
        assert_eq!(s.repeat_count, 3);
        assert_eq!(s.iteration, 0);
    }

    #[test]
    fn repeat_repush_shares_counter_and_count_with_live_entry() {
        // C# `RepeatersStack.Push(this)` pushes the command OBJECT — a
        // GOTO back-edge re-executing REPEAT while an entry is live
        // (reachable when the repeat has no ENDOREPEAT, so GotoCommand's
        // pop guard doesn't fire) shares `mInternalLoopCounter`/
        // `RepeatCount` across BOTH stack entries.
        let mut f = Fixture::new();
        // Live entry for the SAME command (ctx index == 2).
        f.repeaters.push(RepeatState {
            command_index: 2,
            repeat_count: 3,
            iteration: 5,
        });
        let mut cmd = RepeatCommand::new();
        cmd.repeat_count = 7;
        cmd.process(&mut f.ctx());
        assert_eq!(f.repeaters.len(), 2);
        // The new entry inherits the shared counter (5), and the
        // resolved RepeatCount is written into BOTH entries.
        assert_eq!(f.repeaters[0].iteration, 5);
        assert_eq!(f.repeaters[1].iteration, 5);
        assert_eq!(f.repeaters[0].repeat_count, 7);
        assert_eq!(f.repeaters[1].repeat_count, 7);
    }

    #[test]
    fn repeat_mode_setters_zero_repeat_count() {
        let mut cmd = RepeatCommand::new();
        cmd.repeat_count = 5;
        cmd.set_prompt_number_repeats(true);
        assert_eq!(cmd.repeat_count, 0);
        assert!(cmd.prompt_number_repeats());
        cmd.repeat_count = 5;
        cmd.set_clipboard_number_repeats(true);
        assert_eq!(cmd.repeat_count, 0);
        cmd.repeat_count = 5;
        cmd.set_random_number_repeats(true);
        assert_eq!(cmd.repeat_count, 0);
        // Setting false does not zero.
        cmd.set_random_number_repeats(false);
        cmd.repeat_count = 5;
        cmd.set_prompt_number_repeats(false);
        assert_eq!(cmd.repeat_count, 5);
    }

    #[test]
    fn repeat_prompt_count_uses_playback_prompt() {
        let mut f = Fixture::new();
        f.playback.prompt_value = 9;
        let mut cmd = RepeatCommand::new();
        cmd.prompt_text = "How many?".to_string();
        cmd.set_prompt_number_repeats(true);
        cmd.process(&mut f.ctx());
        assert_eq!(f.repeaters[0].repeat_count, 9);
        assert_eq!(cmd.repeat_count, 9);
    }

    #[test]
    fn repeat_clipboard_count_parses_int_and_keeps_on_garbage() {
        let mut f = Fixture::new();
        *f.host.clipboard.lock().unwrap() = Some("7".to_string());
        let mut cmd = RepeatCommand::new();
        cmd.repeat_count = 4;
        cmd.set_clipboard_number_repeats(true);
        cmd.process(&mut f.ctx());
        assert_eq!(f.repeaters[0].repeat_count, 7);

        // Non-integer clipboard keeps the previous RepeatCount (C# skips
        // assign). Set the count AFTER enabling the mode — the setter zeroes
        // it, like the C# property setter.
        let mut f2 = Fixture::new();
        *f2.host.clipboard.lock().unwrap() = Some("abc".to_string());
        let mut cmd2 = RepeatCommand::new();
        cmd2.set_clipboard_number_repeats(true);
        cmd2.repeat_count = 4;
        cmd2.process(&mut f2.ctx());
        assert_eq!(f2.repeaters[0].repeat_count, 4);
    }

    #[test]
    fn repeat_random_count_is_inclusive_range() {
        let mut f = Fixture::new();
        let mut cmd = RepeatCommand::new();
        cmd.set_random_number_repeats(true);
        cmd.random_repeats_upper_limit = 5;
        cmd.process(&mut f.ctx());
        let n = f.repeaters[0].repeat_count;
        assert!((0..=5).contains(&n), "count {n} out of range");
    }

    #[test]
    fn repeat_to_line_writes_all_fields_raw() {
        let mut cmd = RepeatCommand::new();
        cmd.prompt_text = "a : b".to_string(); // raw — corrupts round-trip (flaw)
        cmd.set_random_number_repeats(true);
        cmd.repeat_count = 4; // set after the mode flag: the setter zeroes it
        cmd.random_repeats_upper_limit = 9;
        assert_eq!(cmd.to_line(), "REPEAT : 4 : 0 : 0 : a : b : 1 : 9");
    }

    #[test]
    fn wait_for_user_any_input_uses_watch_and_resumes() {
        let mut f = Fixture::new();
        let mut cmd = WaitForUserCommand::new(); // wait_for_anything = true
        let start = Instant::now();
        assert!(cmd.process(&mut f.ctx()).is_none());
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(f.host.watch_any_input_calls.load(Ordering::SeqCst), 1);
        assert!(f.host.registered.lock().unwrap().is_empty());
        assert_eq!(f.playback.pause_wait_calls.get(), 1);
        assert_eq!(f.playback.resume_wait_calls.get(), 1);
        assert_eq!(f.playback.stop_calls.get(), 0);
    }

    #[test]
    fn wait_for_user_hotkey_path_registers_and_unregisters_own() {
        let mut f = Fixture::new();
        f.host.fire_on_register = vec![88]; // own key fires; abort does not
        let mut cmd = WaitForUserCommand::new();
        cmd.wait_for_anything = false;
        cmd.process(&mut f.ctx());

        let registered = f.host.registered.lock().unwrap();
        assert_eq!(registered.len(), 2);
        assert_eq!(
            registered[0],
            (88, HotkeyModifiers::ALT | HotkeyModifiers::CONTROL)
        );
        assert_eq!(
            registered[1],
            (f.settings.abort_play_key, f.settings.abort_play_key_mod)
        );
        drop(registered);

        // The tail unregisters are DEFERRED — the command can't reach
        // the engine's `hotkey_ops` mutex, so it records the chords and
        // `resume_play_wait_for_user` drains them serialized (the mock
        // playback here never drains, so assert the pending list).
        assert!(f.host.unregistered.lock().unwrap().is_empty());
        let pending = crate::command::take_wait_user_pending_unregisters();
        assert_eq!(pending.len(), 2);
        // C# `WaitForUserCommand.cs:87-94` unregisters the abort chord
        // first, then the resume chord.
        assert_eq!(
            pending[0],
            (f.settings.abort_play_key, f.settings.abort_play_key_mod)
        );
        assert_eq!(
            pending[1],
            (88, HotkeyModifiers::ALT | HotkeyModifiers::CONTROL)
        );
        assert_eq!(f.host.watch_any_input_calls.load(Ordering::SeqCst), 0);
        assert_eq!(f.playback.resume_wait_calls.get(), 1);
    }

    #[test]
    fn wait_for_user_register_failure_skips_wait() {
        let mut f = Fixture::new();
        f.host.register_result = false;
        let mut cmd = WaitForUserCommand::new();
        cmd.wait_for_anything = false;
        let start = Instant::now();
        cmd.process(&mut f.ctx());
        assert!(start.elapsed() < Duration::from_millis(500));
        // C# still attempts the abort hotkey even when the resume chord
        // fails — two registration attempts total.
        assert_eq!(f.host.registered.lock().unwrap().len(), 2);
        // C# guards each tail unregister with the Hotkey's `Registered`
        // flag — both registrations failed, so nothing is unregistered.
        assert_eq!(f.host.unregistered.lock().unwrap().len(), 0);
        assert_eq!(f.playback.pause_wait_calls.get(), 1);
        assert_eq!(f.playback.resume_wait_calls.get(), 1);
    }

    #[test]
    fn wait_for_user_abort_play_key_zero_never_registers() {
        // C# `Hotkey.GetCanRegister` -> `Register` throws
        // NotSupportedException on `Empty` (keyCode == 0) -> returns
        // false, so AbortPlayKey == 0 registers nothing. The macOS
        // backend would happily take vk 0 — the guard must skip the
        // call entirely.
        let mut f = Fixture::new();
        f.settings.abort_play_key = 0;
        f.host.fire_on_register = vec![88]; // resume chord fires
        let mut cmd = WaitForUserCommand::new();
        cmd.wait_for_anything = false;
        cmd.process(&mut f.ctx());

        let registered = f.host.registered.lock().unwrap();
        assert_eq!(registered.len(), 1);
        assert_eq!(
            registered[0],
            (88, HotkeyModifiers::ALT | HotkeyModifiers::CONTROL)
        );
        drop(registered);

        // Tail unregister only touches the resume chord (abort never
        // registered -> `abort_ok` false -> nothing deferred for it).
        assert!(f.host.unregistered.lock().unwrap().is_empty());
        let pending = crate::command::take_wait_user_pending_unregisters();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0],
            (88, HotkeyModifiers::ALT | HotkeyModifiers::CONTROL)
        );
        assert_eq!(f.playback.resume_wait_calls.get(), 1);
    }

    #[test]
    fn wait_for_user_abort_hotkey_stops_playback() {
        let mut f = Fixture::new();
        // Fire only the abort hotkey (settings default Ctrl+Q = 0x51).
        f.host.fire_on_register = vec![f.settings.abort_play_key];
        let mut cmd = WaitForUserCommand::new();
        cmd.wait_for_anything = false;
        cmd.process(&mut f.ctx());
        assert_eq!(f.playback.stop_calls.get(), 1);
        assert_eq!(f.playback.resume_wait_calls.get(), 1);
    }

    #[test]
    fn wait_for_window_returns_fast_when_state_matches() {
        let mut f = Fixture::new();
        f.host.window_exists_result = true;
        let mut cmd = WaitForWindowCommand::new();
        cmd.window_caption = "Notepad".to_string();
        cmd.exists = true;
        cmd.treat_as_regex = true;
        let start = Instant::now();
        assert!(cmd.process(&mut f.ctx()).is_none());
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(f.host.window_exists_calls.load(Ordering::SeqCst), 1);
        assert!(f.host.last_window_regex.load(Ordering::SeqCst));
    }

    #[test]
    fn wait_for_window_negative_timeout_exits_immediately() {
        // C# `PauseInMilliseconds == 0 || elapsed < timeout`: a negative
        // timeout (only reachable programmatically — the parser abs's at
        // load) fails the comparison on the first check, so the loop body
        // never runs.
        let mut f = Fixture::new();
        f.host.window_exists_result = false; // never appears
        let mut cmd = WaitForWindowCommand::new();
        cmd.window_caption = "Ghost".to_string();
        cmd.exists = true;
        cmd.pause_in_milliseconds = -1;
        let start = Instant::now();
        cmd.process(&mut f.ctx());
        assert!(start.elapsed() < Duration::from_millis(200));
        // Short-circuit: the existence check is never even polled.
        assert_eq!(f.host.window_exists_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn wait_for_window_stopped_playback_exits() {
        let mut f = Fixture::new();
        f.host.window_exists_result = false;
        f.playback.stopped.set(true);
        let mut cmd = WaitForWindowCommand::new();
        cmd.window_caption = "X".to_string();
        let start = Instant::now();
        cmd.process(&mut f.ctx());
        assert!(start.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn wait_for_process_passes_raw_name_and_regex_flag() {
        let mut f = Fixture::new();
        f.host.process_exists_result = true;
        let mut cmd = WaitForProcessCommand::new();
        cmd.process_name = "Notepad.EXE".to_string();
        cmd.exists = true;
        cmd.process(&mut f.ctx());
        // The command forwards the RAW name — `FindProcessByName` strips
        // the ".exe" inside the shared matcher for every pass.
        assert_eq!(
            f.host.last_process_name.lock().unwrap().clone(),
            "Notepad.EXE"
        );
        assert!(!f.host.last_process_regex.load(Ordering::SeqCst));

        // Regex lookups pass the raw name through unchanged too.
        let mut f2 = Fixture::new();
        f2.host.process_exists_result = true;
        let mut cmd2 = WaitForProcessCommand::new();
        cmd2.process_name = "note.*.exe".to_string();
        cmd2.treat_as_regex = true;
        cmd2.process(&mut f2.ctx());
        assert_eq!(
            f2.host.last_process_name.lock().unwrap().clone(),
            "note.*.exe"
        );
        assert!(f2.host.last_process_regex.load(Ordering::SeqCst));
    }

    #[test]
    fn wait_for_cursor_loops_while_cursor_is_wait() {
        let mut f = Fixture::new();
        f.host.wait_cursor_remaining.store(1, Ordering::SeqCst); // one 500ms slice
        let mut cmd = WaitForCursorCommand::new();
        let start = Instant::now();
        assert!(cmd.process(&mut f.ctx()).is_none());
        assert!(start.elapsed() >= Duration::from_millis(400));

        // Not a wait cursor -> returns immediately.
        let mut f2 = Fixture::new();
        let mut cmd2 = WaitForCursorCommand::new();
        let start2 = Instant::now();
        cmd2.process(&mut f2.ctx());
        assert!(start2.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn item_colors_match_csharp() {
        // C# WaitForCursorCommand has no ItemColor override -> default Red
        // (only DelayCommand is Gray, Mouse green, Keyboard blue).
        assert_eq!(WaitForCursorCommand::new().item_color(), ItemColor::Red);
        assert_eq!(RepeatCommand::new().item_color(), ItemColor::Red);
        assert_eq!(WaitForUserCommand::new().item_color(), ItemColor::Red);
        assert_eq!(WaitForWindowCommand::new().item_color(), ItemColor::Red);
        assert_eq!(WaitForProcessCommand::new().item_color(), ItemColor::Red);
    }

    #[test]
    fn to_line_formats() {
        assert_eq!(WaitForCursorCommand::new().to_line(), "WAIT FOR CURSOR");

        let w = WaitForUserCommand::new();
        assert_eq!(w.to_line(), "WAIT FOR USER : 88 : 3 : 1 : 0");
        assert_eq!(w.command_name(), "WAIT FOR USER");
        assert_eq!(w.describe()[1], "any");

        let mut win = WaitForWindowCommand::new();
        win.window_caption = "a : b".to_string();
        win.exists = false;
        win.pause_in_milliseconds = 250;
        win.treat_as_regex = true;
        assert_eq!(win.to_line(), "WAIT FOR : a :: b : disappear : 250 : 1");

        let mut proc = WaitForProcessCommand::new();
        proc.process_name = "chrome.exe".to_string();
        proc.pause_in_milliseconds = 0;
        assert_eq!(
            proc.to_line(),
            "WAIT FOR PROCESS : chrome.exe : appear : 0 : 0"
        );
    }
}
