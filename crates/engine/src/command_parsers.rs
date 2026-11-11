//! `.mcr` line parsers — one [`CommandParser`] per command family covering
//! every command type in the corpus (`tests/fixtures/mcr/MANIFEST.md`).
//! `mcr` owns all line-level quirks; these impls declare the keywords they
//! match and build the concrete commands, mirroring the C#
//! `CreateFromCommandString` `switch` arms.
//!
//! Registration: [`register_all`] is idempotent and is called automatically
//! by `mcr::parse_commands`/`parse_multiline` (and by
//! `lib.rs::register_command_parsers`).

use crate::command::SharedCommand;
use crate::commands::flow::{
    BreakpointCommand, CommentCommand, ElseCommand, EndIfCommand, EndRepeatCommand,
    ExitLoopCommand, GotoCommand, LabelCommand, PausePlaybackCommand, PlayMacroCommand,
};
use crate::commands::input::{
    ClearClipboardCommand, DelayCommand, IncrementClipboardCommand, KeyboardCommand, MouseCommand,
    PasteCommand, SetClipboardCommand, TypeDateCommand, TypeEnvironmentCommand, TypeTextCommand,
};
use crate::commands::misc::{self, field, flag_field, parse_int, parse_uint};
use crate::commands_if::{
    IfClipboardCommand, IfCurIterCommand, IfFileExistsCommand, IfImageCommand, IfMessageCommand,
    IfPixelColorCommand, IfPixelFoundCommand, IfProcessExistsCommand, IfWindowExistsCommand,
    IfWindowInFocusCommand,
};
use crate::commands_wait::{
    RepeatCommand, WaitForCursorCommand, WaitForProcessCommand, WaitForUserCommand,
    WaitForWindowCommand,
};
use crate::mcr::{self, CommandParser, MatchedLine};
use crate::primitives::{
    vk_by_key_name, ClipboardCompareType, CoordinatesMode, HotkeyModifiers, KeyboardEventType,
    MouseEventCodes, Rect,
};

/// Shared `fields[0]`-dispatch prelude: every parser here only handles the
/// `MatchedLine::Fields` shape (bare/prefixed matches are claimed explicitly).
fn fields<'a>(matched: MatchedLine<'a>) -> Result<(&'a str, Vec<&'a str>), String> {
    match matched {
        MatchedLine::Fields { keyword, fields } => Ok((keyword, fields)),
        _ => Err("unexpected match shape".to_string()),
    }
}

/// `WAIT FOR`/`WAIT FOR PROCESS` shared tail: `<appear|disappear> : <ms> : <regex>`.
fn wait_tail(fields: &[&str], start: usize) -> Result<(bool, i64, bool), String> {
    let exists = field(fields, start)? == "appear";
    let ms = parse_int(field(fields, start + 1)?)? as i64;
    let regex = flag_field(fields, start + 2);
    Ok((exists, ms, regex))
}

// ---------------------------------------------------------------------------
// Flow / structural commands (commands::flow)
// ---------------------------------------------------------------------------

/// Bare `BREAKPOINT`/`ENDIF`/`ELSE`/`ENDREPEAT`/`EXIT LOOP`/`PAUSE PLAYBACK`,
/// `LABEL`/`COMMENT` prefixes, `GOTO`/`PLAY MACRO` fields.
pub struct FlowParser;

