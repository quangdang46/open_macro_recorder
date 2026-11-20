# .mcr fixture corpus

Fixtures for the OpenMacroRecorder `.mcr` text format, derived from the
verified C# port parser at
`reference-design/src/MacroEngine/MacroCommand.cs` (`CreateFromCommandString`,
`ReadCommandsFromFile`) and the per-command `ToString()` writers in
`reference-design/src/MacroEngine/Commands/*.cs`.

## Global format rules (apply to every file)

- One command per line. Lines are **not trimmed** before parsing; only
  `Trim() == ""` lines are skipped (`ReadCommandsFromFile`). Leading
  whitespace makes a line unparseable (returns null / skipped).
- Field separator is the literal string `" : "` (space-colon-space).
- A trailing `" :"` (space-colon at end of line) is stripped before splitting.
- Optional delay prefix `"<int> : "` prepends a `DelayCommand` when the int
  is > 0, and the prefix is consumed **even when the int is 0 or negative**
  (command still parses, no delay emitted). If the remainder is exactly
  `DELAY` the line is consumed entirely (`"500 : DELAY"` == `"DELAY : 500"`,
  `"0 : DELAY"` produces nothing).
- Command names are **case-sensitive** (`Mouse`, `Keyboard`, `WAIT FOR`,
  `OPEN WEBSITE`, `RASCONNECT`, `ENDIF`, `ENDREPEAT` ...).
- Bare keywords matched before field split: `BREAKPOINT`, `ENDIF`, `ELSE`,
  `ENDREPEAT`, `EXIT LOOP`, `CLEAR CLIPBOARD`, `PAUSE PLAYBACK`, `PASTE`,
  `WAIT FOR CURSOR`. `LABEL`/`COMMENT` are prefix matches using
  `Substring(8)`/`Substring(10)` — no separator required, and a bare `LABEL`
  or `COMMENT` throws (index out of range).
- Unescape order for text payloads (`MESSAGE BOX`, `TYPE TEXT`,
  `SET CLIPBOARD`, `IF MESSAGE`, `IF CLIPBOARD EQUALS`):
  `{#crlf#}` -> CRLF first, then ` :: ` -> ` : `. `RUN CSHARP` unescapes
  **only** `{#crlf#}`; ` :: ` survives literally. Window/process titles are
  symmetric `Replace(" : ", " :: ")` on write / `Replace(" :: ", " : ")` on
  read (not the full Unescape — `{#crlf#}` is not special there).
- Coordinate prefixes: `R` = relative to foreground window, `C` = relative
  to current mouse position, applied to X and assumed on Y (`Mouse`,
  `IF PIXEL COLOR EQUALS`). `IF PIXEL COLOR EQUALS` only recognises `R`,
  not `C` — `C10` fails `int.Parse`.
- `FIND PIXEL` / `IF PIXEL FOUND` rect field order on disk is
  `T : L : B : R` (parsed into `Rect(left, top, right, bottom)`).
- `FIND IMAGE` / `IF IMAGE` payload is base64 BMP; search region is
  `L;T;W;H` (semicolon separated, width/height not right/bottom).
- `MOVE WINDOW` rect fields are `L : T : W : H`; `StateCode` is the mapped
  value (file 0/1/2 maps to State normal/max/min via the property setter).
- Compiled-EXE files append a trailer line
  `abortkey=N;abortkeymod=N;pausekey=N;pausekeymod=N;hideplaybox=0|1;blockinput=0|1`
  after the last command; it parses to null (unknown command).

## Files

### `01-delays.mcr` — DELAY command and `<int> : ` delay prefix
- `DELAY : 500`, `DELAY : 0` (zero delay still a command).
- `DELAY : 250 : 1 : 100` randomize form (`randomize flag : ms`);
  `DELAY : 1000 : 0 : 0` flag 0 still requires the 4th field to parse.
