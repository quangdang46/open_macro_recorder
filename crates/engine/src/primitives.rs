use serde::{Deserialize, Serialize};

/// Port of Primitives.cs `Rect` — left/top/right/bottom edge semantics,
/// matching System.Drawing.Rectangle usage in the original.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const EMPTY: Rect = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn x(self) -> i32 {
        self.left
    }
    pub const fn y(self) -> i32 {
        self.top
    }
    pub const fn width(self) -> i32 {
        self.right - self.left
    }
    pub const fn height(self) -> i32 {
        self.bottom - self.top
    }

    /// Original `IsEmpty` quirk: true only when ALL edges are zero.
    pub const fn is_empty(self) -> bool {
        self.left == 0 && self.top == 0 && self.right == 0 && self.bottom == 0
    }

    /// Original `Ext.GetRectangle(top, left, bottom, right)` argument order.
    pub const fn from_edges(top: i32, left: i32, bottom: i32, right: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

/// Port of Primitives.cs `MouseEventCodes`. `Click`/`RightClick` are synthetic
/// (-1/-2) and never appear on the wire as raw values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum MouseEventCodes {
    LeftButtonDown = 513,
    LeftButtonUp = 514,
    Move = 512,
    Wheel = 522,
    HorizontalWheel = 526,
    RightButtonDown = 516,
    RightButtonUp = 517,
    MiddleButtonDown = 519,
    MiddleButtonUp = 520,
    Click = -1,
    RightClick = -2,
}

impl MouseEventCodes {
    /// C# `c.ToString()` — the variant name used in .mcr files.
    pub fn name(self) -> &'static str {
        match self {
            Self::LeftButtonDown => "LeftButtonDown",
            Self::LeftButtonUp => "LeftButtonUp",
            Self::Move => "Move",
            Self::Wheel => "Wheel",
            Self::HorizontalWheel => "HorizontalWheel",
            Self::RightButtonDown => "RightButtonDown",
            Self::RightButtonUp => "RightButtonUp",
            Self::MiddleButtonDown => "MiddleButtonDown",
            Self::MiddleButtonUp => "MiddleButtonUp",
            Self::Click => "Click",
            Self::RightClick => "RightClick",
        }
    }

    /// Port of `MouseCommand.GetMouseCodeByEventName`: unknown names fall back
    /// to `LeftButtonDown` (C# catches ArgumentException from Enum.Parse).
    pub fn from_event_name(name: &str) -> Self {
        match name {
            "LeftButtonUp" => Self::LeftButtonUp,
            "Move" => Self::Move,
            "Wheel" => Self::Wheel,
            "HorizontalWheel" => Self::HorizontalWheel,
            "RightButtonDown" => Self::RightButtonDown,
            "RightButtonUp" => Self::RightButtonUp,
            "MiddleButtonDown" => Self::MiddleButtonDown,
            "MiddleButtonUp" => Self::MiddleButtonUp,
            "Click" => Self::Click,
            "RightClick" => Self::RightClick,
            _ => Self::LeftButtonDown,
        }
    }
}

/// Port of Primitives.cs `CoordinatesMode`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CoordinatesMode {
    #[default]
    Absolute,
    RelativeToForegroundWnd,
    RelativeToCurrentMousePosition,
}

/// Port of Primitives.cs `ClipboardCompareType` — discriminants match the
/// on-disk integer (IfClipboardCommand.ToString writes `(int)CompareType`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ClipboardCompareType {
    #[default]
    Equals = 0,
    Contains = 1,
    GreaterThan = 2,
    Empty = 3,
}

/// Port of Primitives.cs `ShutdownType` — discriminants are the .mrc values
/// (ShutDown=1, Reboot=2, LogOff=3, Lock=4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ShutdownType {
    ShutDown = 1,
    Reboot = 2,
    LogOff = 3,
    Lock = 4,
}

/// Port of Primitives.cs `KeyboardEventType`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum KeyboardEventType {
    #[default]
    KeyUp = 0,
    KeyDown = 1,
    KeyPress = 2,
}

