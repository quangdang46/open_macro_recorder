pub mod command;
pub mod commands;
pub mod host;
pub mod primitives;
pub mod settings;

pub use command::{
    escape_text, hotkey_string, is_integer, is_numeric, like, pause_execution, send_control_v,
    unescape_text,
    CommandContext, CommandKind, ItemColor, MacroCommand, RepeatState, SharedCommand,
};
pub use host::{InputWatch, PlaybackHost, PlatformHost, ScreenCaptureRgb24};
pub use primitives::{
    key_name_by_vk, vk_by_key_name, ClipboardCompareType, CoordinatesMode, HotkeyModifiers,
    KeyboardEventType, MouseEventCodes, Rect, ShutdownType,
};
pub use settings::Settings;
