//! WinForms `menuStrip1` keyboard navigation — the state machine behind
//! `MainWindow.menu-nav-key` (MainForm.cs `menuStrip1` Alt handling +
//! `ToolStripMenuItem` dropdown arrow/Enter/Esc behaviour).
//!
//! .slint cannot iterate a model (no loops in expressions, recursion is
//! rejected as a binding loop), so the "next selectable row" scan lives
//! here in Rust where the resolved `menu-items-*` trees are readable.
//! The `.slint` side only routes keys and renders the `menu-sel-*` /
//! `menu-sub*` state this module computes.
//!
//! Level model (mirrors the panel stack in `menu_strip.slint`):
//!   Title  — the 7 strip titles while `open_index < 0` (menu mode)
//!   Drop   — `MenuDropPanel` rows (`menu-sel-drop`)
//!   Sub1   — the open `MenuMidPanel`/`MenuRecentPanel` rows
//!            (`menu-sel-mid`; recent rows are just popup-less leaves)
//!   Leaf   — the open `MenuLeafPanel` rows (`menu-sel-leaf`)
//!
//! `sub1`/`sub2` are the open popup row indices (drop->sub1, mid->sub2).
//! Selection never lands on `sep`, `visible:false` or `enabled:false`
//! rows — WinForms skips them entirely.

use crate::{MenuLeafItem, MenuNode1, MenuNode2};
use slint::{Model, ModelRc};

/// Number of top-level titles (File..Help) — `MenuStrip.titles`.
pub const TITLES: usize = 7;

/// Navigation keys forwarded by `main_window.slint` `kb.key-pressed`.
/// Codes are part of the .slint/Rust contract — keep in sync with the
/// `menu-nav-key(...)` call sites there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    /// Bare Alt press — toggles menu mode (WinForms `menuStrip1`).
    Alt,
    /// F10 — same menu-mode toggle as Alt in WinForms.
    F10,
}

impl NavKey {
    pub fn from_code(code: i32) -> Option<NavKey> {
        Some(match code {
            0 => NavKey::Up,
            1 => NavKey::Down,
            2 => NavKey::Left,
            3 => NavKey::Right,
            4 => NavKey::Enter,
            5 => NavKey::Esc,
            6 => NavKey::Alt,
            7 => NavKey::F10,
            _ => return None,
        })
    }
}

/// One row's keyboard-nav descriptor. Built from the generated Slint
/// structs by the `*_rows` helpers below; `NavRow`s are pure data so the
/// state machine stays unit-testable without Slint models.
#[derive(Clone, Debug, PartialEq)]
pub struct NavRow {
    /// `visible && !sep && enabled` — the only rows selection/activation
    /// may land on (WinForms skips the rest entirely).
    pub selectable: bool,
    /// Row opens a submenu/popup on Right or Enter.
    pub popup: bool,
    /// First selectable row index inside the popup (-1 = none/leaf).
    pub sub_first: i32,
    /// Dispatch id fired on Enter (`""` = none); `kind` selects the
    /// `menu-action` (0) vs `insert-command` (1) callback.
    pub action: String,
    pub kind: i32,
}

/// Mirror of the `MainWindow` `menu-*` properties. `-1` = "none" for
/// every index, matching the `.slint` property defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuNavState {
    /// Menu mode active (Alt toggled or kb-driven dropdown).
    pub menu_kb: bool,
    /// Open dropdown index, -1 = none (File..Help = 0..6).
    pub open_index: i32,
    /// Highlighted title while `open_index < 0`.
    pub sel_top: i32,
    pub sel_drop: i32,
    pub sel_mid: i32,
    pub sel_leaf: i32,
    /// Open popup row indices: drop->sub1 (mid/recent), mid->sub2 (leaf).
    pub sub1: i32,
    pub sub2: i32,
}

impl Default for MenuNavState {
    fn default() -> Self {
        MenuNavState {
            menu_kb: false,
            open_index: -1,
            sel_top: -1,
            sel_drop: -1,
            sel_mid: -1,
            sel_leaf: -1,
            sub1: -1,
            sub2: -1,
        }
    }
}

