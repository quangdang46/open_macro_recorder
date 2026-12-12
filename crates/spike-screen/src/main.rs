// Spike: prove the input/capture primitives needed for a implementation of
// OpenMacroRecorder work on macOS:
//   1. enigo 0.6  — absolute mouse move, click, text entry, modified key
//   2. xcap 0.8   — primary-monitor capture latency (FIND IMAGE feasibility)
//   3. CGEventGetLocation cursor polling rate (via core-graphics)
//   4. arboard 3.7 — clipboard text round-trip
//   5. rfd async file dialog driven from Slint via slint::spawn_local
//   6. the Slint window itself
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

slint::slint! {
    import { Button } from "std-widgets.slint";

    export component MainWindow inherits Window {
        width: 560px;
        height: 420px;
        Text {
            text: "spike-screen: input/capture/clipboard/dialog spike\n\n" + root.log;
        }
        in property <string> log: "";
        callback pick_file();
        Button {
            text: "Pick file (rfd async)";
            x: 12px; y: parent.height - 44px;
            clicked => { root.pick_file(); }
        }
    }
}

type Log = Arc<Mutex<Vec<String>>>;

fn push(log: &Log, msg: impl Into<String>) {
    let msg = msg.into();
    println!("{msg}");
    log.lock().unwrap().push(msg);
}

fn run_enigo_tests(log: &Log) {
    use enigo::{Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};

    let mut enigo = match Enigo::new(&Settings::default()) {
        Ok(e) => {
            push(log, "[enigo] Enigo::new: OK");
            e
        }
        Err(e) => {
            push(
                log,
                format!("[enigo] Enigo::new: FAIL {e:?} (needs Accessibility permission)"),
            );
            return;
        }
    };

    let r = enigo.move_mouse(320, 240, Coordinate::Abs);
    push(log, format!("[enigo] move_mouse(320,240,Abs): {r:?}"));

    let r = enigo.button(Button::Left, Direction::Click);
    push(log, format!("[enigo] left click: {r:?}"));

    let r = enigo.text("hello");
    push(log, format!("[enigo] text \"hello\": {r:?}"));

    // Modified key: hold Shift, click 'x', release Shift.
    let r1 = enigo.key(Key::Shift, Direction::Press);
    let r2 = enigo.key(Key::Unicode('x'), Direction::Click);
    let r3 = enigo.key(Key::Shift, Direction::Release);
    push(
        log,
        format!("[enigo] Shift+'x': press={r1:?} click={r2:?} release={r3:?}"),
    );
}

fn run_xcap_tests(log: &Log) {
    use xcap::Monitor;

    let monitors = match Monitor::all() {
        Ok(m) => m,
        Err(e) => {
            push(
                log,
                format!("[xcap] Monitor::all: FAIL {e} (needs Screen Recording permission)"),
            );
            return;
        }
    };
    let primary = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or_else(|| monitors.first());
    let Some(monitor) = primary else {
        push(log, "[xcap] no monitors found");
        return;
    };
    push(
        log,
        format!(
            "[xcap] monitor \"{}\" {}x{} primary={:?}",
            monitor.name().unwrap_or_default(),
            monitor.width().unwrap_or(0),
            monitor.height().unwrap_or(0),
            monitor.is_primary().unwrap_or(false),
        ),
    );

    // Warm-up capture (first capture can be slow / may trigger permission prompt).
    let t0 = Instant::now();
    let first = monitor.capture_image();
    match &first {
        Ok(img) => push(
            log,
            format!(
                "[xcap] warmup capture: {}x{} rgba in {:?}",
                img.width(),
                img.height(),
                t0.elapsed()
            ),
        ),
        Err(e) => {
            push(
                log,
                format!("[xcap] warmup capture: FAIL {e} (Screen Recording permission?)"),
            );
            return;
        }
    }

    const ITERS: usize = 20;
    let mut times = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        match monitor.capture_image() {
            Ok(_) => times.push(t.elapsed().as_secs_f64() * 1000.0),
            Err(e) => {
                push(
                    log,
                    format!("[xcap] capture iter {}: FAIL {e}", times.len()),
                );
                break;
            }
        }
    }
    if !times.is_empty() {
        let min = times.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = times.iter().cloned().fold(0.0, f64::max);
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        push(
            log,
            format!(
                "[xcap] capture latency over {} iters: min={min:.1}ms avg={avg:.1}ms max={max:.1}ms",
                times.len()
            ),
        );
    }
}

#[cfg(target_os = "macos")]
fn run_cursor_poll_test(log: &Log) {
    use core_graphics::event::CGEvent;
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

    let source = match CGEventSource::new(CGEventSourceStateID::CombinedSessionState) {
        Ok(s) => s,
        Err(_) => {
            push(log, "[cursor] CGEventSource::new: FAIL");
            return;
        }
    };
    let event = match CGEvent::new(source) {
        Ok(e) => e,
        Err(_) => {
            push(log, "[cursor] CGEvent::new: FAIL");
            return;
        }
    };

    // Poll for ~2s, report achieved rate.
    let duration = Duration::from_secs(2);
    let start = Instant::now();
    let mut count = 0u64;
    let mut last = event.location();
    while start.elapsed() < duration {
        last = event.location();
        count += 1;
    }
    let hz = count as f64 / start.elapsed().as_secs_f64();
    push(
        log,
        format!(
            "[cursor] CGEventGetLocation poll: {count} samples in {:?} = {hz:.0} Hz (pos {:.0},{:.0})",
            start.elapsed(),
            last.x,
            last.y
        ),
    );
}

