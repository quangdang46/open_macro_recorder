//! Input injection + global-input observation for the Windows backend.
//!
//! Ports `WindowsBackend.SendMouseButton`/`SendKey`/`SetCursorPos` (now via
//! `SendInput` `INPUT` structs instead of `mouse_event`/`SetCursorPos`),
//! `WinHotkeyManager` (RegisterHotKey on a dedicated message-pump thread) and
//! `WinInputHook`'s WH_KEYBOARD_LL/WH_MOUSE_LL hooks + polling
//! `WatchAnyInput` (WindowsInput.cs).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, RegisterHotKey, SendInput, UnregisterHotKey,
    HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    MAP_VIRTUAL_KEY_TYPE, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK,
    KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_HOTKEY, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER,
};

use crate::backends::windows_pure as pure;
use crate::host::InputWatch;
use crate::primitives::{HotkeyModifiers, KeyboardEventType, MouseEventCodes};

// ---------------------------------------------------------------------------
// SendInput helpers
// ---------------------------------------------------------------------------

fn send_inputs(inputs: &[INPUT]) -> u32 {
    if inputs.is_empty() {
        return 0;
    }
    // SAFETY: `inputs` is a valid slice for the duration of the call; cbSize
    // matches size_of::<INPUT>() as SendInput requires.
    unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) }
}

fn mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: u32) -> INPUT {
    let mut input = INPUT::default();
    input.r#type = INPUT_MOUSE;
    input.Anonymous = INPUT_0 {
        mi: MOUSEINPUT {
            dx,
            dy,
            mouseData: mouse_data,
            dwFlags: MOUSE_EVENT_FLAGS(flags),
            time: 0,
            dwExtraInfo: 0,
        },
    };
    input
}

fn keyboard_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    let mut input = INPUT::default();
    input.r#type = INPUT_KEYBOARD;
    input.Anonymous = INPUT_0 {
        ki: KEYBDINPUT {
            wVk: VIRTUAL_KEY(vk),
            wScan: scan,
            dwFlags: KEYBD_EVENT_FLAGS(flags),
            time: 0,
            dwExtraInfo: 0,
        },
    };
    input
}

/// Virtual-screen rect (origin + size) used to normalize absolute mouse
/// coordinates. `MOUSEEVENTF_VIRTUALDESK` expects normalization over the whole
/// virtual screen so multi-monitor setups land correctly.
fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid out-param.
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

/// `Host.SetCursorPos` — via `SendInput` absolute move (normalized 0..=65535
/// over the virtual screen) rather than `SetCursorPos`, per the bead spec.
pub fn set_cursor_pos(x: i32, y: i32) {
    let (ox, oy, w, h) = virtual_screen();
    let nx = pure::abs_coord_65535(x, ox, w);
    let ny = pure::abs_coord_65535(y, oy, h);
    let flags = pure::MOUSEEVENTF_ABSOLUTE | pure::MOUSEEVENTF_MOVE | pure::MOUSEEVENTF_VIRTUALDESK;
    send_inputs(&[mouse_input(nx as i32, ny as i32, 0, flags)]);
}

/// `Host.SendMouseButton` — `mouse_event` flags equivalent via `SendInput`.
/// `delta` is already in WHEEL_DELTA (120) units (engine multiplies).
pub fn send_mouse_button(code: MouseEventCodes, delta: i32) {
    let Some(flags) = pure::mouse_button_dword_flags(code) else {
        return;
    };
    send_inputs(&[mouse_input(0, 0, delta as u32, flags)]);
}

/// `Host.SendKey` — VK quirk + MapVirtualKey scan code + extended-key flag,
/// sent as one `INPUT_KEYBOARD` via `SendInput`.
pub fn send_key(vk: i32, event: KeyboardEventType) {
    let num = pure::keyboard_send_vk(vk);
    // SAFETY: MapVirtualKeyW is a pure lookup; MAPVK_VK_TO_VSC = 0.
    let scan = unsafe { MapVirtualKeyW((num & 0xFF) as u32, MAP_VIRTUAL_KEY_TYPE(0)) } as u16;
    let flags = pure::keyboard_event_flags(num, event == KeyboardEventType::KeyUp);
    send_inputs(&[keyboard_input(num as u16, scan, flags)]);
}

/// `keybd_event` port for the `MacroCommand.SendControlV` path —
/// `WinApi.keybd_event(vk, 0, flags, 0)` with `flags` 1 (down) / 3 (up).
/// `KEYEVENTF_EXTENDEDKEY` is forced on every event (even 'V', which is
/// not an extended VK) and `wScan` is 0, matching `bScan = 0`. The vk is
/// passed through verbatim — `keybd_event` applies no SendKey quirk and
/// no `MapVirtualKey` (unlike [`send_key`]); with no
/// `KEYEVENTF_SCANCODE` the system derives the scan itself.
pub fn send_keybd_event(vk: i32, event: KeyboardEventType) {
    let flags = pure::keybd_event_flags(event == KeyboardEventType::KeyUp);
    send_inputs(&[keyboard_input(vk as u16, 0, flags)]);
}