- Delay prefixes: `100 : Mouse ...`, `250 : Keyboard ...` produce a
  `DelayCommand(100/250)` + the command. (Line 5 previously read
  `100 : MOUSE : ...` — the uppercase keyword matched nothing, so only
  the delay was emitted; fixed to `Mouse` for the intended coverage. The
  case-mismatch behaviour itself is probed by `MOUSE :` in
  `16-malformed-edge.mcr` and by `100 : NOT A REAL COMMAND` below.)
- `500 : DELAY` -> single `DelayCommand(500)`; `0 : DELAY` and `-5 : DELAY`
  -> **no commands at all** (prefix consumed, `DELAY` remainder skipped).
- `0 : TYPE TEXT : ...` -> no delay but command still parses (prefix strip
  is unconditional once `int.TryParse` succeeds).
- `100 : NOT A REAL COMMAND` -> `DelayCommand(100)` is still emitted even
  though the command itself is unknown (quirk: delay added before parse).
- `DELAY : 500 :` -> trailing `" :"` stripped, parses as `DELAY : 500`.

### `02-mouse.mcr` — `Mouse` command
- All `MouseEventCodes`: Left/Right/Middle ButtonDown/Up, `Move`, `Click`,
  `RightClick`, `Wheel` (+/- delta), `HorizontalWheel`.
- Coordinate prefixes `R` and `C` on both axes, negative coords.
- Optional trailing fields: `UseCurrentPositionIgnoreXY` (`... : 1 : 0`)
  and `RandomizeCoordinatesBy`.
- Truncated forms: `Mouse : 640 : 480 : Click` (3 fields after event name
  omitted) parses; `Mouse : 1 : 2 : Wheel : 4 : 0 : 0 : 7` has a spurious
  8th field which is ignored.
- `WheelDelta` (`array[4]`) is read ONLY when the event resolves to `Wheel`
  (`MacroCommand.cs:210-213` reference) — `HorizontalWheel : 2` parses but
  stores/serializes `0`, and a non-numeric delta on any other event is
  ignored. The `R`/`C` prefix is read from X only; when present, Y loses
  its first char blindly (`ys.Substring(1)`), so `Mouse : R10 : 20 : ...`
  parses Y as `0` while `Mouse : 10 : R20 : ...` is an `int.Parse` error.
- Event names go through `Enum.Parse`: numeric strings resolve to
  discriminants (`512` -> `Move`, `-1` -> `Click`, undefined values like
  `999` serialize back as the number); only unknown NAMES fall back to
  `LeftButtonDown`.

### `03-keyboard.mcr` — `Keyboard` command
- Key names across the `GetCodeByKey` table: letters, digits `D0`-`D9`,
  function keys `F1`-`F24` (incl. `F13`), numpad, modifiers, nav keys,
  punctuation operators (`Multiply`/`Divide`).
- Event names: `KeyPress`, `KeyDown`, `KeyUp`, `SystemKeyDown` (maps to
  KeyDown; anything else falls through to KeyUp).
- `KeyCode200` numeric fallback; `none` (code 0 round-trip); unknown key
  name -> code 0.

### `04-text-clipboard.mcr` — text/clipboard family
- `TYPE TEXT`, `TYPE DATE`, `TYPE ENVIRONMENT`.
- `SET CLIPBOARD` with prompt flag + prompt text, empty prompt text.
- `IF CLIPBOARD EQUALS` compare types: `0` Equals, `1` Contains,
  `2` GreaterThan, `3` Empty.
- `INCREMENT CLIPBOARD` positive/negative, `CLEAR CLIPBOARD`, `PASTE`,
  `WAIT FOR CURSOR`.
- `SET CLIPBOARD` parse runs the FULL unescape (`{#crlf#}` -> CRLF, then
  ` :: ` -> ` : `) but `ToString` writes the text raw — a payload whose
  unescaped text contains `" : "` (line 12) is NOT serialize-idempotent,
  exactly like the C# original.

### `05-messages.mcr` — `MESSAGE BOX` / `IF MESSAGE`
- Plain, `{#crlf#}` multiline and ` :: ` escaped-colon payloads.