#[cfg(not(target_os = "macos"))]
fn run_cursor_poll_test(log: &Log) {
    push(log, "[cursor] core-graphics is macOS-only — skipped");
}

fn run_clipboard_test(log: &Log) {
    let mut cb = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(e) => {
            push(log, format!("[arboard] Clipboard::new: FAIL {e}"));
            return;
        }
    };
    let payload = "spike-screen-clipboard-roundtrip";
    match cb.set_text(payload) {
        Ok(()) => match cb.get_text() {
            Ok(text) if text == payload => push(log, "[arboard] text round-trip: OK"),
            Ok(text) => push(log, format!("[arboard] round-trip mismatch: got {text:?}")),
            Err(e) => push(log, format!("[arboard] get_text: FAIL {e}")),
        },
        Err(e) => push(log, format!("[arboard] set_text: FAIL {e}")),
    }
}

fn main() -> anyhow::Result<()> {
    // Headless mode for clean latency measurement: `--capture-only` runs just
    // the xcap benchmark without the Slint window, enigo or rfd.
    if std::env::args().any(|a| a == "--capture-only") {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        run_xcap_tests(&log);
        run_cursor_poll_test(&log);
        return Ok(());
    }

    let app = MainWindow::new()?;
    let log: Log = Arc::new(Mutex::new(Vec::new()));

    push(&log, "[main] spike-screen starting");

    // Blocking capability tests run off the UI thread; results stream to the UI
    // via the shared log buffer drained by a slint::Timer below.
    // NOTE: enigo tests are NOT here — see the timer below.
    {
        let log = log.clone();
        std::thread::spawn(move || {
            run_xcap_tests(&log);
            run_cursor_poll_test(&log);
            run_clipboard_test(&log);
            push(&log, "[main] all background tests finished");
        });
    }

    // NOTE: slint::Timer handles must stay alive — dropping one cancels it —
    // so all timers are bound in main() scope until app.run() returns.

    // enigo's key() path calls TextInputSource (TSM) APIs that hard-assert the
    // main dispatch queue — calling them off the main thread SIGTRAPs the whole
    // process (verified via crash report). Run all enigo tests on the UI thread
    // via a single-shot timer shortly after startup.
    let enigo_timer = {
        let log = log.clone();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(1000),
            move || run_enigo_tests(&log),
        );
        timer
    };

    // Drain the shared log buffer into the Slint property ~4x/sec.
    let drain_timer = {
        let weak = app.as_weak();
        let log = log.clone();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(250),
            move || {
                let Some(app) = weak.upgrade() else { return };
                let batch: Vec<String> = {
                    let mut buf = log.lock().unwrap();
                    std::mem::take(&mut *buf)
                };
                if batch.is_empty() {
                    return;
                }
                let mut text = app.get_log().to_string();
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&batch.join("\n"));
                app.set_log(text.into());
            },
        );
        timer
    };

    // rfd async file dialog via slint::spawn_local, triggered by the button.
    {
        let log = log.clone();
        app.on_pick_file(move || {
            let log = log.clone();
            let _ = slint::spawn_local(async move {
                let path = rfd::AsyncFileDialog::new().pick_file().await;
                let msg = match path {
                    Some(p) => format!("[rfd] picked: {}", p.path().display()),
                    None => "[rfd] dialog cancelled".to_string(),
                };
                push(&log, msg); // drained into the UI by the timer
            });
        });
    }

    // Auto-open the dialog once shortly after startup so a plain run proves the
    // pattern without needing a click (cancel it to continue).
    let dialog_timer = {
        let weak = app.as_weak();
        let log = log.clone();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::SingleShot,
            // Opened after the background capture/poll tests (~8s) so the
            // synthetic input events and the modal panel don't overlap them.
            Duration::from_millis(10_000),
            move || {
                let weak = weak.clone();
                let log2 = log.clone();
                push(&log2, "[rfd] auto-open timer fired");
                let _ = slint::spawn_local(async move {
                    println!("[rfd] spawn_local future polled, opening dialog");
                    let path = rfd::AsyncFileDialog::new()
                        .set_title("spike-screen: pick any file")
                        .pick_file()
                        .await;
                    let _ = path; // result reported via the button path too; keep run unblocked
                    if let Some(app) = weak.upgrade() {
                        let mut text = app.get_log().to_string();
                        text.push_str("\n[rfd] auto-open dialog closed");
                        app.set_log(text.into());
                    }
                });
            },
        );
        timer
    };

    let _keep_alive = (enigo_timer, drain_timer, dialog_timer);
    app.run()?;
    Ok(())
}