/// Extra surface (not in `PlatformHost`): type `text` as UTF-16
/// `KEYEVENTF_UNICODE` key events — the C# original has no equivalent (it
/// always pastes via clipboard), provided for future use. NOTE: emits one
/// down+up pair per UTF-16 code unit, so surrogate pairs are NOT paired
/// downs-then-ups — unverified against any reference; do not wire up
/// without checking.
pub fn send_text(text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return;
    }
    let mut inputs = Vec::with_capacity(units.len() * 2);
    for &unit in &units {
        inputs.push(keyboard_input(0, unit, pure::KEYBD_EVENT_FLAG_UNICODE));
        inputs.push(keyboard_input(
            0,
            unit,
            pure::KEYBD_EVENT_FLAG_UNICODE | pure::KEYBD_EVENT_FLAG_KEYUP,
        ));
    }
    send_inputs(&inputs);
}

// ---------------------------------------------------------------------------
// Global hotkeys (WinHotkeyManager port)
// ---------------------------------------------------------------------------

const WM_HOTKEY_WAKE: u32 = WM_USER + 1;

enum HotkeyOp {
    Register {
        vk: i32,
        mods: HotkeyModifiers,
        callback: Box<dyn FnMut() + Send>,
        reply: Sender<bool>,
    },
    Unregister {
        vk: i32,
        mods: HotkeyModifiers,
    },
    UnregisterAll,
    /// Unregister everything, then exit the message loop.
    Shutdown,
}

/// One live hotkey registration. Lives in the shared [`HotkeyTable`]
/// (not on the pump's stack) so `HotkeyManager::try_register` can
/// register INLINE when invoked reentrantly from a chord callback —
/// see the H1 note in `try_register`.
struct HotkeyEntry {
    vk: i32,
    mods: HotkeyModifiers,
    /// Win32 thread id of the pump that called `RegisterHotKey`. Thread
    /// hotkeys deliver `WM_HOTKEY` to — and can only be
    /// `UnregisterHotKey`'d from — the registering thread, so every
    /// unregister/drain path filters on this.
    owner: u32,
    /// The callback is boxed in its own mutex so `WM_HOTKEY` dispatch
    /// can clone the `Arc` under the table lock and invoke WITHOUT
    /// holding it: a chord callback may itself call
    /// `HotkeyManager::try_register` (the H1 reentrant inline path
    /// takes the same table lock) or `unregister` — holding the table
    /// lock across the invoke would deadlock the pump.
    callback: Arc<Mutex<Box<dyn FnMut() + Send>>>,
}

/// `id -> entry` plus the wrap-around id counter, shared between the
/// pump thread and `HotkeyManager`. Ids are allocated from ONE counter
/// so they stay unique even if an orphaned pump and a respawned pump
/// ever share the `ops` queue (see `ensure_thread`'s timeout path).
struct HotkeyTable {
    entries: HashMap<i32, HotkeyEntry>,
    next_id: i32,
}

impl HotkeyTable {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            next_id: 1,
        }
    }
}

/// Shared `RegisterHotKey` path used by BOTH the pump's `Register` op
/// and `try_register`'s inline pump-thread path. The id comes from the
/// shared wrap-around counter (consumed even on failure, as before);
/// `RegisterHotKey` runs on the CALLING thread — Win32 associates the
/// hotkey with the caller's message queue, and on the pump thread that
/// is still the pump's own queue, so `WM_HOTKEY` dispatch is unchanged.
fn register_into_table(
    table: &mut HotkeyTable,
    owner: u32,
    vk: i32,
    mods: HotkeyModifiers,
    callback: Box<dyn FnMut() + Send>,
) -> bool {
    let id = table.next_id;
    table.next_id = pure::hotkey_next_id(id);
    // SAFETY: hwnd NULL = global hotkey; mods is already the MOD_*
    // bit pattern (HotkeyModifiers bits == MOD_ALT/CONTROL/SHIFT/WIN).
    let ok = unsafe {
        RegisterHotKey(
            None,
            id,
            HOT_KEY_MODIFIERS(pure::hotkey_fs_modifiers(mods)),
            vk as u32,
        )
    }
    .is_ok();
    if ok {
        table.entries.insert(
            id,
            HotkeyEntry {
                vk,
                mods,
                owner,
                callback: Arc::new(Mutex::new(callback)),
            },
        );
    }
    ok
}

