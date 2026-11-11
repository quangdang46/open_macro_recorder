fn main() {
    println!("cargo:rerun-if-changed=src/hotkey_control.slint");
    println!("cargo:rerun-if-changed=src/demo.slint");
    slint_build::compile("src/hotkey_control.slint").unwrap();
    slint_build::compile("src/demo.slint").unwrap();
    slint_build::compile("ui/palette_rail.slint").unwrap();
}