/// Row sets for the levels BELOW the current one. `menus` holds all
/// seven drop-level row sets so Left/Right/Down can retarget a different
/// top-level menu; `mid`/`leaf` describe the currently open sub1/sub2
/// popups (empty when closed).
pub struct NavCtx<'a> {
    pub menus: &'a [Vec<NavRow>],
    pub mid: &'a [NavRow],
    pub leaf: &'a [NavRow],
}

pub struct NavResult {
    pub state: MenuNavState,
    /// `(action, kind)` to dispatch through `menu-action` /
    /// `insert-command`, then close all menus.
    pub activate: Option<(String, i32)>,
}

/// First selectable row index, -1 when the level has none.
fn first_sel(rows: &[NavRow]) -> i32 {
    rows.iter()
        .position(|r| r.selectable)
        .map(|i| i as i32)
        .unwrap_or(-1)
}

/// Next selectable row after `from` in direction `dir` (+1/-1);
/// -1 when the level ends (WinForms does not wrap vertically).
fn step(rows: &[NavRow], from: i32, dir: i32) -> i32 {
    let mut i = from + dir;
    while i >= 0 && (i as usize) < rows.len() {
        if rows[i as usize].selectable {
            return i;
        }
        i += dir;
    }
    -1
}

fn get(rows: &[NavRow], i: i32) -> Option<&NavRow> {
    if i >= 0 {
        rows.get(i as usize)
    } else {
        None
    }
}

/// Which keyboard level the state is on.
enum Level {
    Title,
    Drop,
    Sub1,
    Leaf,
}

fn level(st: &MenuNavState) -> Level {
    if st.open_index < 0 {
        Level::Title
    } else if st.sub1 < 0 {
        Level::Drop
    } else if st.sub2 < 0 {
        Level::Sub1
    } else {
        Level::Leaf
    }
}

/// Drop-level rows for top-level menu `idx` (clamped into 0..TITLES).
fn drop_rows_at<'a>(ctx: &'a NavCtx, idx: i32) -> &'a [NavRow] {
    let i = idx.clamp(0, TITLES as i32 - 1) as usize;
    ctx.menus.get(i).map(Vec::as_slice).unwrap_or(&[])
}

/// Open the dropdown for top-level menu `idx` with the first row
/// highlighted (WinForms selects the first item on keyboard open).
fn open_dropdown(s: &mut MenuNavState, ctx: &NavCtx, idx: i32) {
    s.open_index = idx;
    s.sel_top = idx;
    s.sel_drop = first_sel(drop_rows_at(ctx, idx));
    s.sel_mid = -1;
    s.sel_leaf = -1;
    s.sub1 = -1;
    s.sub2 = -1;
    s.menu_kb = true;
}

/// Cycle to the adjacent top-level dropdown (WinForms Left/Right on the
/// menu bar and inside a leaf-less popup). Wraps around like WinForms.
fn cycle_menu(s: &mut MenuNavState, ctx: &NavCtx, dir: i32) {
    let next = (s.open_index + dir).rem_euclid(TITLES as i32);
    open_dropdown(s, ctx, next);
}

/// Open the sub1 popup on drop row `sel_drop`, highlighting its first
/// selectable row.
fn open_sub1(s: &mut MenuNavState, ctx: &NavCtx) {
    let Some(row) = get(drop_rows_at(ctx, s.open_index), s.sel_drop) else {
        return;
    };
    if !row.popup || row.sub_first < 0 {
        return;
    }
    s.sub1 = s.sel_drop;
    s.sel_mid = row.sub_first;
    s.sel_leaf = -1;
    s.sub2 = -1;
}

/// Open the sub2 (leaf) popup on sub1 row `sel_mid`.
fn open_sub2(s: &mut MenuNavState, ctx: &NavCtx) {
    let Some(row) = get(ctx.mid, s.sel_mid) else {
        return;
    };
    if !row.popup || row.sub_first < 0 {
        return;
    }
    s.sub2 = s.sel_mid;
    s.sel_leaf = row.sub_first;
}

