fn main() {
    println!("cargo:rerun-if-changed=src/hotkey_control.slint");
    println!("cargo:rerun-if-changed=src/demo.slint");
    println!("cargo:rerun-if-changed=ui/main_window.slint");
    println!("cargo:rerun-if-changed=ui/menus.slint");
    println!("cargo:rerun-if-changed=ui/palette_rail.slint");
    slint_build::compile("src/hotkey_control.slint").unwrap();
    slint_build::compile("src/demo.slint").unwrap();
    slint_build::compile("ui/menus.slint").unwrap();
    slint_build::compile("ui/palette_rail.slint").unwrap();
    slint_build::compile("ui/main_window.slint").unwrap();
}