### `06-files-urls.mcr` — files, URLs, shell, misc
- `OPEN WEBSITE`, `OPEN FILE` (empty args ` :  : 0`, args + admin flag).
- `IF FILE EXISTS` (incl. wildcard pattern), `DELETE FILE`, `COPY FILE`.
- `PLAY MACRO` (referenced files intentionally do not exist — parser
  fixture only; collection-level inlining with `#extN` suffixes is a
  separate concern).
- `RASCONNECT`, `SHUTDOWN : 1-4`.

### `07-windows-processes.mcr` — window/process family
- `WAIT FOR` (appear/disappear, timeout, regex flag) with ` :: `-escaped
  titles containing literal ` : `.
- `CLOSE WINDOW`, `SWITCH TO WINDOW`, `IF WINDOW EXISTS`,
  `IF WINDOW IN FOCUS`, `WAIT FOR PROCESS`, `IF PROCESS EXISTS`.
- `MOVE WINDOW` (`L:T:W:H` rect + StateCode 0/1/2).

### `08-wait-for-user.mcr` — `WAIT FOR USER`
- Hotkey wait (`anything=0`: key code + HotkeyModifiers bitmask parsed).
- Wait-for-anything (`anything=1`): key/modifier fields are present but
  **not parsed** (defaults kept).
- Timeout field (`PauseInMilliseconds`), including 0 = wait forever.

### `09-control-flow.mcr` — REPEAT/IF structure
- `REPEAT` full 7-field form (count, prompt flag, clipboard flag,
  prompt text, random flag, random upper limit) and minimal forms.
- Nested `REPEAT`, `IF ITERATION EQUALS` (equals + MOD variants),
  `ELSE`/`ENDIF`, `EXIT LOOP`, `ENDREPEAT`.
- Bare `BREAKPOINT`, `PAUSE PLAYBACK`.

### `10-labels-goto.mcr` — labels, comments, jumps
- `LABEL : name` / `COMMENT : text` prefix form, `GOTO : name` pairs
  (forward and backward).
- Prefix quirk: `LABEL`/`COMMENT` are `StartsWith`+`Substring` matches, so
  `LABEL:no_space` / `COMMENT:no_space` still parse (the char at the
  substring boundary is eaten — e.g. `LABEL :x` -> label `x`,
  `LABEL:x` -> label loses its first character). `GOTO` is **not** a
  prefix match: `GOTO:no_space` contains no `" : "` separator so it parses
  to null; only `GOTO : name` works.
- `COMMENT` text is NOT unescaped (`{#crlf#}`/` :: ` stay literal).

### `11-pixel-screen.mcr` — pixel commands
- `FIND PIXEL` / `IF PIXEL FOUND`: color (decimal uint), foreground-only
  flag, search-in-rect flag, rect in `T:L:B:R` file order.
- `IF PIXEL COLOR EQUALS`: absolute and `R`-relative coords, NOT-equals.

### `12-image-screen.mcr` — image commands
- `FIND IMAGE` / `IF IMAGE` with a real base64-encoded 2x2 24bpp BMP
  (`Qk1G...`), foreground flag, similarity, `L;T;W;H` region and empty
  region (` : ` trailing empty field).

### `13-run-csharp.mcr` — `RUN CSHARP`
- `{#crlf#}` line breaks inside code.
- ` :: ` inside code/comments must survive unescape (only `{#crlf#}` is
  unescaped for this command).
- Single-line payload variant.

### `14-escapes.mcr` — escape edge cases
- `{#crlf#}`, ` :: `, both combined, repeated escapes, escape-only
  payloads (`TYPE TEXT : {#crlf#}`), whitespace/colon edge payloads.
