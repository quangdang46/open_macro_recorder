//! E2E permission probe — reports macOS TCC preflight status and runs
//! functional checks for each gated capability. Run:
//!   cargo run -p openrecorder-engine --example e2e_perm_probe
//!
//! macOS-only in behaviour: on other platforms the probe prints a short
//! message and exits non-zero. The stub `main` exists so that plain
//! `cargo test -p openrecorder-engine` still compiles the example harness
//! on Linux/Windows (previously the `#![cfg(target_os = "macos")]` crate
//! attribute left no `main` at all there — E0601).

#[cfg(target_os = "macos")]
use openrecorder_engine::backends::macos::{permissions, MacInputRecorder, MacosHost};
#[cfg(target_os = "macos")]
use openrecorder_engine::host::PlatformHost;
#[cfg(target_os = "macos")]
use openrecorder_engine::primitives::{HotkeyModifiers, Rect};
#[cfg(target_os = "macos")]
use openrecorder_engine::KeyboardEventType;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
fn main() {
    println!("=== preflight ===");
    println!(
        "accessibility:     {}",
        permissions::preflight_accessibility()
    );
    println!(
        "input_monitoring:  {}",
        permissions::preflight_input_monitoring()
    );
    println!(
        "screen_recording:  {}",
        permissions::preflight_screen_recording()
    );

    let host = MacosHost::new();

    println!("\n=== cursor inject (Accessibility) ===");
    let before = host.get_cursor_pos();
    println!("cursor before: {before:?}");
    if let Some((x, y)) = before {
        host.set_cursor_pos(x + 60, y);
        std::thread::sleep(Duration::from_millis(300));
        let after = host.get_cursor_pos();
        println!("cursor after +60px: {after:?}");
        host.set_cursor_pos(x, y);
        std::thread::sleep(Duration::from_millis(200));
        println!("cursor restored: {:?}", host.get_cursor_pos());
        match after {
            Some((ax, _)) if ax == x + 60 => println!("RESULT inject: WORKS"),
            _ => println!("RESULT inject: BLOCKED (cursor did not move)"),
        }
    }

    println!("\n=== screen capture (Screen Recording) ===");
    let cap = host.capture_screen_rgb24(Rect {
        left: 0,
        top: 0,
        right: 64,
        bottom: 64,
    });
    match &cap {
        Some(c) => {
            println!(
                "capture 64x64: {} bytes, {}x{}",
                c.rgb24.len(),
                c.width,
                c.height
            );
            // Wallpaper-only capture under missing permission tends to be
            // a uniform colour; sample a few pixels for variance.
            let mut uniq = std::collections::HashSet::new();
            for i in (0..c.rgb24.len().min(4096)).step_by(300) {
                uniq.insert(&c.rgb24[i..i + 3]);
            }
            println!("distinct sampled colours: {}", uniq.len());
            println!(
                "RESULT capture: {}",
                if uniq.len() > 2 {
                    "WORKS (non-uniform image)"
                } else {
                    "SUSPECT (uniform image — likely no Screen Recording)"
                }
            );
        }
        None => println!("RESULT capture: FAILED (None)"),
    }
    println!("pixel(10,10) rgb: {:?}", host.get_pixel_rgb(10, 10));

    println!("\n=== key inject (Accessibility) ===");
    // Send a harmless Shift keydown/up; cannot observe directly, but
    // CGEventPost without trust silently drops. Report only that the call
    // did not panic.
    host.send_key(0x10, KeyboardEventType::KeyDown); // VK_SHIFT
    host.send_key(0x10, KeyboardEventType::KeyUp);
    println!("send_key VK_SHIFT down/up: returned without panic");

    println!("\n=== global hotkey (Accessibility) ===");
    let ok = host.try_register_hotkey(
        0x7B,
        HotkeyModifiers::NONE,
        Box::new(|| println!("[probe] hotkey fired")),
    );
    println!("try_register_hotkey(F24-ish vk=0x7B, no mods): {ok}");
    host.unregister_hotkeys();

    println!("\n=== watch_any_input / event tap (Input Monitoring) ===");
    let got = Arc::new(AtomicBool::new(false));
    let got2 = Arc::clone(&got);
    let watch = host.watch_any_input(Box::new(move || {
        got2.store(true, Ordering::SeqCst);
    }));
    match watch {
        Some(_) => println!("watch_any_input: tap created"),
        None => println!("watch_any_input: FAILED to create tap"),
    }
    // Inject a mouse move via our own host to try to wake the tap.
    if let Some((x, y)) = host.get_cursor_pos() {
        host.set_cursor_pos(x + 5, y);
        host.set_cursor_pos(x, y);
    }
    std::thread::sleep(Duration::from_millis(800));
    println!(
        "tap fired by injected event: {}",
        got.load(Ordering::SeqCst)
    );
    drop(watch);

    println!("\n=== MacInputRecorder (Input Monitoring) ===");
    let mut rec = MacInputRecorder::new();
    let started = rec.start();
    println!("recorder.start(): {started}");
    if started {
        // wiggle the (injected) cursor to generate events
        if let Some((x, y)) = host.get_cursor_pos() {
            host.set_cursor_pos(x + 3, y);
            host.set_cursor_pos(x, y);
        }
        std::thread::sleep(Duration::from_millis(500));
        let evs = rec.drain_events();
        println!("events captured in 500ms: {}", evs.len());
        for e in evs.iter().take(5) {
            println!("  {e:?}");
        }
        rec.stop();
    }

    println!("\n=== clipboard ===");
    host.clipboard_set_text("openrecorder-e2e-probe");
    std::thread::sleep(Duration::from_millis(100));
    println!("clipboard round-trip: {:?}", host.clipboard_get_text());

    println!("\n=== window list (Screen Recording-ish) ===");
    let titles = host.window_titles();
    println!("titled windows visible: {}", titles.len());
    for t in titles.iter().take(10) {
        println!("  {t}");
    }
    println!("foreground: {:?}", host.foreground_window_title());
    println!("foreground rect: {:?}", host.get_foreground_window_rect());

    let _ = Instant::now();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("e2e_perm_probe is macOS-only: it probes macOS TCC permissions (Accessibility, Input Monitoring, Screen Recording) via the macOS backend, which is unavailable on this platform.");
    std::process::exit(1);
}
