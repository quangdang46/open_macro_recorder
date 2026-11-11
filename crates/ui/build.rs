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

    // Edit*Form dialogs (beads edit1/edit2/edit3). Each file is its own
    // slint-build entry so the generated .rs files land in OUT_DIR; lib.rs
    // wiring is owned by the ui-shell agent.
    println!("cargo:rerun-if-changed=ui/edit_dialog_base.slint");
    println!("cargo:rerun-if-changed=ui/dialogs");
    slint_build::compile("ui/edit_dialog_base.slint").unwrap();
    slint_build::compile("ui/dialogs/edit1_mouse.slint").unwrap();
    slint_build::compile("ui/dialogs/edit1_keyboard.slint").unwrap();
    slint_build::compile("ui/dialogs/edit1_delay.slint").unwrap();
    slint_build::compile("ui/dialogs/edit1_wait_for_window.slint").unwrap();
    slint_build::compile("ui/dialogs/edit1_wait_for_user.slint").unwrap();
    slint_build::compile("ui/dialogs/edit1_wait_process.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_file_open.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_copy_file.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_del_file.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_if_file_exists.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_close_window.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_switch_to_window.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_move_wnd.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_if_window_exists.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_if_wnd_in_focus.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_if_process.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_set_clip.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_incr_clip.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_type_text.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_type_date.slint").unwrap();
    slint_build::compile("ui/dialogs/edit2_type_envir.slint").unwrap();
    slint_build::compile("ui/dialogs/edit3_find_pixel.slint").unwrap();
    slint_build::compile("ui/dialogs/edit3_if_pixel.slint").unwrap();
    slint_build::compile("ui/dialogs/edit3_if_pixel_found.slint").unwrap();
    slint_build::compile("ui/dialogs/edit3_find_image.slint").unwrap();
    slint_build::compile("ui/dialogs/edit3_if_image.slint").unwrap();
}
