pub mod backends;
pub mod clipboard;
pub mod collection;
pub mod command;
pub mod commands;
pub mod commands_if;
pub mod commands_wait;
pub mod host;
pub mod mcr;
pub mod primitives;
pub mod screen_match;
pub mod settings;
pub mod settings_store;

pub use backends::{create_host, create_playback_host, HeadlessHost, MockHost, RecordedCall};
pub use clipboard::{
    clipboard_matches, clipboard_text, clipboard_value_matches, empty_clipboard,
    increment_clipboard, paste, restore, set_clipboard_value, snapshot_all,
    type_text_via_clipboard, ClipboardSnapshot,
};
pub use collection::{
    FileMacroParser, MacroCommandsCollection, MacroFileParser, DUP_LABEL_WARNING,
};
pub use command::{
    escape_text, hotkey_string, is_integer, is_numeric, like, pause_execution, send_control_v,
    unescape_text, CommandContext, CommandKind, ItemColor, MacroCommand, RepeatState,
    SharedCommand,
};
pub use host::{InputWatch, PlatformHost, PlaybackHost, ScreenCaptureRgb24};
pub use primitives::{
    key_name_by_vk, vk_by_key_name, ClipboardCompareType, CoordinatesMode, HotkeyModifiers,
    KeyboardEventType, MouseEventCodes, Rect, ShutdownType,
};
pub use screen_match::{
    capture_with_cursor_park, decode_base64_image, decode_to_rgb24, find_pixel,
    get_bitmap_as_base64, get_pixel_color, image_search_region, match_center_screen_pos,
    search_bitmap, set_cursor_to_match, Rgb24Data, Rgb24Image,
};
pub use settings::Settings;
pub use settings_store::{
    add_recent_file, config_dir, load_recent_files, load_recent_files_from, load_settings,
    load_settings_from, recent_path, record_recent_file, save_recent_files, save_recent_files_to,
    save_settings, save_settings_to, settings_path, MAX_RECENT_FILES,
};

/// Register every command module's `.mcr` parser with the `mcr` registry —
/// call once before `mcr::parse_commands`/`parse_multiline` (each module's
/// `register_*_parser` is idempotent).
pub fn register_command_parsers() {
    commands::misc::register_misc_parser();
}