impl CommandParser for FlowParser {
    fn bare_keywords(&self) -> &'static [&'static str] {
        &[
            "BREAKPOINT",
            "ENDIF",
            "ELSE",
            "ENDREPEAT",
            "EXIT LOOP",
            "PAUSE PLAYBACK",
        ]
    }

    fn line_prefixes(&self) -> &'static [(&'static str, usize)] {
        // C# `StartsWith("LABEL")`/`Substring(8)`, `StartsWith("COMMENT")`/
        // `Substring(10)` — no separator required.
        &[("LABEL", 8), ("COMMENT", 10)]
    }

    fn field_keywords(&self) -> &'static [&'static str] {
        &["GOTO", "PLAY MACRO"]
    }

    fn build(&self, matched: MatchedLine<'_>) -> Result<SharedCommand, String> {
        Ok(match matched {
            MatchedLine::Bare { keyword } => match keyword {
                "BREAKPOINT" => mcr::shared_command(BreakpointCommand),
                "ENDIF" => mcr::shared_command(EndIfCommand),
                "ELSE" => mcr::shared_command(ElseCommand),
                "ENDREPEAT" => mcr::shared_command(EndRepeatCommand),
                "EXIT LOOP" => mcr::shared_command(ExitLoopCommand),
                "PAUSE PLAYBACK" => mcr::shared_command(PausePlaybackCommand),
                _ => return Err(format!("no parser for bare `{keyword}`")),
            },
            MatchedLine::Prefixed { keyword, payload } => match keyword {
                "LABEL" => mcr::shared_command(LabelCommand {
                    label_name: payload,
                }),
                "COMMENT" => mcr::shared_command(CommentCommand { text: payload }),
                _ => return Err(format!("no parser for prefix `{keyword}`")),
            },
            MatchedLine::Fields { keyword, fields } => match keyword {
                "GOTO" => mcr::shared_command(GotoCommand {
                    label_name: field(&fields, 1)?.to_string(),
                }),
                "PLAY MACRO" => mcr::shared_command(PlayMacroCommand {
                    filename: field(&fields, 1)?.to_string(),
                }),
                _ => return Err(format!("no parser for `{keyword}`")),
            },
        })
    }

    fn play_macro_filename(&self, fields: &[&str]) -> Option<String> {
        if fields.first() == Some(&"PLAY MACRO") {
            fields.get(1).map(|s| s.to_string())
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Input / clipboard commands (commands::input)
// ---------------------------------------------------------------------------

/// Bare `PASTE`/`CLEAR CLIPBOARD`, field commands `DELAY`, `Mouse`,
/// `Keyboard`, `TYPE TEXT`, `TYPE DATE`, `TYPE ENVIRONMENT`,
/// `SET CLIPBOARD`, `INCREMENT CLIPBOARD`.
pub struct InputParser;

/// `Mouse : X : Y : Event : WheelDelta : useCurXY : randCoords` — X/Y may
/// carry `R`/`C` coordinate-mode prefixes; the mode is a single field so the
/// X prefix wins when both are present.
fn mouse_coord(s: &str) -> Result<(i32, Option<CoordinatesMode>), String> {
    if let Some(rest) = s.strip_prefix('R') {
        return Ok((
            parse_int(rest)?,
            Some(CoordinatesMode::RelativeToForegroundWnd),
        ));
    }
    if let Some(rest) = s.strip_prefix('C') {
        return Ok((
            parse_int(rest)?,
            Some(CoordinatesMode::RelativeToCurrentMousePosition),
        ));
    }
    Ok((parse_int(s)?, None))
}

impl CommandParser for InputParser {
    fn bare_keywords(&self) -> &'static [&'static str] {
        &["PASTE", "CLEAR CLIPBOARD"]
    }

    fn field_keywords(&self) -> &'static [&'static str] {
        &[
            "DELAY",
            "Mouse",
            "Keyboard",
            "TYPE TEXT",
            "TYPE DATE",
            "TYPE ENVIRONMENT",
            "SET CLIPBOARD",
            "INCREMENT CLIPBOARD",
        ]
    }

    fn build(&self, matched: MatchedLine<'_>) -> Result<SharedCommand, String> {
        Ok(match matched {
            MatchedLine::Bare { keyword } => match keyword {
                "PASTE" => mcr::shared_command(PasteCommand),
                "CLEAR CLIPBOARD" => mcr::shared_command(ClearClipboardCommand),
                _ => return Err(format!("no parser for bare `{keyword}`")),
            },
            MatchedLine::Fields { keyword, fields } => match keyword {
                // `DELAY : <ms> [: <flag> : <randMs>]` — a third field
                // without the fourth is an `array[3]` error (C# always reads
                // it when present, regardless of the flag value).
                "DELAY" => {
                    let ms = parse_int(field(&fields, 1)?)?;
                    let (randomize, rand_ms) = if fields.len() > 2 {
                        (flag_field(&fields, 2), parse_int(field(&fields, 3)?)?)
                    } else {
                        (false, 0)
                    };
                    mcr::shared_command(DelayCommand {
                        pause_in_milliseconds: ms,
                        randomize,
                        randomize_milliseconds: rand_ms,
                    })
                }
                "Mouse" => {
                    let (x, xm) = mouse_coord(field(&fields, 1)?)?;
                    let (y, ym) = mouse_coord(field(&fields, 2)?)?;
                    let event = MouseEventCodes::from_event_name(field(&fields, 3)?);
                    // Wheel delta is `array[4]`: required for wheel events,
                    // optional-but-parsed for the rest.
                    let wheel_delta = if matches!(
                        event,
                        MouseEventCodes::Wheel | MouseEventCodes::HorizontalWheel
                    ) {
                        parse_int(field(&fields, 4)?)?
                    } else {
                        fields
                            .get(4)
                            .map(|s| parse_int(s))
                            .transpose()?
                            .unwrap_or(0)
                    };
                    mcr::shared_command(MouseCommand {
                        mouse_x: x,
                        mouse_y: y,
                        mouse_event_code: event,
                        wheel_delta,
                        use_current_position_ignore_xy: flag_field(&fields, 5),
                        coordinates_mode: xm.or(ym).unwrap_or_default(),
                        randomize_coordinates_by: fields
                            .get(6)
                            .map(|s| parse_int(s))
                            .transpose()?
                            .unwrap_or(0),
                    })
                }
                "Keyboard" => mcr::shared_command(KeyboardCommand {
                    key_code: vk_by_key_name(field(&fields, 1)?),
                    key_event_type: KeyboardEventType::from_event_name(field(&fields, 2)?),
                }),
                "TYPE TEXT" => mcr::shared_command(TypeTextCommand {
                    text: crate::unescape_text(field(&fields, 1)?),
                }),
                "TYPE DATE" => mcr::shared_command(TypeDateCommand {
                    format_string: field(&fields, 1)?.to_string(),
                }),
                "TYPE ENVIRONMENT" => mcr::shared_command(TypeEnvironmentCommand {
                    var_name: field(&fields, 1)?.to_string(),
                }),
                // `SET CLIPBOARD : <text> : <promptFlag> : <promptText>` —
                // only `{#crlf#}` is unescaped: `to_line` writes `" : "`
                // raw, so a `" :: "` -> `" : "` decode would not round-trip
                // (the documented asymmetric C# flaw).
                "SET CLIPBOARD" => {
                    let mut c = SetClipboardCommand::new(mcr::unescape_csharp(field(&fields, 1)?));
                    c.set_prompt_for_value(flag_field(&fields, 2));
                    if let Some(t) = fields.get(3) {
                        c.prompt_text = t.to_string();
                    }
                    mcr::shared_command(c)
                }
                "INCREMENT CLIPBOARD" => mcr::shared_command(IncrementClipboardCommand {
                    value: parse_int(field(&fields, 1)?)?,
                }),
                _ => return Err(format!("no parser for `{keyword}`")),
            },
            _ => return Err("unexpected match shape".to_string()),
        })
    }
}

