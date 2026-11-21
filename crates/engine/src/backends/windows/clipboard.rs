//! Clipboard for the Windows backend — port of `WindowsBackend`'s
//! `ClipboardGet`/`ClipboardSet`/`ClipboardClear`/`ClipboardSnapshotAll`/
//! `ClipboardRestoreAll` (CF_UNICODETEXT text plus an all-formats
//! HGLOBAL snapshot).

use std::time::Duration;

use windows::Win32::Foundation::GlobalFree;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetOpenClipboardWindow,
    OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GLOBAL_ALLOC_FLAGS,
};

/// `CF_UNICODETEXT`.
const CF_UNICODETEXT: u32 = 13;
/// `CF_TEXT` — the ANSI (system codepage) rendering .NET's
/// `Clipboard.SetDataObject(string)` exposes alongside CF_UNICODETEXT.
const CF_TEXT: u32 = 1;
/// `GMEM_MOVEABLE | GMEM_DDESHARE` — 0x2002, the flags the C#
/// `GlobalAlloc(8194)` used for clipboard payloads (not ZEROINIT).
const GMEM_FLAGS: u32 = 0x2002;
/// GDI-handle clipboard formats that cannot round-trip through HGLOBAL
/// memory — skipped by the snapshot. C# `ClipboardHelper.GetClipboard`
/// enumerates ALL formats, but for these the "data" is a GDI handle, not
/// an HGLOBAL, so its `GlobalSize`/`GlobalLock`/`Marshal.Copy` produces
/// unusable bytes anyway; skipping is the practical equivalent.
/// (`CF_BITMAP`=2, `CF_PALETTE`=9, `CF_ENHMETAFILE`=14).
/// `CF_METAFILEPICT` (3) is NOT skipped: its clipboard payload is an
/// HGLOBAL `METAFILEPICT` struct, which copies/restores cleanly — the
/// reference original round-trips it.
const SKIPPED_FORMATS: [u32; 3] = [2, 9, 14];

/// `OpenClipboardSafe` — retry for ~100 ms like the C# (another process may
/// hold the clipboard briefly).
fn open_clipboard() -> bool {
    for _ in 0..10 {
        // SAFETY: NULL owner = associate with the current task.
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn close_clipboard() {
    // SAFETY: balances a successful OpenClipboard.
    unsafe {
        let _ = CloseClipboard();
    }
}

/// `ClipboardGet` — CF_UNICODETEXT as a Rust String. The C# returns
/// `""` on EVERY failure path (open fail, no CF_UNICODETEXT, lock
/// fail), so this never returns `None`: an unreadable clipboard reads
/// as empty text, which also makes `SetClipboardValue`'s 1 s verify
/// poll run to the deadline under contention like the original.
pub fn clipboard_get_text() -> Option<String> {
    if !open_clipboard() {
        return Some(String::new());
    }
    let result = (|| {
        // SAFETY: clipboard is open; handle is valid until CloseClipboard.
        let Some(handle) = unsafe { GetClipboardData(CF_UNICODETEXT) }.ok() else {
            return Some(String::new());
        };
        let hglobal = HGLOBAL(handle.0);
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return Some(String::new());
        }
        // Read UTF-16 code units up to the NUL terminator, bounded by the
        // HGLOBAL size so a non-NUL-terminated CF_UNICODETEXT can't read
        // past the allocation (compatibility guard; well-formed data always has
        // the terminator inside `GlobalSize`). No artificial cap — the
        // original marshals the full buffer.
        let max_units = unsafe { GlobalSize(hglobal) } / 2;
        let mut len = 0usize;
        // SAFETY: `len < max_units` keeps the read inside the GlobalLock'ed
        // HGLOBAL (GlobalSize bytes = GlobalSize/2 UTF-16 units).
        let wide = ptr as *const u16;
        while len < max_units && unsafe { *wide.add(len) } != 0 {
            len += 1;
        }
        let units = unsafe { std::slice::from_raw_parts(ptr as *const u16, len) };
        let text = String::from_utf16_lossy(units);
        // SAFETY: balances GlobalLock.
        unsafe {
            let _ = GlobalUnlock(hglobal);
        };
        Some(text)
    })();
    close_clipboard();
    result
}

/// `ClipboardHelper.SetClipboardValue`'s contention gate — poll
/// `GetOpenClipboardWindow()` and give up after ~1 s (20 × 50 ms)
/// like the C# `while … Thread.Sleep(50); num > 20 → return` — which
/// returns WITHOUT writing. Returns `false` when the clipboard stayed
/// contended so the caller skips the write entirely.
fn wait_for_clipboard_free() -> bool {
    for _ in 0..20 {
        // SAFETY: plain user32 query, no state. Error → treat as free.
        let free = unsafe { GetOpenClipboardWindow() }
            .map(|h| h.0.is_null())
            .unwrap_or(true);
        if free {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// `ClipboardSet` — EmptyClipboard once, then SetClipboardData for both
/// CF_UNICODETEXT (NUL-terminated UTF-16 HGLOBAL) and CF_TEXT (NUL-
/// terminated ANSI/CP_ACP bytes) — the two formats .NET's
/// `Clipboard.SetDataObject(string)` publishes.
pub fn clipboard_set_text(text: &str) {
    // C# `SetClipboardValue` returns without writing when the
    // clipboard stays contended past the ~1 s poll — under sustained
    // contention the original leaves the clipboard untouched.
    if !wait_for_clipboard_free() {
        return;
    }
    if !open_clipboard() {
        return;
    }
    // SAFETY: clipboard is open.
    unsafe {
        let _ = EmptyClipboard();
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0); // NUL terminator
        let bytes = units.len() * 2;
        let hmem = match GlobalAlloc(GLOBAL_ALLOC_FLAGS(GMEM_FLAGS), bytes) {
            Ok(h) => h,
            Err(_) => {
                close_clipboard();
                return;
            }
        };
        let ptr = GlobalLock(hmem);
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, ptr as *mut u8, bytes);
            let _ = GlobalUnlock(hmem);
            // SetClipboardData takes ownership of the handle on success
            // only — free it ourselves on failure or it leaks.
            if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))).is_err() {
                let _ = GlobalFree(Some(hmem));
            }
        } else {
            let _ = GlobalUnlock(hmem);
            let _ = GlobalFree(Some(hmem));
        }
        // CF_TEXT: .NET marshals a string to CF_TEXT in the system ANSI
        // codepage (CP_ACP) — `super::ansi_c_string` is the same
        // WideCharToMultiByte conversion, NUL-terminated.
        if let Some(ansi) = super::ansi_c_string(text) {
            let bytes = ansi.len();
            if let Ok(hmem_ansi) = GlobalAlloc(GLOBAL_ALLOC_FLAGS(GMEM_FLAGS), bytes) {
                let ptr = GlobalLock(hmem_ansi);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(ansi.as_ptr(), ptr as *mut u8, bytes);
                    let _ = GlobalUnlock(hmem_ansi);
                    if SetClipboardData(CF_TEXT, Some(HANDLE(hmem_ansi.0))).is_err() {
                        let _ = GlobalFree(Some(hmem_ansi));
                    }
                } else {
                    let _ = GlobalUnlock(hmem_ansi);
                    let _ = GlobalFree(Some(hmem_ansi));
                }
            }
        }
    }
    close_clipboard();
}