/// Enter/Right on a row: popup rows open their submenu, leaf rows with
/// an action activate. Returns the action to fire, if any.
fn enter_row(s: &mut MenuNavState, ctx: &NavCtx, lvl: Level) -> Option<(String, i32)> {
    match lvl {
        Level::Title => {
            let idx = if s.sel_top >= 0 { s.sel_top } else { 0 };
            open_dropdown(s, ctx, idx);
            None
        }
        Level::Drop => {
            let row = get(drop_rows_at(ctx, s.open_index), s.sel_drop);
            match row {
                Some(r) if r.popup && r.sub_first >= 0 => {
                    open_sub1(s, ctx);
                    None
                }
                Some(r) if r.selectable && !r.action.is_empty() => {
                    let act = (r.action.clone(), r.kind);
                    close_all(s);
                    Some(act)
                }
                _ => None,
            }
        }
        Level::Sub1 => {
            let row = get(ctx.mid, s.sel_mid);
            match row {
                Some(r) if r.popup && r.sub_first >= 0 => {
                    open_sub2(s, ctx);
                    None
                }
                Some(r) if r.selectable && !r.action.is_empty() => {
                    let act = (r.action.clone(), r.kind);
                    close_all(s);
                    Some(act)
                }
                _ => None,
            }
        }
        Level::Leaf => {
            let row = get(ctx.leaf, s.sel_leaf);
            match row {
                Some(r) if r.selectable && !r.action.is_empty() => {
                    let act = (r.action.clone(), r.kind);
                    close_all(s);
                    Some(act)
                }
                _ => None,
            }
        }
    }
}

/// Close everything — dropdown, popups, menu mode (WinForms Esc on the
/// top dropdown level / after activating an item).
fn close_all(s: &mut MenuNavState) {
    s.menu_kb = false;
    s.open_index = -1;
    s.sel_top = -1;
    s.sel_drop = -1;
    s.sel_mid = -1;
    s.sel_leaf = -1;
    s.sub1 = -1;
    s.sub2 = -1;
}

/// Close the innermost popup only (WinForms Esc inside a submenu).
fn close_innermost(s: &mut MenuNavState) {
    if s.sub2 >= 0 {
        s.sub2 = -1;
        s.sel_leaf = -1;
    } else if s.sub1 >= 0 {
        s.sub1 = -1;
        s.sel_mid = -1;
        s.sel_leaf = -1;
        s.sub2 = -1;
    } else {
        close_all(s);
    }
}

/// Left arrow: close the innermost popup, or at the top dropdown level
/// move to the parent level — the highlighted menu-bar title.
fn left_key(s: &mut MenuNavState, ctx: &NavCtx, lvl: Level) {
    match lvl {
        Level::Title => {
            s.sel_top = if s.sel_top < 0 {
                TITLES as i32 - 1
            } else {
                (s.sel_top - 1).rem_euclid(TITLES as i32)
            };
        }
        Level::Drop => {
            // Parent level = the menu bar: close the dropdown, keep menu
            // mode with this title highlighted (MainForm behaviour).
            s.sel_top = s.open_index;
            s.open_index = -1;
            s.sel_drop = -1;
            s.sel_mid = -1;
            s.sel_leaf = -1;
            s.sub1 = -1;
            s.sub2 = -1;
            s.menu_kb = true;
            let _ = ctx;
        }
        Level::Sub1 | Level::Leaf => close_innermost(s),
    }
}

/// Right arrow: open the highlighted row's popup; on a leaf row cycle
/// to the next top-level menu (WinForms behaviour).
fn right_key(s: &mut MenuNavState, ctx: &NavCtx, lvl: Level) {
    match lvl {
        Level::Title => {
            s.sel_top = if s.sel_top < 0 {
                0
            } else {
                (s.sel_top + 1).rem_euclid(TITLES as i32)
            };
        }
        Level::Drop => {
            let row = get(drop_rows_at(ctx, s.open_index), s.sel_drop);
            match row {
                Some(r) if r.popup && r.sub_first >= 0 => open_sub1(s, ctx),
                Some(r) if r.popup => {}
                _ => cycle_menu(s, ctx, 1),
            }
        }
        Level::Sub1 => {
            let row = get(ctx.mid, s.sel_mid);
            match row {
                Some(r) if r.popup && r.sub_first >= 0 => open_sub2(s, ctx),
                Some(r) if r.popup => {}
                _ => cycle_menu(s, ctx, 1),
            }
        }
        // Leaf rows have no popup — Right cycles to the next menu.
        Level::Leaf => cycle_menu(s, ctx, 1),
    }
}