// ---------------------------------------------------------------------------
// REPEAT + WAIT family (commands_wait)
// ---------------------------------------------------------------------------

/// Bare `WAIT FOR CURSOR`; fields `REPEAT`, `WAIT FOR USER`, `WAIT FOR`,
/// `WAIT FOR PROCESS`.
pub struct WaitParser;

impl CommandParser for WaitParser {
    fn bare_keywords(&self) -> &'static [&'static str] {
        &["WAIT FOR CURSOR"]
    }

    fn field_keywords(&self) -> &'static [&'static str] {
        &["REPEAT", "WAIT FOR USER", "WAIT FOR", "WAIT FOR PROCESS"]
    }

    fn build(&self, matched: MatchedLine<'_>) -> Result<SharedCommand, String> {
        Ok(match matched {
            MatchedLine::Bare { keyword } => match keyword {
                "WAIT FOR CURSOR" => mcr::shared_command(WaitForCursorCommand::new()),
                _ => return Err(format!("no parser for bare `{keyword}`")),
            },
            MatchedLine::Fields { keyword, fields } => match keyword {
                // `REPEAT : <count> : <prompt> : <clipboard> : <promptText>
                //  : <random> : <upper>` — flags go through the C# setters
                // (each zeroes RepeatCount); prompt text is stored raw.
                "REPEAT" => {
                    let mut c = RepeatCommand::new();
                    c.repeat_count = parse_int(field(&fields, 1)?)? as i64;
                    if let Some(f) = fields.get(2) {
                        c.set_prompt_number_repeats(*f == "1");
                    }
                    if let Some(f) = fields.get(3) {
                        c.set_clipboard_number_repeats(*f == "1");
                    }
                    if let Some(t) = fields.get(4) {
                        c.prompt_text = t.to_string();
                    }
                    if let Some(f) = fields.get(5) {
                        c.set_random_number_repeats(*f == "1");
                    }
                    if let Some(u) = fields.get(6) {
                        c.random_repeats_upper_limit = parse_int(u)? as i64;
                    }
                    mcr::shared_command(c)
                }
                // `WAIT FOR USER : <key> : <mods> : <anything> : <ms>` —
                // when anything==1 the key/modifier fields are present but
                // NOT parsed (C# keeps the defaults).
                "WAIT FOR USER" => {
                    let mut c = WaitForUserCommand::new();
                    c.pause_in_milliseconds = fields
                        .get(4)
                        .map(|s| parse_int(s))
                        .transpose()?
                        .unwrap_or(0) as i64;
                    if flag_field(&fields, 3) {
                        c.wait_for_anything = true;
                    } else {
                        c.wait_for_anything = false;
                        c.key = parse_int(field(&fields, 1)?)?;
                        c.modifiers = HotkeyModifiers(parse_int(field(&fields, 2)?)? as u8);
                    }
                    mcr::shared_command(c)
                }
                "WAIT FOR" => {
                    let (exists, ms, regex) = wait_tail(&fields, 2)?;
                    mcr::shared_command(WaitForWindowCommand {
                        window_caption: mcr::unescape_title(field(&fields, 1)?),
                        exists,
                        pause_in_milliseconds: ms,
                        treat_as_regex: regex,
                    })
                }
                "WAIT FOR PROCESS" => {
                    let (exists, ms, regex) = wait_tail(&fields, 2)?;
                    mcr::shared_command(WaitForProcessCommand {
                        process_name: mcr::unescape_title(field(&fields, 1)?),
                        exists,
                        pause_in_milliseconds: ms,
                        treat_as_regex: regex,
                    })
                }
                _ => return Err(format!("no parser for `{keyword}`")),
            },
            _ => return Err("unexpected match shape".to_string()),
        })
    }
}