/// Remove + `UnregisterHotKey` every entry OWNED by `owner` (optionally
/// filtered to one vk/mods chord). Must run on the owning pump thread —
/// thread hotkeys cannot be unregistered cross-thread, which is also
/// why `HotkeyManager::unregister*` keeps its `thread_id == 0` early
/// return: with no reachable pump there is no thread that could perform
/// the unregister anyway. `UnregisterHotKey` failures are ignored; the
/// table entry is dropped either way so a stale id can't dispatch a
/// dead callback.
fn drain_entries(table: &Mutex<HotkeyTable>, owner: u32, vk_mods: Option<(i32, HotkeyModifiers)>) {
    let ids: Vec<i32> = {
        let mut t = table.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<i32> = t
            .entries
            .iter()
            .filter(|(_, e)| {
                e.owner == owner && vk_mods.map_or(true, |(v, m)| e.vk == v && e.mods == m)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            t.entries.remove(id);
        }
        ids
    };
    for id in ids {
        // SAFETY: unregistering a hotkey this thread registered.
        let _ = unsafe { UnregisterHotKey(None, id) };
    }
}

/// Port of `WinHotkeyManager`. All `RegisterHotKey`/`UnregisterHotKey`
/// calls happen on a dedicated STA message-pump thread so `WM_HOTKEY` is
/// delivered to a queue we own (RegisterHotKey posts to the *calling*
/// thread's queue — doing it on the pump thread is the only race-free
/// arrangement). The registration table is shared so `try_register` can
/// also register inline when called ON the pump thread (H1 reentrancy —
/// chord callbacks fire synchronously inside `WM_HOTKEY` dispatch).
pub struct HotkeyManager {
    ops: Arc<Mutex<VecDeque<HotkeyOp>>>,
    table: Arc<Mutex<HotkeyTable>>,
    thread_id: AtomicU32,
    join: Mutex<Option<JoinHandle<()>>>,
    /// Serializes `ensure_thread` so concurrent registrations can't spawn
    /// duplicate pumps over the same `ops` queue.
    spawn_lock: Mutex<()>,
}

impl HotkeyManager {
    pub fn new() -> Self {
        Self {
            ops: Arc::new(Mutex::new(VecDeque::new())),
            table: Arc::new(Mutex::new(HotkeyTable::new())),
            thread_id: AtomicU32::new(0),
            join: Mutex::new(None),
            spawn_lock: Mutex::new(()),
        }
    }

    fn ensure_thread(&self) -> bool {
        // Serialize spawn: two concurrent callers must not both observe
        // `thread_id == 0` and start duplicate pumps sharing `ops` (ops
        // are per-pump state, so a stray pump would swallow unregisters).
        let _spawn_guard = self.spawn_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.thread_id.load(Ordering::Acquire) != 0 {
            return true;
        }
        let (ready_tx, ready_rx) = channel::<u32>();
        let ops = Arc::clone(&self.ops);
        let table = Arc::clone(&self.table);
        let thread_id = Arc::new(AtomicU32::new(0));
        let tid_for_thread = Arc::clone(&thread_id);
        let spawned = std::thread::Builder::new()
            .name("WinHotkey".into())
            .spawn(move || hotkey_pump(ops, table, tid_for_thread, ready_tx));
        let Ok(handle) = spawned else {
            return false;
        };
        // Wait (bounded) until the pump reports its thread id.
        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(tid) => {
                self.thread_id.store(tid, Ordering::Release);
                *self.join.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
                true
            }
            Err(_) => {
                // Timed out before the pump signalled. The pump stores its
                // thread id first thing, so if it got that far we can ask
                // it to exit: WM_QUIT makes its GetMessageW return <= 0 and
                // the thread terminates on its own (a still-queued WM_QUIT
                // is honoured whenever the loop starts). Don't join — the
                // thread may be wedged before its message loop — and don't
                // publish `thread_id`, so a retry spawns a fresh pump.
                let tid = thread_id.load(Ordering::Acquire);
                if tid != 0 {
                    // SAFETY: PostThreadMessageW with a valid thread id (or
                    // a harmless failure if the thread already exited).
                    unsafe {
                        let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                }
                false
            }
        }
    }

    fn post_wake(&self) {
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            // SAFETY: PostThreadMessageW with a valid thread id.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_HOTKEY_WAKE, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn try_register(
        &self,
        vk: i32,
        mods: HotkeyModifiers,
        callback: Box<dyn FnMut() + Send>,
    ) -> bool {
        if !self.ensure_thread() {
            return false;
        }
        // H1 reentrancy: `WM_HOTKEY` callbacks run SYNCHRONOUSLY on the
        // pump thread, and chord callbacks reach back here (playback /
        // launcher chord → engine.start → register_playback_hotkeys →
        // host.try_register_hotkey). Posting a Register op and blocking
        // on its reply would deadlock until the 2 s timeout — and the
        // still-queued op would then register an OS hotkey the engine
        // believes failed (untracked: `rearm_playback_chord` stores
        // None, `unregister_playback_hotkeys` skips it). Called ON the
        // pump thread, `RegisterHotKey` still targets that same thread's
        // message queue, so register inline against the shared table
        // and answer synchronously.
        // SAFETY: GetCurrentThreadId has no preconditions.
        let tid = unsafe { GetCurrentThreadId() };
        if tid == self.thread_id.load(Ordering::Acquire) {
            let mut t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            return register_into_table(&mut t, tid, vk, mods, callback);
        }
        let (reply_tx, reply_rx) = channel::<bool>();
        self.ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(HotkeyOp::Register {
                vk,
                mods,
                callback,
                reply: reply_tx,
            });
        self.post_wake();
        // The pump answers promptly; a dead pump yields `false` like a
        // failed RegisterHotKey.
        reply_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or(false)
    }

    pub fn unregister(&self, vk: i32, mods: HotkeyModifiers) {
        // `thread_id == 0` means no reachable pump: ops are only drained
        // on a `WM_HOTKEY_WAKE` posted to that tid, and thread hotkeys
        // can't be unregistered cross-thread anyway — see `drain_entries`.
        if self.thread_id.load(Ordering::Acquire) == 0 {
            return;
        }
        self.ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(HotkeyOp::Unregister { vk, mods });
        self.post_wake();
    }

    pub fn unregister_all(&self) {
        // Same `thread_id == 0` rationale as `unregister`.
        if self.thread_id.load(Ordering::Acquire) == 0 {
            return;
        }
        self.ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(HotkeyOp::UnregisterAll);
        self.post_wake();
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        let tid = self.thread_id.swap(0, Ordering::AcqRel);
        if tid == 0 {
            return;
        }
        self.ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(HotkeyOp::Shutdown);
        // SAFETY: PostThreadMessageW with a valid thread id.
        unsafe {
            let _ = PostThreadMessageW(tid, WM_HOTKEY_WAKE, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.join.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn hotkey_pump(
    ops: Arc<Mutex<VecDeque<HotkeyOp>>>,
    table: Arc<Mutex<HotkeyTable>>,
    thread_id: Arc<AtomicU32>,
    ready: Sender<u32>,
) {
    // SAFETY: GetCurrentThreadId has no preconditions.
    let tid = unsafe { GetCurrentThreadId() };
    thread_id.store(tid, Ordering::Release);
    let _ = ready.send(tid);

    // SAFETY: standard message loop; `msg` is a valid out-param.
    unsafe {
        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 <= 0 {
                break; // 0 = WM_QUIT, -1 = error
            }
            match msg.message {
                WM_HOTKEY => {
                    let id = msg.wParam.0 as i32;
                    // Clone the callback Arc under the table lock, drop
                    // the lock, THEN invoke: the callback may reentrantly
                    // call `try_register` (inline path takes the same
                    // lock) or `unregister` — invoking under the lock
                    // would deadlock the pump.
                    let cb = table
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entries
                        .get(&id)
                        .map(|e| Arc::clone(&e.callback));
                    if let Some(cb) = cb {
                        let mut guard = cb.lock().unwrap_or_else(|e| e.into_inner());
                        // C# wraps the invoke in try/catch — a panicking
                        // callback must not kill the pump.
                        let _ =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (**guard)()));
                    }
                }
                WM_HOTKEY_WAKE => {
                    loop {
                        let op = ops.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                        let Some(op) = op else { break };
                        match op {
                            HotkeyOp::Register {
                                vk,
                                mods,
                                callback,
                                reply,
                            } => {
                                let ok = {
                                    let mut t = table.lock().unwrap_or_else(|e| e.into_inner());
                                    register_into_table(&mut t, tid, vk, mods, callback)
                                };
                                let _ = reply.send(ok);
                            }
                            HotkeyOp::Unregister { vk, mods } => {
                                drain_entries(&table, tid, Some((vk, mods)));
                            }
                            HotkeyOp::UnregisterAll => {
                                drain_entries(&table, tid, None);
                            }
                            HotkeyOp::Shutdown => {
                                drain_entries(&table, tid, None);
                                // Exit the loop; GetMessageW will not be
                                // called again. (The post-loop drain below
                                // is owner-filtered and idempotent, so the
                                // early `return` skipping it is fine.)
                                return;
                            }
                        }
                    }
                }
                _ => {
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }
            }
        }
    }
    // L3: ANY exit that bypassed the `Shutdown` op — e.g. the
    // `ensure_thread` spawn-timeout path posting WM_QUIT to an orphaned
    // pump — must still release this thread's OS hotkeys. Entries are
    // owner-tagged, so a second pump sharing `table`/`ops` keeps its
    // own registrations.
    drain_entries(&table, tid, None);
}

// ---------------------------------------------------------------------------
// WH_KEYBOARD_LL / WH_MOUSE_LL recorder hooks (WinInputHook port)
// ---------------------------------------------------------------------------

/// One observed low-level input event, delivered on the hook dispatcher
/// thread. Carries raw Win32 values so the future `InputRecorder` bead can
/// build `KeyboardCommand`/`MouseCommand`s with full fidelity (including
/// "every other mouse message recorded verbatim" compatibility).
#[derive(Debug, Clone)]
pub enum RecordedInput {
    /// `flags` is the raw KBDLLHOOKSTRUCT.flags (injected/up bits included).
    /// `sys` is true for WM_SYSKEYDOWN/WM_SYSKEYUP — C#
    /// `SysHook_KeyboardEvent` treats keyEventCode 261 differently from
    /// 257 (the empty-list/just-resumed skip only applies to 257).
    Key {
        vk: u32,
        scan: u32,
        flags: u32,
        up: bool,
        sys: bool,
    },
    /// `msg` is the raw WM_* mouse message; `mouse_data` the raw
    /// MSLLHOOKSTRUCT.mouseData (wheel delta in the signed high word).
    Mouse {
        msg: u32,
        x: i32,
        y: i32,
        mouse_data: u32,
    },
}

impl RecordedInput {
    /// `KeyboardEventType` for a key event (up flag -> KeyUp else KeyDown).
    pub fn key_event_type(&self) -> Option<KeyboardEventType> {
        match self {
            Self::Key { up: true, .. } => Some(KeyboardEventType::KeyUp),
            Self::Key { .. } => Some(KeyboardEventType::KeyDown),
            _ => None,
        }
    }

    /// VK code for a key event.
    pub fn key_vk(&self) -> Option<u32> {
        match self {
            Self::Key { vk, .. } => Some(*vk),
            _ => None,
        }
    }
}

/// RAII recorder: WH_KEYBOARD_LL + WH_MOUSE_LL hooks on a dedicated STA
/// message-pump thread (WinInputHook.Start/Stop). Events are forwarded to
/// `on_event` on a separate dispatcher thread so hook callbacks stay fast.
///
/// Compatibility notes vs the C# `WinInputHook`:
/// - Keyboard: EVERY event is delivered, `LLKHF_INJECTED` included — the
///   C# `KeyboardCallback` reads only `VirtualKeyCode` and never checks
///   `flags`, so playback-injected keys record mid-session just like the
///   original. Up/down comes from `LLKHF_UP`. The C# recording/pause
///   gating and delay-command insertion are recorder concerns; here BOTH
///   layers gate — the proc drops events while the recorder's
///   `accepting` flag is false (hook-time, like the xplat's
///   `_recording && !_paused` check) and `Recorder::on_*` re-checks at
///   dispatch time for anything already enqueued.
/// - Mouse: EVERY hook message is delivered verbatim (the C# default branch
///   records unknown messages as raw codes); zero-delta wheel messages are
///   still delivered and the consumer decides (see `mouse_event_code`).
/// - The C# hook always returns `CallNextHookEx` — recording never
///   suppresses events.
pub struct InputHook {
    /// Ownership tag for [`RECORDER_TX`] — see [`RecorderSlot`].
    id: u64,
    dispatcher_quit: Option<Sender<()>>,
    pump_thread_id: u32,
    join: Option<JoinHandle<()>>,
    dispatcher: Option<JoinHandle<()>>,
}

/// Internal channel payload. `Event` carries the proc-side tick
/// (`GetTickCount64` — same clock domain as `PlatformHost::tick_count`)
/// so `Recorder` DELAYs measure event-to-event time like the C#
/// synchronous hook callbacks, not channel-drain time. `Flush` is a
/// FIFO barrier used by [`InputHook::flush`] for the
/// drain-before-trim ordering (see `Inner::record_pause_toggle`).
enum TapMsg {
    Event {
        ev: RecordedInput,
        time_ms: i64,
    },
    /// Replies once every `Event` ahead of it in the FIFO has been
    /// delivered to `on_event`.
    Flush(Sender<()>),
}

/// Single global slot for the event channel: hook procs are plain
/// `extern "system"` fns and LL hook callbacks always run on the installing
/// (pump) thread, so one recorder at a time is the supported configuration
/// (same effective limitation as the C# single `WinInputHook` instance).
/// The paired [`AtomicBool`] is the recorder's hook-time gate
/// (`Recorder::accepting_flag`): procs drop events while it is false —
/// the xplat checks `_recording && !_paused` inside the proc, the
/// original uninstalls the hooks on pause. It stays a cheap atomic load
/// because the proc runs on the WH_KEYBOARD_LL/WH_MOUSE_LL callback.
///
/// `owner` is a per-`InputHook::start` id: clears only remove the slot
/// while that hook still owns it, so a stale pump exit or `Drop` can't
/// disconnect a NEWER session's channel (the C# has a single
/// `WinInputHook`; a second `start` while one is live is rejected
/// instead of silently overwriting the slot).
struct RecorderSlot {
    owner: u64,
    tx: Sender<TapMsg>,
    gate: Arc<AtomicBool>,
}

static RECORDER_TX: Mutex<Option<RecorderSlot>> = Mutex::new(None);
static NEXT_HOOK_ID: AtomicU64 = AtomicU64::new(1);

/// Clear the recorder slot iff `owner` still holds it.
fn clear_recorder_slot(owner: u64) {
    let mut slot = RECORDER_TX.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|s| s.owner == owner) {
        *slot = None;
    }
}

impl InputHook {
    /// Install both LL hooks. `on_event` is invoked on the dispatcher thread
    /// once per observed input event until the recorder is dropped.
    /// `accepting` is the recorder's hook-time gate flag (see
    /// [`Recorder::accepting_flag`](crate::recording::Recorder::accepting_flag)):
    /// while it reads false the procs still call `CallNextHookEx` but do
    /// not enqueue. Returns `Err` if either hook fails to install or
    /// another recorder hook is already live (the C# single
    /// `WinInputHook` equivalent — a second session must not hijack the
    /// first's channel).
    pub fn start(
        mut on_event: impl FnMut(RecordedInput) + Send + 'static,
        accepting: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        // Untimed feed (engine `WinInputRecorder`): the proc-side tick
        // is dropped, so its `Recorder` keeps sampling `host.tick_count()`
        // at dispatch — the pre-existing approximation.
        Self::start_inner(move |ev, _time_ms| on_event(ev), accepting)
    }

    /// Like [`InputHook::start`] but the callback also receives the
    /// proc-side event tick (`GetTickCount64` domain — the same clock
    /// `PlatformHost::tick_count` uses). The UI record tap uses this so
    /// `Recorder` DELAYs measure event-to-event time like the C#
    /// synchronous hook callbacks (`SysHook_*` runs inside the hook
    /// proc), not channel-drain time.
    pub fn start_stamped(
        on_event: impl FnMut(RecordedInput, i64) + Send + 'static,
        accepting: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        Self::start_inner(on_event, accepting)
    }

    fn start_inner(
        on_event: impl FnMut(RecordedInput, i64) + Send + 'static,
        accepting: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        let hook_id = NEXT_HOOK_ID.fetch_add(1, Ordering::Relaxed);
        let (events_tx, events_rx) = std::sync::mpsc::channel::<TapMsg>();
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        let (dispatcher_quit_tx, dispatcher_quit_rx) = channel::<()>();
        // Shared so the start-timeout path can PostThreadMessageW(WM_QUIT)
        // to a pump that never got to report via `ready_tx`.
        let pump_tid = Arc::new(AtomicU32::new(0));
        let pump_tid_for_thread = Arc::clone(&pump_tid);

        let pump = std::thread::Builder::new()
            .name("WinInputHook".into())
            .spawn(move || {
                let tid = unsafe { GetCurrentThreadId() };
                pump_tid_for_thread.store(tid, Ordering::Release);
                // Publish the event channel BEFORE installing the hooks so no
                // early event can be lost — but only into an EMPTY slot: a
                // second recorder while one is live would hijack the first
                // hook's events (its procs read the same slot), which the
                // C#'s single `WinInputHook` made impossible.
                {
                    let mut slot = RECORDER_TX.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.is_some() {
                        drop(slot);
                        let _ = ready_tx.send(Err("input recorder already active".into()));
                        return;
                    }
                    *slot = Some(RecorderSlot {
                        owner: hook_id,
                        tx: events_tx,
                        gate: accepting,
                    });
                }
                // `SystemHook.cs` passes
                // `Marshal.GetHINSTANCE(Assembly.GetExecutingAssembly()
                // .GetModules()[0])` as hMod — the main module's
                // HMODULE, which `GetModuleHandleW(NULL)` returns. Modern
                // Windows accepts NULL for WH_KEYBOARD_LL/WH_MOUSE_LL,
                // but passing the real module handle matches the C#.
                let hmod = HINSTANCE(super::exe_module_handle() as *mut std::ffi::c_void);
                // SAFETY: LL hooks; the procs are 'static fns.
                let kbd = unsafe {
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(kbd_hook_proc), Some(hmod), 0)
                };
                let mouse =
                    unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), Some(hmod), 0) };
                match (kbd, mouse) {
                    (Ok(k), Ok(m)) => {
                        let _ = ready_tx.send(Ok(tid));
                        // `catch_unwind` so a panic inside the pump can't
                        // skip the owner-tagged slot clear below.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            hook_pump_loop(k, m);
                        }));
                    }
                    (k, m) => {
                        if let Ok(h) = k {
                            // SAFETY: unhooking a hook we just installed.
                            let _ = unsafe { UnhookWindowsHookEx(h) };
                        }
                        if let Ok(h) = m {
                            // SAFETY: see above.
                            let _ = unsafe { UnhookWindowsHookEx(h) };
                        }
                        clear_recorder_slot(hook_id);
                        let _ = ready_tx.send(Err("SetWindowsHookEx failed".into()));
                    }
                }
                // Normal exit also lands here via `hook_pump_loop`
                // returning — owner-tagged, idempotent.
                clear_recorder_slot(hook_id);
            })?;

        let tid = match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(tid)) => tid,
            Ok(Err(_)) => {
                // Pump reported a hook-install failure and has already
                // exited (it cleared RECORDER_TX itself); joining is safe
                // and instant here.
                let _ = pump.join();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "input hook thread failed to start",
                ));
            }
            Err(_) => {
                // Timed out: the pump never reported. Ask it to leave —
                // WM_QUIT ends its GetMessageW loop, which unhooks anything
                // it installed and clears RECORDER_TX. If it is wedged
                // before the loop the message stays queued and is honoured
                // whenever it gets there; either way we must NOT join
                // (could block forever). RECORDER_TX is cleared here too so
                // a late-succeeding pump can't resurrect a half-wired
                // recorder — its procs find `None` and pass events through.
                let ptid = pump_tid.load(Ordering::Acquire);
                if ptid != 0 {
                    // SAFETY: PostThreadMessageW with a valid thread id (or
                    // a harmless failure if the thread already exited).
                    unsafe {
                        let _ = PostThreadMessageW(ptid, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                }
                clear_recorder_slot(hook_id);
                // `pump` is dropped here → detached; the WM_QUIT above lets
                // it exit on its own. Residual: a pump wedged inside
                // SetWindowsHookEx before reaching its message loop leaks
                // the thread — unavoidable without redesigning the start
                // handshake.
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "input hook thread failed to start",
                ));
            }
        };

        // Dispatcher thread: forwards channel events to the user callback.
        // mpsc has no select!, so poll the receiver with a short timeout and
        // check the quit channel in between.
        //
        // Quit does NOT drop the backlog: `Drop` joins the pump first
        // (unhook + slot clear), so by the time `draining` starts no new
        // event can be enqueued and every queued `Event` predates the
        // stop mark — delivering them reproduces the C# ordering where
        // the LL-hook callback already recorded the stop-triggering
        // input before `RemoveLast*` trims it.
        let dispatcher =
            std::thread::Builder::new()
                .name("WinInputDispatch".into())
                .spawn(move || {
                    let mut on_event = on_event;
                    let mut draining = false;
                    // While draining, `Empty` should be unreachable (all
                    // senders are gone once the slot clears) — tolerate a
                    // bounded number of polls anyway so a pathological live
                    // sender can't spin the thread forever.
                    let mut empty_polls = 0u32;
                    loop {
                        // Check quit EVERY iteration: a sustained event flood
                        // keeps `recv_timeout` returning Ok, so a quit checked
                        // only on timeout could starve `Drop`'s join forever.
                        if !draining && dispatcher_quit_rx.try_recv().is_ok() {
                            draining = true;
                        }
                        if draining {
                            match events_rx.try_recv() {
                                Ok(TapMsg::Event { ev, time_ms }) => {
                                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                        || on_event(ev, time_ms),
                                    ));
                                }
                                // A `Flush` barrier queued before quit still
                                // gets its reply — its caller is mid-trim.
                                Ok(TapMsg::Flush(reply)) => {
                                    let _ = reply.send(());
                                }
                                Err(TryRecvError::Empty) => {
                                    empty_polls += 1;
                                    if empty_polls > 500 {
                                        return;
                                    }
                                    std::thread::sleep(Duration::from_millis(1));
                                }
                                Err(TryRecvError::Disconnected) => return,
                            }
                        } else {
                            match events_rx.recv_timeout(Duration::from_millis(50)) {
                                Ok(TapMsg::Event { ev, time_ms }) => {
                                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                        || on_event(ev, time_ms),
                                    ));
                                }
                                Ok(TapMsg::Flush(reply)) => {
                                    // FIFO: every Event ahead of the marker
                                    // was already delivered above.
                                    let _ = reply.send(());
                                }
                                Err(RecvTimeoutError::Timeout) => {}
                                // All senders gone (slot cleared by pump exit
                                // or a newer hook's publish) — the hook is
                                // dead; no reason to idle until `Drop`.
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        }
                    }
                });
        let dispatcher = match dispatcher {
            Ok(d) => d,
            Err(e) => {
                // Spawn failed AFTER the pump published RECORDER_TX and
                // installed both LL hooks — no `InputHook` exists yet, so
                // `Drop` never runs and the hooks would leak (every later
                // `start` would fail "input recorder already active").
                // Mirror `InputHook::drop`: WM_QUIT ends the pump's
                // GetMessage loop, which unhooks both hooks and clears
                // the owner-tagged slot; join so nothing outlives the
                // `Err`.
                // SAFETY: `tid` is the pump thread's id (reported via
                // `ready_tx` before this point).
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                let _ = pump.join();
                clear_recorder_slot(hook_id);
                return Err(e);
            }
        };

        Ok(Self {
            id: hook_id,
            dispatcher_quit: Some(dispatcher_quit_tx),
            pump_thread_id: tid,
            join: Some(pump),
            dispatcher: Some(dispatcher),
        })
    }

    /// Drain barrier: returns once the dispatcher has delivered every
    /// event enqueued before this call. Call AFTER closing the
    /// recorder's `accepting` gate — hook procs hold the slot lock
    /// across gate-check + send, so acquiring it here guarantees every
    /// accepted event is already in the channel; the `Flush` marker
    /// then lands behind them in FIFO order. Together with the
    /// trusted hook-feed path in `Recorder` this reproduces the C#
    /// ordering where LL-hook callbacks record synchronously on the
    /// hook thread — by the time the pause/stop handler runs, the
    /// triggering event is already the tail of the command list and
    /// `RemoveLastKeyEvent`/`RemoveLastMouseClicks` trim IT.
    ///
    /// Best-effort: returns early when the slot is gone (hook already
    /// stopped/replaced) or the dispatcher doesn't answer within the
    /// timeout (a dead dispatcher means teardown is already underway).
    pub fn flush(&self) {
        // Quiesce in-flight procs and fetch the channel in one slot
        // lock: procs hold it across gate-check + send, so once we hold
        // it every event accepted before the gate closed is queued.
        // (Caller MUST have closed `accepting` first — see docs.)
        let tx = {
            let slot = RECORDER_TX.lock().unwrap_or_else(|e| e.into_inner());
            slot.as_ref()
                .filter(|s| s.owner == self.id)
                .map(|s| s.tx.clone())
        };
        let Some(tx) = tx else { return };
        let (reply_tx, reply_rx) = channel::<()>();
        if tx.send(TapMsg::Flush(reply_tx)).is_err() {
            return;
        }
        // Generous bound: the dispatcher delivers the whole backlog
        // first; deliveries are mutex+vec pushes (~µs each) so even a
        // large queue answers in ms. A silent dispatcher (dead thread)
        // must not stall the hotkey path.
        let _ = reply_rx.recv_timeout(Duration::from_secs(2));
    }
}