- Trailing `" :"` strip interaction.
- `SET CLIPBOARD` lines 6 and 12 unescape to text containing `" : "`;
  `to_line` emits it raw, so those two lines do not round-trip
  (C#-faithful — see `04-text-clipboard.mcr`).

### `15-compiled-exe-trailer.mcr` — compiled EXE trailer
- Normal commands followed by the
  `abortkey=81;abortkeymod=2;pausekey=80;pausekeymod=2;hideplaybox=0;blockinput=1`
  trailer line (defaults: abort=Q/Ctrl, pause=P/Ctrl). Trailer must parse
  to null / be handled by the compiled-macro loader, not the command
  parser.

### `16-malformed-edge.mcr` — malformed / edge inputs
Expected outcomes per line (C# reference behaviour in brackets):

| Line(s) | Expected |
|---|---|
| empty, whitespace-only, tab-only lines | skipped |
| `BOGUS COMMAND : ...`, `UNKNOWNKEYWORD` | null (unknown) |
| `mouse :`, `MOUSE :` | null (case-sensitive) |
| leading space / tab before `Keyboard` | null (no trim) |
| `ENDIF :`, `ELSE :` | null — bare-keyword check runs **before** trailing-`" :"` strip, and `ENDIF`/`ELSE` have no `array[0]` case |
| `DELAY` (bare) | error — `array[1]` missing (`int.Parse`) |
| `LABEL`, `COMMENT`, `GOTO` bare | error — `Substring(8/10)` / `array[1]` out of range |
| `Mouse : 1 : 2 : Wheel` | error — wheel delta `array[4]` missing |
| `Mouse : 1 : 2 : BogusEvent : 0 : 0 : 0` | **valid** — unknown event name falls back to `LeftButtonDown` |
| `DELAY : abc`, `REPEAT : x ...`, `DELAY : 500 : 0`, `DELAY : 50 : 1` | error — `int.Parse` failures / missing `array[3]` |
| `FIND PIXEL : ... : 1 : 2 : 3` (7 fields) | error — rect needs `array[7]` |
| `IF PIXEL COLOR EQUALS : C10 : ...` | error — `C` prefix unsupported (only `R`), `int.Parse("C10")` throws |
| `IF PIXEL COLOR EQUALS : 10 : 20 : notanumber : 0` | error — colour `uint.Parse` |
| `WAIT FOR USER : 88 : 3 : 0` | **valid** — minimal 4-field form, hotkey parsed |
| `SET CLIPBOARD : text : 0` | **valid** — prompt flag only, empty prompt text |
| `100 : NOT A REAL COMMAND` | `DelayCommand(100)` only (delay emitted, command null) |
| `99999999999999999999 : DELAY` | null — prefix `int.TryParse` overflows so no strip; whole line unknown |

### `17-kitchen-sink.mcr` — combined macro
One file exercising ~40 command types: labels/comments, delays (plain +
prefix), mouse (Move/Click), keyboard chords, escaped TYPE TEXT/SET
CLIPBOARD/IF CLIPBOARD, MESSAGE BOX/IF MESSAGE, clipboard ops, OPEN
WEBSITE/FILE, window/process wait+exists+focus+move+close, pixel find/check,
REPEAT+IF ITERATION, GOTO loops, TYPE DATE/ENVIRONMENT, INCREMENT CLIPBOARD,
WAIT FOR USER, PAUSE PLAYBACK, BREAKPOINT, PLAY MACRO, SHUTDOWN.

### `18-recorded-sample.mcr` — typical recorded macro
Hand-written realistic recording (delays + mouse move/click + key
presses), plus the `DELAY : 20000 / COMMENT : compatibility / DELAY : 20000`
sequence.

### `19-verify-test.mcr` — real-world sample
Verbatim copy of `OpenMacroRecorder-verify/test/test.mcr` (the only real `.mcr`
found on disk).

### `20-edge-fields.mcr` — field-value edge cases (all valid)
Per-line expectations (24 lines -> 25 commands):

| Line | Expected |
|---|---|
| `Mouse : 1 : 2 : 512 : 0 : 0 : 0` | `Move` — numeric event name resolves to discriminant 512 |
| `Mouse : 3 : 4 : -1 : 0 : 0 : 0` | `Click` — discriminant -1 |
| `Mouse : 5 : 6 : 999 : 0 : 0 : 0` | `Other(999)` — undefined discriminant; `to_line` re-emits `999` |
| `Mouse : R10 : 20 : Click : 0 : 0 : 0` | `R` prefix read from X only; Y loses its first char blindly -> y = `0` (`ys.Substring(1)` on `"20"`) |
| ` 250 : DELAY : 10` (leading space) | `DelayCommand(250)` + `DelayCommand(10)` — the `<int> : ` prefix is found and `int.TryParse(" 250")` succeeds BEFORE any command-name matching, so leading whitespace does not block the prefix |
| `DELAY : -50` | negative delay parses fine (only the `<int> : ` PREFIX path requires `> 0` to emit) |
| `DELAY : 5 : 0 : 999` | randomize flag `0` still requires/parses `array[3]`; `to_line` drops the rand field because `randomize` is false |
| `WAIT FOR USER : x : y : 1 : 0` | `anything=1` -> key/modifier fields are present but NOT parsed (`x`/`y` would fail `int.Parse` otherwise); defaults 88/Alt+Ctrl kept |
| `WAIT FOR : t : appear` | minimal tail — missing `array[3]`/`array[4]` leave ms=0/regex=false inside the C# try |
| `WAIT FOR : t : appear : -5000 : 0` | `Math.Abs(-5000)` = 5000 stored |
| `REPEAT : 5 : 0 : 0 : p : 1` | 6 fields -> `array.Length > 6` guard fails, random flag/upper NOT read; `prompt_text` = `p` |
| `IF PIXEL COLOR EQUALS : R10 : 20 : 255 : 0` | `R` prefix: Y `"20"` -> `Substring(1)` -> `0`; relative_coordinates = true |
| `IF PIXEL COLOR EQUALS : 10 : 20 : 255 : 1` | absolute coords, not_equals = 1 |
| `OPEN FILE : app.exe` | only `array[1]` required; arguments default `""`, admin flag false |
| `SET CLIPBOARD : text` | prompt flag/prompt text optional; `prompt_text` keeps the constructor default |
| `IF CLIPBOARD EQUALS : x : 1` | `array[2]` present -> not_equals; missing `array[3]` leaves compare_type = Equals |
| `SHUTDOWN : 0` / `SHUTDOWN : 99` | raw `int.Parse` discriminant — out-of-range values parse and are inert at playback |
| `MOVE WINDOW : X : 0 : 9 : 0 : 0 : 100 : 100` | StateCode `9` -> `set_state_code` maps anything not 1/2 to Normal(0); rect `L:T:W:H` = 0:0:100:100 |
| `IF WINDOW EXISTS : a :: b : 1` | ` :: ` unescapes to caption `a : b`, regex = 1 — **non-idempotent**: `IfWindowExistsCommand.ToString` writes the caption RAW (no ` :: ` re-escape, unlike `IF WINDOW IN FOCUS`), so re-parse sees caption `a` + stray field `b`. See `NON_IDEMPOTENT_FIXTURES` in `corpus_roundtrip.rs`. |
| `GOTO : my label` | label with a space |
| `Keyboard : A : BogusEvent` | unknown event name -> `KeyUp` (only `KeyDown`/`SystemKeyDown`/`KeyPress` recognised) |
| `Keyboard : Back : KeyPress` | named key + KeyPress |
| `Keyboard : a : KeyPress` | lowercase `a` is not in `GetCodeByKey` -> code 0 -> `to_line` emits `none` (round-trips to 0) |

### `21-edge-errors.mcr` — lines that must abort the file parse
`DELAY : 1` parses, then the FIRST error aborts the whole-file parse at
line 2. Each line is also covered individually via `parse_commands` in
`malformed_lines_behave_per_manifest`:

| Line | Expected error |
|---|---|
| `FIND IMAGE : Qk1G : 0` | `Qk1G` is valid base64 (3 bytes `BM\x1A`) but not a decodable image — `FindImageCommand` ctor has no try/catch, `image::load_from_memory` fails -> ParseError |
| `IF IMAGE : Qk1G : 1` | same payload failure via `IfImageCommand::try_from_base64` |
| `Keyboard : SystemKeyUp` | only 2 fields — `array[2]` (event name) missing -> ParseError |
| `Mouse : 10 : R20 : Click : 0 : 0 : 0` | `R`/`C` prefix is read from X only; Y `R20` hits `int.Parse` -> ParseError |
| `500 : DELAY :` | `<int> : ` prefix consumed first, leaving remainder `DELAY :`; the trailing-`" :"` strip inside `CreateFromCommandString` reduces it to bare `DELAY` -> `array[1]` missing -> ParseError |


## Command-type coverage checklist

All 48 parser command types appear in valid serialized form:

`DELAY`, `Mouse`, `Keyboard`, `OPEN WEBSITE`, `TYPE TEXT`, `TYPE DATE`,
`TYPE ENVIRONMENT`, `SET CLIPBOARD`, `IF CLIPBOARD EQUALS`,
`INCREMENT CLIPBOARD`, `CLEAR CLIPBOARD`, `PASTE`, `WAIT FOR CURSOR`,
`MESSAGE BOX`, `IF MESSAGE`, `OPEN FILE`, `IF FILE EXISTS`, `DELETE FILE`,
`COPY FILE`, `PLAY MACRO`, `RASCONNECT`, `SHUTDOWN`, `WAIT FOR`,
`WAIT FOR PROCESS`, `WAIT FOR USER`, `CLOSE WINDOW`, `SWITCH TO WINDOW`,
`IF WINDOW EXISTS`, `IF WINDOW IN FOCUS`, `IF PROCESS EXISTS`, `MOVE WINDOW`,
`REPEAT`, `ENDREPEAT`, `EXIT LOOP`, `IF ITERATION EQUALS`, `ELSE`, `ENDIF`,
`BREAKPOINT`, `PAUSE PLAYBACK`, `LABEL`, `COMMENT`, `GOTO`, `FIND PIXEL`,
`IF PIXEL FOUND`, `IF PIXEL COLOR EQUALS`, `FIND IMAGE`, `IF IMAGE`,
`RUN CSHARP`.

## Fixtures 22-37 — per-command-family edge corpus (wave expansion)

61 fixtures added covering every command family's field edges, escapes,
flow nesting, and realistic macro flows. All parse cleanly and round-trip
through both serializers (verified by `corpus_roundtrip.rs`, whose valid
count is now derived from the directory rather than hardcoded).

| Series | Coverage |
|---|---|
| `22-wait-window-*` | `WAIT FOR` timeout tail (abs/overflow/non-numeric ms discards BOTH tail fields inside the C# try; `appear` is case-sensitive), caption escapes, `WAIT FOR PROCESS` name matching, `WAIT FOR CURSOR` bare-only quirk, `WAIT FOR USER` modifier matrix + `anything=1` skip-parse. Two null-producing lines document keyword quirks (`WAIT FOR CURSOR : 1`, `WAIT FOR WINDOW` is not an on-disk token). |
| `23-wait-for-*` | Additional WAIT FOR CURSOR/USER/WINDOW/PROCESS edge variants. |
| `24-if-pixel-*` | `IF PIXEL FOUND` / `IF PIXEL COLOR EQUALS` / `FIND PIXEL` rect (T:L:B:R), flags, `R`/`C` coord prefixes. |
| `25-if-image-*` | `IF IMAGE` / `FIND IMAGE` field edges and payload quirks (valid base64 BMP payloads). |
| `26-flow-nest-*` | `REPEAT`/`IF`/`GOTO`/`LABEL` nesting, random repeat, depth edges. |
| `27-type-formats-*` | `TYPE DATE` single-char standard + custom formats, `TYPE ENVIRONMENT` app/env modes and literal edges. |
| `28-keyboard-*` | `Keyboard` chords, event names, keycodes, named keys. |
| `29-mouse-*` | `Mouse` coords/events/recorded/wheel field edges. |
| `30-file-cmds-*` | `OPEN FILE`, `IF FILE EXISTS`, `DELETE FILE`, `COPY FILE`, `RUN CSHARP`. |
| `31-process-cmds-*` | `WAIT FOR PROCESS`, `IF PROCESS EXISTS` name/regex/wildcard edges. |
| `32-window-cmds-*` | `CLOSE WINDOW`, `SWITCH TO WINDOW`, `MOVE WINDOW`, `IF WINDOW *` families. |
| `33-playmacro-*` | `PLAY MACRO` basic/child/edge/parent nesting (plain `.mcr` pair). |
| `34-delay-prefix-*` | `<int> : ` prefix values, whitespace, quirks across command types. |
| `35-escapes-*` | `{#crlf#}` / ` :: ` escapes in text payloads, clipboard/C# payloads, window titles, and raw (non-unescaped) fields (`COMMENT`, `LABEL`, `GOTO`, `TYPE DATE`, `TYPE ENVIRONMENT`, `OPEN WEBSITE`, `DELETE FILE`, `COPY FILE`, `RASCONNECT`). |
| `36-field-edge-*` | Empty-middle, numeric, trailing, and value edge fields across commands. |
| `37-realworld-*` | Realistic end-to-end macro flows (daily report, file backup, game macro, login form, notepad note). |
| `38-case-keywords` | Case-sensitivity sweep — lowercase/mixed-case keyword variants are skipped by the tolerant parser (0 commands); `DELAY`/`COMMENT` anchors keep the file non-empty. |
| `39-label-comment-collisions` | `LABEL`/`COMMENT` `StartsWith` prefix collisions (`LABELS`/`LABELED`/`COMMENTED`/`COMMENTS`, missing-separator `LABEL:`) and lowercase `label`/`comment` producing nothing. |
| `40-bare-keyword-suffixes` | Bare keywords with ` :` suffixes/colons parse to nothing (bare match precedes the `" :"` strip); valid bare and field forms alongside. |
| `41-repeat-minimal` | `REPEAT` short field forms — prompt/clipboard flags zero the count in the setters; `IF ITERATION EQUALS` mod-flag field. |
| `42-empty-middle-payloads` | `X :  : y` empty-middle fields store `""` across file/window/clipboard/flow commands (`SHUTDOWN` excluded — empty int field is a parse error). |
| `43-wait-for-user-flags` | `WAIT FOR USER` non-`"1"` `anything` values (`yes`/`true`/empty/`0`) fall through to key/modifier parsing; timeout `-1` is `Math.Abs`'d at parse. |
| `44-vpn-shutdown-cmds` | Isolated `RASCONNECT`/`SHUTDOWN` lines: VPN names with spaces and a raw ` :: ` field (RASCONNECT does NOT unescape — name arrives verbatim at `connect_vpn`), and `SHUTDOWN : 1/2/3` mapping to host codes 1/2/0 (file discriminant != `ShutdownSystem` code). |
| `45-utf8-bom` | UTF-8 BOM (`EF BB BF`) + `LABEL : bom` / `DELAY : 5`. Decoded via `read_text_csharp` (`File.OpenText` BOM sniff) in the corpus test helpers — `fs::read_to_string` would leave a U+FEFF that breaks the `LABEL` prefix match. |
| `46-utf16le-bom` | UTF-16LE with BOM (`FF FE`), CRLF newlines: `LABEL : utf16` / `DELAY : 7` / `TYPE TEXT : hi`. Not valid UTF-8 — requires the `read_text_csharp` decode path. |
| `47-lone-cr` | Old-Mac line endings: `LABEL : cr` / `DELAY : 3` / `COMMENT : old mac style` separated by lone `\r` only (`StreamReader.ReadLine` treats `\r` as a terminator; `csharp_lines` mirrors it). |
| `48-prefix-sign-edge` | `<int> : ` delay-prefix notation edges: `1e3 : DELAY` produces nothing (`int.TryParse` rejects scientific notation -> whole line unknown); `+5 : DELAY : 10` -> `DelayCommand(5)` + `DelayCommand(10)`; `-0 : DELAY : 10` -> `DelayCommand(10)` only (`-0` == 0, prefix consumed without emitting a delay). 3 commands total. |