// ---------------------------------------------------------------------------
// IF family (commands_if)
// ---------------------------------------------------------------------------

/// The ten `IF ...` field keywords.
pub struct IfParser;

/// `IF PIXEL COLOR EQUALS` X/Y: only the `R` prefix is recognised (relative
/// coordinates); `C10` falls through to `int.Parse` and errors, verbatim.
fn pixel_coord(s: &str) -> Result<(i32, bool), String> {
    if let Some(rest) = s.strip_prefix('R') {
        return Ok((parse_int(rest)?, true));
    }
    Ok((parse_int(s)?, false))
}

/// `FIND PIXEL`/`IF PIXEL FOUND` rect: file order `T : L : B : R` ->
/// `Rect(left, top, right, bottom)`; read only when `fields.len() > 4`.
fn pixel_rect(fields: &[&str]) -> Result<Rect, String> {
    if fields.len() > 4 {
        Ok(Rect::new(
            parse_int(field(fields, 5)?)?,
            parse_int(field(fields, 4)?)?,
            parse_int(field(fields, 7)?)?,
            parse_int(field(fields, 6)?)?,
        ))
    } else {
        Ok(Rect::EMPTY)
    }
}

/// `L;T;W;H` semicolon region -> `Rect` edges (same as `FIND IMAGE`).
fn search_region(field_text: &str) -> Result<Option<Rect>, String> {
    if field_text.is_empty() {
        return Ok(None);
    }
    let parts: Vec<&str> = field_text.split(';').collect();
    misc::rect_wh(&parts).map(Some)
}