/// Up/Down: move the level's highlight, skipping non-selectable rows.
fn vertical_key(s: &mut MenuNavState, ctx: &NavCtx, lvl: Level, dir: i32) {
    match lvl {
        Level::Title => {
            // Down (and Up) opens the highlighted title's dropdown.
            let idx = if s.sel_top >= 0 { s.sel_top } else { 0 };
            open_dropdown(s, ctx, idx);
        }
        Level::Drop => {
            let rows = drop_rows_at(ctx, s.open_index);
            let next = step(rows, s.sel_drop, dir);
            if next >= 0 {
                s.sel_drop = next;
            }
            s.menu_kb = true;
        }
        Level::Sub1 => {
            let next = step(ctx.mid, s.sel_mid, dir);
            if next >= 0 {
                s.sel_mid = next;
            }
            s.menu_kb = true;
        }
        Level::Leaf => {
            let next = step(ctx.leaf, s.sel_leaf, dir);
            if next >= 0 {
                s.sel_leaf = next;
            }
            s.menu_kb = true;
        }
    }
}

/// Advance the menu navigation state machine by one key press.
///
pub fn nav_key(st: &MenuNavState, key: NavKey, ctx: &NavCtx) -> NavResult {
    let mut s = st.clone();
    let mut activate = None;

    match key {
        NavKey::Alt | NavKey::F10 => {
            // WinForms menuStrip1: Alt toggles menu mode. With a dropdown
            // open, Alt returns to the menu bar with that title
            // highlighted; a second Alt (or Esc) exits menu mode.
            if s.open_index >= 0 {
                s.sel_top = s.open_index;
                s.open_index = -1;
                s.sel_drop = -1;
                s.sel_mid = -1;
                s.sel_leaf = -1;
                s.sub1 = -1;
                s.sub2 = -1;
                s.menu_kb = true;
            } else if s.menu_kb {
                s.menu_kb = false;
                s.sel_top = -1;
            } else {
                s.menu_kb = true;
                s.sel_top = 0;
            }
        }
        NavKey::Esc => {
            if s.open_index >= 0 || s.menu_kb {
                close_innermost(&mut s);
            }
        }
        NavKey::Enter => {
            if s.open_index >= 0 || s.menu_kb {
                activate = enter_row(&mut s, ctx, level(st));
            }
        }
        NavKey::Up => {
            if s.open_index >= 0 || s.menu_kb {
                vertical_key(&mut s, ctx, level(st), -1);
            }
        }
        NavKey::Down => {
            if s.open_index >= 0 || s.menu_kb {
                vertical_key(&mut s, ctx, level(st), 1);
            }
        }
        NavKey::Left => {
            if s.open_index >= 0 || s.menu_kb {
                left_key(&mut s, ctx, level(st));
            }
        }
        NavKey::Right => {
            if s.open_index >= 0 || s.menu_kb {
                right_key(&mut s, ctx, level(st));
            }
        }
    }

    NavResult { state: s, activate }
}

// ---- NavRow builders (generated Slint structs -> pure data) -----------

fn first_sel_idx(count: usize, selectable: impl Fn(usize) -> bool) -> i32 {
    (0..count)
        .find(|&i| selectable(i))
        .map(|i| i as i32)
        .unwrap_or(-1)
}

fn node1_selectable(n: &MenuNode1) -> bool {
    n.visible && !n.sep && n.enabled
}

fn node2_selectable(n: &MenuNode2) -> bool {
    n.visible && !n.sep && n.enabled
}

fn leaf_selectable(n: &MenuLeafItem) -> bool {
    n.visible && !n.sep && n.enabled
}

/// Rows of the File > Recent popup: `files[0..n)` then a separator at
/// `n` and "Clear recent items" at `n+1` (same indexing as
/// `MenuRecentPanel`).
pub fn recent_rows(files: &[String]) -> Vec<NavRow> {
    let mut rows: Vec<NavRow> = files
        .iter()
        .map(|f| NavRow {
            selectable: true,
            popup: false,
            sub_first: -1,
            action: format!("file.open-recent:{f}"),
            kind: 0,
        })
        .collect();
    rows.push(NavRow {
        selectable: false,
        popup: false,
        sub_first: -1,
        action: String::new(),
        kind: 0,
    });
    rows.push(NavRow {
        selectable: true,
        popup: false,
        sub_first: -1,
        action: "file.clear-recent".to_string(),
        kind: 0,
    });
    rows
}

