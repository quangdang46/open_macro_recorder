// Spike: prove Slint + global-hotkey + rdev + enigo coexist on macOS.
slint::slint! {
    export component MainWindow inherits Window {
        width: 400px; height: 200px;
        Text { text: "Spike: press Ctrl+Alt+K globally, or type here"; }
    }
}

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager};

fn main() {
    let app = MainWindow::new().unwrap();

    // rdev listener thread — records global key/mouse events
    std::thread::spawn(|| {
        let _ = rdev::listen(|event| {
            if let rdev::EventType::KeyPress(k) = event.event_type {
                println!("[rdev] key press: {:?}", k);
            }
        });
    });

    // global hotkey
    let manager = GlobalHotKeyManager::new().expect("hotkey manager");
    let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyK);
    manager.register(hotkey).expect("register");
    GlobalHotKeyEvent::set_event_handler(Some(Box::new(|event: GlobalHotKeyEvent| {
        println!("[hotkey] event id={} state={:?}", event.id(), event.state());
    })));

    app.run().unwrap();
}