impl CommandParser for IfParser {
    fn field_keywords(&self) -> &'static [&'static str] {
        &[
            "IF MESSAGE",
            "IF FILE EXISTS",
            "IF CLIPBOARD EQUALS",
            "IF WINDOW EXISTS",
            "IF WINDOW IN FOCUS",
            "IF PROCESS EXISTS",
            "IF ITERATION EQUALS",
            "IF PIXEL COLOR EQUALS",
            "IF PIXEL FOUND",
            "IF IMAGE",
        ]
    }

    fn build(&self, matched: MatchedLine<'_>) -> Result<SharedCommand, String> {
        let (keyword, fields) = fields(matched)?;
        Ok(match keyword {
            "IF MESSAGE" => mcr::shared_command(IfMessageCommand {
                message_text: crate::unescape_text(field(&fields, 1)?),
            }),
            "IF FILE EXISTS" => mcr::shared_command(IfFileExistsCommand {
                filename: field(&fields, 1)?.to_string(),
            }),
            // `IF CLIPBOARD EQUALS : <text> : <notEquals> : <compareType>` —
            // CompareType is the int discriminant; `contains` is derived
            // (the C# reads only CompareType at evaluation).
            "IF CLIPBOARD EQUALS" => {
                let compare_type = match parse_int(field(&fields, 3)?)? {
                    1 => ClipboardCompareType::Contains,
                    2 => ClipboardCompareType::GreaterThan,
                    3 => ClipboardCompareType::Empty,
                    _ => ClipboardCompareType::Equals,
                };
                mcr::shared_command(IfClipboardCommand {
                    compared_text: crate::unescape_text(field(&fields, 1)?),
                    contains: compare_type == ClipboardCompareType::Contains,
                    not_equals: flag_field(&fields, 2),
                    compare_type,
                })
            }
            "IF WINDOW EXISTS" => mcr::shared_command(IfWindowExistsCommand {
                window_name: mcr::unescape_title(field(&fields, 1)?),
                treat_as_regex: flag_field(&fields, 2),
            }),
            "IF WINDOW IN FOCUS" => mcr::shared_command(IfWindowInFocusCommand {
                window_name: mcr::unescape_title(field(&fields, 1)?),
                treat_as_regex: flag_field(&fields, 2),
            }),
            // `to_line` drops the regex flag but files still carry it.
            "IF PROCESS EXISTS" => mcr::shared_command(IfProcessExistsCommand {
                process_name: mcr::unescape_title(field(&fields, 1)?),
                treat_as_regex: flag_field(&fields, 2),
            }),
            "IF ITERATION EQUALS" => mcr::shared_command(IfCurIterCommand {
                iteration_number: parse_int(field(&fields, 1)?)? as i64,
                mod_flag: flag_field(&fields, 2),
            }),
            "IF PIXEL COLOR EQUALS" => {
                let (x, xr) = pixel_coord(field(&fields, 1)?)?;
                let (y, yr) = pixel_coord(field(&fields, 2)?)?;
                mcr::shared_command(IfPixelColorCommand {
                    relative_coordinates: xr || yr,
                    x,
                    y,
                    color: parse_uint(field(&fields, 3)?)?,
                    not_equals: flag_field(&fields, 4),
                })
            }
            "IF PIXEL FOUND" => mcr::shared_command(IfPixelFoundCommand {
                color: parse_uint(field(&fields, 1)?)?,
                foreground_window_only: flag_field(&fields, 2),
                search_in_rect: flag_field(&fields, 3),
                rectangle_to_search_in: pixel_rect(&fields)?,
            }),
            // `IF IMAGE : <b64> : <posMouse> : <similarity> : <notFound> :
            //  <L;T;W;H region>` — base64 payload passes through raw.
            "IF IMAGE" => {
                let mut c = IfImageCommand::from_base64(field(&fields, 1)?);
                c.position_mouse_to_img = flag_field(&fields, 2);
                if let Some(s) = fields.get(3) {
                    c.similarity = parse_int(s)?;
                }
                c.not_found = flag_field(&fields, 4);
                if let Some(r) = fields.get(5) {
                    c.search_region = search_region(r)?;
                }
                mcr::shared_command(c)
            }
            _ => return Err(format!("no parser for `{keyword}`")),
        })
    }
}

// ---------------------------------------------------------------------------
// Registry assembly
// ---------------------------------------------------------------------------

/// Register every command parser with the global `mcr` registry. Idempotent —
/// safe to call from `mcr::parse_commands` and `lib.rs` alike.
pub fn register_all() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        mcr::register_command_parser(Box::new(FlowParser));
        mcr::register_command_parser(Box::new(InputParser));
        mcr::register_command_parser(Box::new(WaitParser));
        mcr::register_command_parser(Box::new(IfParser));
        // The misc/window/screen family keeps its own impl in
        // `commands::misc` (field order quirks documented there).
        misc::register_misc_parser();
    });
}
