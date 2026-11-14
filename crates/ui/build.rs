fn main() {
    println!("cargo:rerun-if-changed=src/hotkey_control.slint");
    println!("cargo:rerun-if-changed=src/demo.slint");
    println!("cargo:rerun-if-changed=ui/main_window.slint");
    println!("cargo:rerun-if-changed=ui/caption_button.slint");
    println!("cargo:rerun-if-changed=ui/menus.slint");
    println!("cargo:rerun-if-changed=ui/palette_rail.slint");
    println!("cargo:rerun-if-changed=ui/command_list.slint");
    println!("cargo:rerun-if-changed=ui/context_menu.slint");
    println!("cargo:rerun-if-changed=ui/playback_strip.slint");
    println!("cargo:rerun-if-changed=ui/record_strip.slint");
    slint_build::compile("src/hotkey_control.slint").unwrap();
    slint_build::compile("src/demo.slint").unwrap();
    slint_build::compile("ui/menus.slint").unwrap();
    slint_build::compile("ui/palette_rail.slint").unwrap();
    // CommandList is also imported by main_window.slint (its CommandRow
    // struct lands in main_window.rs's public API); lib.rs wraps this
    // generated file in `command_list_widget` to avoid the collision.
    slint_build::compile("ui/command_list.slint").unwrap();
    // ContextMenu/ContextMenuPanel are also imported by main_window.slint
    // (its ContextMenuItem struct lands in main_window.rs's public API);
    // lib.rs wraps this generated file in `context_menu_widget`.
    slint_build::compile("ui/context_menu.slint").unwrap();
    slint_build::compile("ui/caption_button.slint").unwrap();
    slint_build::compile("ui/main_window.slint").unwrap();

    // PlaybackForm/RecordForm borderless strips (bead ui-strips-zpa).
    // Each is a top-level Window; PlaybackStrip/RecordStrip names are unique.
    slint_build::compile("ui/playback_strip.slint").unwrap();
    slint_build::compile("ui/record_strip.slint").unwrap();

    // Edit*Form dialogs (beads edit1/edit2/edit3). Each file is its own
    // slint-build entry so the generated .rs files land in OUT_DIR; lib.rs
    // wiring is owned by the ui-shell agent.
    println!("cargo:rerun-if-changed=ui/edit_dialog_base.slint");
    println!("cargo:rerun-if-changed=ui/dialog_window.slint");
    println!("cargo:rerun-if-changed=ui/dialog_caption.slint");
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

    // Edit*Form dialogs batch 4 (bead edit4-r2x): IF/repeat/flow/misc.
    slint_build::compile("ui/dialogs/edit4_if_message.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_if_clip.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_if_cur_iter.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_repeat.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_goto.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_label.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_comment.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_shutdown.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_ras.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_message_box.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_url.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_play_macro.slint").unwrap();
    slint_build::compile("ui/dialogs/edit4_csharp.slint").unwrap();

    // Misc dialogs (bead misc-k3x). misc_widgets.slint is an import-only
    // helper (WinSpinInt/WinRadioML/WinCheckBox/WinLink) and needs no entry.
    slint_build::compile("ui/dialogs/misc_welcome.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_settings.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_schedule.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_bulk_timeouts.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_prompt.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_about.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_trial.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_update_progress.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_update_fail.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_exception.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_color_picker.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_image_overlay.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_hotkey_bind.slint").unwrap();
    slint_build::compile("ui/dialogs/misc_input_box.slint").unwrap();

    // Hotkey Macro Launcher window (bead launcher-window). Exports
    // LauncherWindow/LauncherRow — unique names, no module wrapper needed.
    println!("cargo:rerun-if-changed=ui/launcher_window.slint");
    slint_build::compile("ui/launcher_window.slint").unwrap();

    // Launcher dialogs (bead launcher-dialogs-kbd): EditHotkeyForm +
    // SettingsForm ports. Unique component names — no module wrapper.
    println!("cargo:rerun-if-changed=ui/dialogs/launcher_edit_hotkey.slint");
    println!("cargo:rerun-if-changed=ui/dialogs/launcher_settings.slint");
    slint_build::compile("ui/dialogs/launcher_edit_hotkey.slint").unwrap();
    slint_build::compile("ui/dialogs/launcher_settings.slint").unwrap();
}