/// `ClipboardClear` — open + EmptyClipboard + close.
pub fn clipboard_clear() {
    if open_clipboard() {
        // SAFETY: clipboard is open.
        unsafe {
            let _ = EmptyClipboard();
        }
        close_clipboard();
    }
}

/// One clipboard format payload — `(format, raw bytes)` pairs, the Rust
/// equivalent of the C# `List<ClipFormat>`.
pub type ClipboardSnapshot = Vec<(u32, Vec<u8>)>;

/// `ClipboardSnapshotAll` — enumerate every clipboard format, skipping the
/// GDI-handle formats, and copy each HGLOBAL payload. Returns an empty vec
/// when the clipboard can't be opened (C# returned an empty list, not null).
pub fn clipboard_snapshot_formats() -> ClipboardSnapshot {
    let mut list = ClipboardSnapshot::new();
    if !open_clipboard() {
        return list;
    }
    // SAFETY: clipboard is open for the duration of the enumeration.
    unsafe {
        let mut format = 0u32;
        loop {
            format = EnumClipboardFormats(format);
            if format == 0 {
                break;
            }
            if SKIPPED_FORMATS.contains(&format) {
                continue;
            }
            let Ok(handle) = GetClipboardData(format) else {
                continue;
            };
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal);
            if ptr.is_null() {
                // Not an HGLOBAL-backed format (e.g. owner-drawn).
                continue;
            }
            let size = GlobalSize(hglobal);
            // C# `ClipboardSnapshotAll` skips `size > int.MaxValue`.
            if size <= i32::MAX as usize {
                let bytes = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
                list.push((format, bytes));
            }
            let _ = GlobalUnlock(hglobal);
        }
    }
    close_clipboard();
    list
}

/// `ClipboardRestoreAll` — EmptyClipboard then re-set every snapshotted
/// format from freshly allocated HGLOBALs.
pub fn clipboard_restore_formats(snapshot: ClipboardSnapshot) {
    if !open_clipboard() {
        return;
    }
    // SAFETY: clipboard is open.
    unsafe {
        let _ = EmptyClipboard();
        for (format, data) in snapshot {
            let bytes = data.len();
            let Ok(hmem) = GlobalAlloc(GLOBAL_ALLOC_FLAGS(GMEM_FLAGS), bytes.max(1)) else {
                continue;
            };
            // GlobalLock failure leaves the HGLOBAL unwritten — free and
            // skip rather than publishing garbage bytes (same guard as
            // clipboard_set_text; reference C# would throw here).
            if bytes > 0 {
                let ptr = GlobalLock(hmem);
                if ptr.is_null() {
                    let _ = GlobalFree(Some(hmem));
                    continue;
                }
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, bytes);
                let _ = GlobalUnlock(hmem);
            }
            if SetClipboardData(format, Some(HANDLE(hmem.0))).is_err() {
                let _ = GlobalFree(Some(hmem));
            }
        }
    }
    close_clipboard();
}