/// Drop-level (`MenuNode1`) rows for one top-level menu.
pub fn drop_rows(items: &ModelRc<MenuNode1>, recent: &[String]) -> Vec<NavRow> {
    let recent_rows = recent_rows(recent);
    (0..items.row_count())
        .filter_map(|i| items.row_data(i))
        .map(|n| {
            let sub_first = if n.recent {
                first_sel(&recent_rows)
            } else if n.children.row_count() > 0 {
                first_sel_idx(n.children.row_count(), |i| {
                    n.children
                        .row_data(i)
                        .map(|c| node2_selectable(&c))
                        .unwrap_or(false)
                })
            } else {
                -1
            };
            NavRow {
                selectable: node1_selectable(&n),
                popup: n.recent || n.children.row_count() > 0,
                sub_first,
                action: n.action.to_string(),
                kind: n.kind,
            }
        })
        .collect()
}

/// Mid-level (`MenuNode2`) rows — children of an open drop row.
pub fn mid_rows(items: &ModelRc<MenuNode2>) -> Vec<NavRow> {
    (0..items.row_count())
        .filter_map(|i| items.row_data(i))
        .map(|n| {
            let sub_first = if n.children.row_count() > 0 {
                first_sel_idx(n.children.row_count(), |i| {
                    n.children
                        .row_data(i)
                        .map(|c| leaf_selectable(&c))
                        .unwrap_or(false)
                })
            } else {
                -1
            };
            NavRow {
                selectable: node2_selectable(&n),
                popup: n.children.row_count() > 0,
                sub_first,
                action: n.action.to_string(),
                kind: n.kind,
            }
        })
        .collect()
}