impl Drop for InputHook {
    fn drop(&mut self) {
        // Posting WM_QUIT ends the pump's GetMessage loop, which then
        // unhooks both hooks. Join the pump FIRST: `WinInputHook.Stop`
        // -> `UninstallHooks` ordering means no hook proc can enqueue
        // after this point, and the pump's exit clears RECORDER_TX —
        // dropping the channel's last sender so the dispatcher's drain
        // below terminates instead of dropping the backlog (C# records
        // synchronously on the hook thread, so every event the hooks
        // saw before unhooking is already "recorded" — the trim that
        // follows must see it as the command-list tail).
        if self.pump_thread_id != 0 {
            // SAFETY: valid thread id of our pump thread.
            unsafe {
                let _ = PostThreadMessageW(self.pump_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        // Safety net if the pump died abnormally — owner-tagged so a
        // newer hook's slot survives.
        clear_recorder_slot(self.id);
        if let Some(tx) = self.dispatcher_quit.take() {
            let _ = tx.send(());
        }
        if let Some(d) = self.dispatcher.take() {
            let _ = d.join();
        }
    }
}

/// Message loop for the hook thread; unhooks on exit.
fn hook_pump_loop(kbd: HHOOK, mouse: HHOOK) {
    // SAFETY: standard pump; hooks are removed when the thread exits but we
    // unhook explicitly first for cleanliness.
    unsafe {
        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(kbd);
        let _ = UnhookWindowsHookEx(mouse);
    }
    // The slot clear moved to the pump-thread closure so it is
    // owner-tagged (`clear_recorder_slot`) and runs even if this loop
    // exits abnormally.
}

unsafe extern "system" fn kbd_hook_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    // A panic unwinding out of an `extern "system"` proc is UB/abort —
    // contain it and fall through to CallNextHookEx (record-never-
    // suppress: the hook still passes the event on).
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: l_param points to a KBDLLHOOKSTRUCT for the duration of the
        // callback. C# `KeyboardCallback` never inspects `code` — it records
        // EVERY callback (HC_ACTION, HC_NOREMOVE, HC_SYSMODALUP alike), so
        // neither do we.
        {
            let s = unsafe { *(l_param.0 as *const KBDLLHOOKSTRUCT) };
            // C# `KeyboardCallback` forwards EVERY key event — no injected
            // check — so playback input recorded mid-session lands in the
            // macro exactly like the original.
            let flags = s.flags.0;
            let ev = RecordedInput::Key {
                vk: s.vkCode,
                scan: s.scanCode,
                flags,
                up: flags & pure::LLKHF_UP != 0,
                sys: matches!(w_param.0 as u32, WM_SYSKEYDOWN | WM_SYSKEYUP),
            };
            // Proc-side event tick — `GetTickCount64`, the same clock domain
            // as `PlatformHost::tick_count`, so `Recorder::add_delay` can
            // measure event-to-event time like the C# synchronous callback.
            let time_ms = super::tick_count();
            if let Some(slot) = RECORDER_TX
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                // Hook-time gate (xplat `_recording && !_paused` inside the
                // proc): paused/stopped input is dropped here, never enqueued.
                // The slot lock is held across gate-check + send — `flush`
                // relies on that to quiesce in-flight procs.
                if slot.gate.load(Ordering::Acquire) {
                    let _ = slot.tx.send(TapMsg::Event { ev, time_ms });
                }
            }
        }
    }));
    // Always pass through: recording observes, never suppresses
    // (C# returns CallNextHookEx unconditionally).
    unsafe { CallNextHookEx(None, n_code, w_param, l_param) }
}