impl KeyboardEventType {
    /// C# `GetKeybEventByCode` — the variant name used in .mcr files.
    pub fn name(self) -> &'static str {
        match self {
            Self::KeyUp => "KeyUp",
            Self::KeyDown => "KeyDown",
            Self::KeyPress => "KeyPress",
        }
    }

    /// Port of `KeyboardCommand.GetKeybCodeByEventName`.
    pub fn from_event_name(name: &str) -> Self {
        match name {
            "KeyDown" | "SystemKeyDown" => Self::KeyDown,
            "KeyPress" => Self::KeyPress,
            _ => Self::KeyUp,
        }
    }
}

/// Port of Primitives.cs `[Flags] HotkeyModifiers` (Alt=1, Control=2,
/// Shift=4, Win=8). Key codes are Windows VK codes everywhere.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HotkeyModifiers(pub u8);

impl HotkeyModifiers {
    pub const NONE: Self = Self(0);
    pub const ALT: Self = Self(1);
    pub const CONTROL: Self = Self(2);
    pub const SHIFT: Self = Self(4);
    pub const WIN: Self = Self(8);

    /// C# `HasFlag` semantics.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for HotkeyModifiers {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for HotkeyModifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl std::ops::BitAnd for HotkeyModifiers {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

/// Port of `KeyboardCommand.GetKeyByCode` — the full VK->name table used by
/// the .mcr serializer and `hotkey_string`. Unknown codes render as
/// `"KeyCode<n>"`, mirroring the C# fallback.
pub fn key_name_by_vk(vk: i32) -> String {
    let name = match vk {
        8 => "Back",
        9 => "Tab",
        12 => "Clear",
        13 => "Enter",
        160 => "ShiftLeft",
        162 => "ControlLeft",
        161 => "ShiftRight",
        163 => "ControlRight",
        164 => "AltLeft",
        165 => "AltRight",
        18 => "Menu",
        19 => "Pause",
        20 => "Capital",
        27 => "Escape",
        32 => "Space",
        33 => "PageUP",
        34 => "PageDOWN",
        35 => "End",
        36 => "Home",
        37 => "Left",
        38 => "Up",
        39 => "Right",
        40 => "Down",
        41 => "Select",
        42 => "Print",
        43 => "Execute",
        44 => "Snapshot",
        45 => "Insert",
        46 => "Delete",
        47 => "Help",
        48 => "D0",
        49 => "D1",
        50 => "D2",
        51 => "D3",
        52 => "D4",
        53 => "D5",
        54 => "D6",
        55 => "D7",
        56 => "D8",
        57 => "D9",
        65 => "A",
        66 => "B",
        67 => "C",
        68 => "D",
        69 => "E",
        70 => "F",
        71 => "G",
        72 => "H",
        73 => "I",
        74 => "J",
        75 => "K",
        76 => "L",
        77 => "M",
        78 => "N",
        79 => "O",
        80 => "P",
        81 => "Q",
        82 => "R",
        83 => "S",
        84 => "T",
        85 => "U",
        86 => "V",
        87 => "W",
        88 => "X",
        89 => "Y",
        90 => "Z",
        91 => "LWindows",
        92 => "RWindows",
        93 => "Apps",
        96 => "NumPad0",
        97 => "NumPad1",
        98 => "NumPad2",
        99 => "NumPad3",
        100 => "NumPad4",
        101 => "NumPad5",
        102 => "NumPad6",
        103 => "NumPad7",
        104 => "NumPad8",
        105 => "NumPad9",
        106 => "Multiply",
        107 => "Add",
        108 => "Separator",
        109 => "Subtract",
        110 => "Decimal",
        111 => "Divide",
        112 => "F1",
        113 => "F2",
        114 => "F3",
        115 => "F4",
        116 => "F5",
        117 => "F6",
        118 => "F7",
        119 => "F8",
        120 => "F9",
        121 => "F10",
        122 => "F11",
        123 => "F12",
        124 => "F13",
        125 => "F14",
        126 => "F15",
        127 => "F16",
        128 => "F17",
        129 => "F18",
        130 => "F19",
        131 => "F20",
        132 => "F21",
        133 => "F22",
        134 => "F23",
        135 => "F24",
        144 => "NumLock",
        145 => "Scroll",
        0 => "none",
        _ => return format!("KeyCode{vk}"),
    };
    name.to_string()
}

/// Port of `KeyboardCommand.GetCodeByKey` — inverse of `key_name_by_vk`,
/// including the `"KeyCode<n>"` escape and the Return/Enter and
/// Prior/PageUP / Next/PageDOWN aliases. Unknown names return 0.
pub fn vk_by_key_name(key: &str) -> i32 {
    if let Some(rest) = key.strip_prefix("KeyCode") {
        if let Ok(parsed) = rest.parse::<i32>() {
            return parsed;
        }
    }
    match key {
        "Back" => 8,
        "Tab" => 9,
        "Clear" => 12,
        "Return" | "Enter" => 13,
        "ShiftLeft" => 160,
        "ControlLeft" => 162,
        "ShiftRight" => 161,
        "ControlRight" => 163,
        "AltLeft" => 164,
        "AltRight" => 165,
        "Menu" => 18,
        "Pause" => 19,
        "Capital" => 20,
        "Escape" => 27,
        "Space" => 32,
        "Prior" | "PageUP" => 33,
        "Next" | "PageDOWN" => 34,
        "End" => 35,
        "Home" => 36,
        "Left" => 37,
        "Up" => 38,
        "Right" => 39,
        "Down" => 40,
        "Select" => 41,
        "Print" => 42,
        "Execute" => 43,
        "Snapshot" => 44,
        "Insert" => 45,
        "Delete" => 46,
        "Help" => 47,
        "D0" => 48,
        "D1" => 49,
        "D2" => 50,
        "D3" => 51,
        "D4" => 52,
        "D5" => 53,
        "D6" => 54,
        "D7" => 55,
        "D8" => 56,
        "D9" => 57,
        "A" => 65,
        "B" => 66,
        "C" => 67,
        "D" => 68,
        "E" => 69,
        "F" => 70,
        "G" => 71,
        "H" => 72,
        "I" => 73,
        "J" => 74,
        "K" => 75,
        "L" => 76,
        "M" => 77,
        "N" => 78,
        "O" => 79,
        "P" => 80,
        "Q" => 81,
        "R" => 82,
        "S" => 83,
        "T" => 84,
        "U" => 85,
        "V" => 86,
        "W" => 87,
        "X" => 88,
        "Y" => 89,
        "Z" => 90,
        "LWindows" => 91,
        "RWindows" => 92,
        "Apps" => 93,
        "NumPad0" => 96,
        "NumPad1" => 97,
        "NumPad2" => 98,
        "NumPad3" => 99,
        "NumPad4" => 100,
        "NumPad5" => 101,
        "NumPad6" => 102,
        "NumPad7" => 103,
        "NumPad8" => 104,
        "NumPad9" => 105,
        "Multiply" => 106,
        "Add" => 107,
        "Separator" => 108,
        "Subtract" => 109,
        "Decimal" => 110,
        "Divide" => 111,
        "F1" => 112,
        "F2" => 113,
        "F3" => 114,
        "F4" => 115,
        "F5" => 116,
        "F6" => 117,
        "F7" => 118,
        "F8" => 119,
        "F9" => 120,
        "F10" => 121,
        "F11" => 122,
        "F12" => 123,
        "F13" => 124,
        "F14" => 125,
        "F15" => 126,
        "F16" => 127,
        "F17" => 128,
        "F18" => 129,
        "F19" => 130,
        "F20" => 131,
        "F21" => 132,
        "F22" => 133,
        "F23" => 134,
        "F24" => 135,
        "NumLock" => 144,
        "Scroll" => 145,
        _ => 0,
    }
}