/// Leaf-level (`MenuLeafItem`) rows — grandchildren of a mid row.
pub fn leaf_rows(items: &ModelRc<MenuLeafItem>) -> Vec<NavRow> {
    (0..items.row_count())
        .filter_map(|i| items.row_data(i))
        .map(|n| NavRow {
            selectable: leaf_selectable(&n),
            popup: false,
            sub_first: -1,
            action: n.action.to_string(),
            kind: n.kind,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(selectable: bool, popup: bool, sub_first: i32, action: &str) -> NavRow {
        NavRow {
            selectable,
            popup,
            sub_first,
            action: action.to_string(),
            kind: 0,
        }
    }

    /// File-menu-shaped drop level: leaf, leaf, sep, popup, leaf.
    fn drop() -> Vec<NavRow> {
        vec![
            row(true, false, -1, "a"),
            row(true, false, -1, "b"),
            row(false, false, -1, ""), // separator
            row(true, true, 0, ""),    // submenu -> mid level
            row(true, false, -1, "c"),
        ]
    }

    fn mid() -> Vec<NavRow> {
        vec![
            row(true, false, -1, "m1"),
            row(false, false, -1, ""), // separator
            row(true, true, 1, ""),    // leaf popup -> leaf level
        ]
    }

    fn leaf() -> Vec<NavRow> {
        vec![
            row(true, false, -1, "l0"),
            row(false, false, -1, ""),
            row(true, false, -1, "l2"),
        ]
    }

    fn ctx<'a>(menus: &'a [Vec<NavRow>], mid: &'a [NavRow], leaf: &'a [NavRow]) -> NavCtx<'a> {
        NavCtx { menus, mid, leaf }
    }

    fn seven_menus() -> Vec<Vec<NavRow>> {
        let mut v = vec![drop()];
        v.resize(TITLES, drop());
        v
    }

    #[test]
    fn alt_enters_menu_mode_on_first_title() {
        let st = MenuNavState::default();
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let res = nav_key(&st, NavKey::Alt, &ctx(&menus, &m, &l));
        assert!(res.state.menu_kb);
        assert_eq!(res.state.sel_top, 0);
        assert_eq!(res.state.open_index, -1);
    }

    #[test]
    fn second_alt_exits_menu_mode() {
        let st = MenuNavState {
            menu_kb: true,
            sel_top: 2,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let res = nav_key(&st, NavKey::Alt, &ctx(&menus, &m, &l));
        assert!(!res.state.menu_kb);
        assert_eq!(res.state.sel_top, -1);
    }

    #[test]
    fn title_left_right_wraps() {
        let st = MenuNavState {
            menu_kb: true,
            sel_top: 0,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let c = ctx(&menus, &m, &l);
        let res = nav_key(&st, NavKey::Left, &c);
        assert_eq!(res.state.sel_top, TITLES as i32 - 1);
        let res = nav_key(&res.state, NavKey::Right, &c);
        assert_eq!(res.state.sel_top, 0);
        let res = nav_key(&res.state, NavKey::Right, &c);
        assert_eq!(res.state.sel_top, 1);
    }

    #[test]
    fn down_opens_dropdown_with_first_selectable() {
        let st = MenuNavState {
            menu_kb: true,
            sel_top: 0,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let res = nav_key(&st, NavKey::Down, &ctx(&menus, &m, &l));
        assert_eq!(res.state.open_index, 0);
        assert_eq!(res.state.sel_drop, 0);
        assert_eq!(res.state.sel_top, 0);
    }

    #[test]
    fn vertical_skips_separator_and_stops_at_ends() {
        // drop(): selectable at 0,1 then sep at 2 -> Down from 1 lands on 3.
        let st = MenuNavState {
            open_index: 0,
            sel_drop: 1,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let c = ctx(&menus, &m, &l);
        let res = nav_key(&st, NavKey::Down, &c);
        assert_eq!(res.state.sel_drop, 3);
        // Down again -> 4; again -> stays 4 (no wrap).
        let res = nav_key(&res.state, NavKey::Down, &c);
        assert_eq!(res.state.sel_drop, 4);
        let res = nav_key(&res.state, NavKey::Down, &c);
        assert_eq!(res.state.sel_drop, 4);
        // Up from 4 crosses the separator back to 3, then 1.
        let res = nav_key(&res.state, NavKey::Up, &c);
        assert_eq!(res.state.sel_drop, 3);
        let res = nav_key(&res.state, NavKey::Up, &c);
        assert_eq!(res.state.sel_drop, 1);
    }

    #[test]
    fn up_from_no_selection_stays_until_down() {
        let st = MenuNavState {
            open_index: 0,
            sel_drop: -1,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let res = nav_key(&st, NavKey::Up, &ctx(&menus, &m, &l));
        assert_eq!(res.state.sel_drop, -1);
        let res = nav_key(&res.state, NavKey::Down, &ctx(&menus, &m, &l));
        assert_eq!(res.state.sel_drop, 0);
    }

    #[test]
    fn right_opens_submenu_and_enter_descends() {
        // sel_drop=3 is the popup row (sub_first=0).
        let st = MenuNavState {
            open_index: 0,
            sel_drop: 3,
            ..Default::default()
        };
        let menus = seven_menus();
        let mv = mid();
        let lv = leaf();
        let res = nav_key(&st, NavKey::Right, &ctx(&menus, &mv, &lv));
        assert_eq!(res.state.sub1, 3);
        assert_eq!(res.state.sel_mid, 0);
        assert_eq!(res.state.sub2, -1);
        // Enter on mid row 2 (popup, sub_first=1) opens leaf level.
        let st2 = MenuNavState {
            open_index: 0,
            sel_drop: 3,
            sub1: 3,
            sel_mid: 2,
            ..Default::default()
        };
        let res = nav_key(&st2, NavKey::Enter, &ctx(&menus, &mv, &lv));
        assert_eq!(res.state.sub2, 2);
        assert_eq!(res.state.sel_leaf, 1);
        assert!(res.activate.is_none());
    }

    #[test]
    fn enter_on_leaf_activates_and_closes_all() {
        let st = MenuNavState {
            menu_kb: true,
            open_index: 0,
            sel_drop: 3,
            sub1: 3,
            sel_mid: 0,
            sub2: 2,
            sel_leaf: 2,
            ..Default::default()
        };
        let menus = seven_menus();
        let mv = mid();
        let lv = leaf();
        let res = nav_key(&st, NavKey::Enter, &ctx(&menus, &mv, &lv));
        assert_eq!(res.activate, Some(("l2".to_string(), 0)));
        assert_eq!(res.state.open_index, -1);
        assert!(!res.state.menu_kb);
        assert_eq!(res.state.sel_leaf, -1);
    }

    #[test]
    fn esc_closes_innermost_first() {
        let st = MenuNavState {
            menu_kb: true,
            open_index: 0,
            sel_drop: 3,
            sub1: 3,
            sel_mid: 2,
            sub2: 2,
            sel_leaf: 1,
            ..Default::default()
        };
        let menus = seven_menus();
        let mv = mid();
        let lv = leaf();
        let c = ctx(&menus, &mv, &lv);
        // Esc at leaf level closes only sub2.
        let res = nav_key(&st, NavKey::Esc, &c);
        assert_eq!(res.state.sub2, -1);
        assert_eq!(res.state.sel_leaf, -1);
        assert_eq!(res.state.sub1, 3);
        assert_eq!(res.state.open_index, 0);
        // Esc at sub1 level closes sub1 -> back to drop level.
        let res = nav_key(&res.state, NavKey::Esc, &c);
        assert_eq!(res.state.sub1, -1);
        assert_eq!(res.state.sel_mid, -1);
        assert_eq!(res.state.open_index, 0);
        assert_eq!(res.state.sel_drop, 3);
        // Esc at drop level closes everything.
        let res = nav_key(&res.state, NavKey::Esc, &c);
        assert_eq!(res.state.open_index, -1);
        assert!(!res.state.menu_kb);
    }

    #[test]
    fn left_at_drop_returns_to_title_mode() {
        let st = MenuNavState {
            menu_kb: true,
            open_index: 2,
            sel_drop: 1,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let res = nav_key(&st, NavKey::Left, &ctx(&menus, &m, &l));
        assert_eq!(res.state.open_index, -1);
        assert_eq!(res.state.sel_top, 2);
        assert!(res.state.menu_kb);
    }

    #[test]
    fn right_on_leaf_cycles_to_next_menu() {
        let st = MenuNavState {
            open_index: 0,
            sel_drop: 3,
            sub1: 3,
            sel_mid: 0,
            sub2: 2,
            sel_leaf: 0,
            ..Default::default()
        };
        let menus = seven_menus();
        let mv = mid();
        let lv = leaf();
        let res = nav_key(&st, NavKey::Right, &ctx(&menus, &mv, &lv));
        assert_eq!(res.state.open_index, 1);
        assert_eq!(res.state.sel_drop, 0);
        assert_eq!(res.state.sub1, -1);
        assert_eq!(res.state.sub2, -1);
    }

    #[test]
    fn enter_on_separator_does_nothing() {
        let st = MenuNavState {
            open_index: 0,
            sel_drop: 2,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let res = nav_key(&st, NavKey::Enter, &ctx(&menus, &m, &l));
        assert!(res.activate.is_none());
        assert_eq!(res.state.open_index, 0);
        assert_eq!(res.state.sel_drop, 2);
    }

    #[test]
    fn enter_on_drop_leaf_activates() {
        let st = MenuNavState {
            open_index: 0,
            sel_drop: 0,
            ..Default::default()
        };
        let menus = seven_menus();
        let m = vec![];
        let l = vec![];
        let res = nav_key(&st, NavKey::Enter, &ctx(&menus, &m, &l));
        assert_eq!(res.activate, Some(("a".to_string(), 0)));
        assert_eq!(res.state.open_index, -1);
    }

    #[test]
    fn recent_rows_indexing() {
        let files = vec!["a.mcr".to_string(), "b.mcr".to_string()];
        let rows = recent_rows(&files);
        assert_eq!(rows.len(), 4);
        assert!(rows[0].selectable && rows[0].action == "file.open-recent:a.mcr");
        assert!(rows[1].selectable);
        assert!(!rows[2].selectable); // separator
        assert!(rows[3].selectable && rows[3].action == "file.clear-recent");
    }
}