unsafe extern "system" fn mouse_hook_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    // Same panic containment as `kbd_hook_proc`: a panic inside the
    // `extern "system"` proc must not unwind across the FFI boundary.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: l_param points to a MSLLHOOKSTRUCT for the duration of the
        // callback. C# `MouseCallback` likewise ignores `code` entirely.
        {
            let s = unsafe { *(l_param.0 as *const MSLLHOOKSTRUCT) };
            let ev = RecordedInput::Mouse {
                msg: w_param.0 as u32,
                x: s.pt.x,
                y: s.pt.y,
                mouse_data: s.mouseData,
            };
            // Same proc-side tick as the keyboard proc — see above.
            let time_ms = super::tick_count();
            if let Some(slot) = RECORDER_TX
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                if slot.gate.load(Ordering::Acquire) {
                    let _ = slot.tx.send(TapMsg::Event { ev, time_ms });
                }
            }
        }
    }));
    unsafe { CallNextHookEx(None, n_code, w_param, l_param) }
}

// ---------------------------------------------------------------------------
// WatchAnyInput (polling port of WinInputHook.WatchAnyInput)
// ---------------------------------------------------------------------------

/// RAII guard for [`watch_any_input`]; dropping cancels the poll loop.
pub struct AnyInputWatch {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for AnyInputWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Port of `WinInputHook.WatchAnyInput`: polls `GetAsyncKeyState` for every
/// VK 1..0xFE (the explicit mouse-button VKs 1,2,4,5,6 are inside that range)
/// plus cursor-position changes every 25 ms; fires `on_input` once on the
/// first hit. Wheel has no async state — same blind spot as the C#.
pub fn watch_any_input(on_input: Box<dyn FnMut() + Send>) -> Option<Box<dyn InputWatch>> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let handle = std::thread::Builder::new()
        .name("WatchAnyInput".into())
        .spawn(move || {
            let mut last_pos = cursor_pos();
            let mut on_input = on_input;
            while !stop2.load(Ordering::Relaxed) {
                let mut hit = false;
                // SAFETY: GetAsyncKeyState is a pure query.
                for vk in 1..0xFFi32 {
                    if (unsafe { GetAsyncKeyState(vk) } as u16) & 0x8000 != 0 {
                        hit = true;
                        break;
                    }
                }
                let pos = cursor_pos();
                if pos.is_some() && last_pos.is_some() && pos != last_pos {
                    hit = true;
                }
                last_pos = pos;
                if hit {
                    // A panicking callback must not silently kill the
                    // poll thread — same guard as the hook dispatcher.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_input()));
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        })
        .ok()?;
    Some(Box::new(AnyInputWatch {
        stop,
        join: Some(handle),
    }))
}
