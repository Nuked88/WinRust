//! The look of the file manager window, in the same palette as topbar: the top part (tabs, back / forward / up / reload,
//! address pill) and the status line are painted by hand (double buffered, eased hover, click flash); the file list is the
//! native list themed dark with taller rows. Its metrics follow the window DPI.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::{cell::Cell, collections::HashMap, path::Path};
use windows_sys::Win32::{Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*}, System::{LibraryLoader::{GetProcAddress, LoadLibraryW}, SystemInformation::GetTickCount64}, UI::{HiDpi::GetSystemMetricsForDpi, Input::KeyboardAndMouse::{GetFocus, TRACKMOUSEEVENT, TME_LEAVE, TrackMouseEvent}}};

// The colours come from the WinRust style the topbar gear picks (normal, terminal, dock, tiling): the same palette as the bar.
pub use winrust_common::style::{pal, ui_face};
use winrust_common::{lang, Lang, t, tf};
// sunk surfaces: darker than the window on the dark styles, white on the light one
// a background the user picked is used as is: darkened, a white one turned grey (#355)
fn own_bg() -> bool { winrust_common::style::custom_colors().is_some_and(|c| c[0] != u32::MAX) }
pub fn listbg() -> u32 { if own_bg() { pal().bg } else if winrust_common::style::style().light() { winrust_common::style::card() } else { mix(pal().bg, 0, 0.22) } }
pub fn pill() -> u32 { if own_bg() { mix(pal().bg, pal().text, 0.06) } else if winrust_common::style::style().light() { mix(pal().bg, pal().text, 0.06) } else { mix(pal().bg, 0, 0.35) } }
pub fn off() -> u32 { mix(pal().dim, pal().bg, 0.45) }

pub const CHROME_H: i32 = 88;
pub const STATUS_H: i32 = 26;
pub const WM_UI: u32 = WM_APP + 4; // chrome -> window: wp = action (see Hit), lp = tab index
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported under the enabled features

// what the pointer is over / what a click does
const NONE: i32 = -1;
const BACK: i32 = 1;
const FWD: i32 = 2;
const UP: i32 = 3;
const RELOAD: i32 = 4;
const SEARCH: i32 = 5;
const VIEW: i32 = 6;
const PLUS: i32 = 7;
const MORE: i32 = 8; // the folder menu
const CMD: i32 = 10; // + 0..5: cut, copy, paste, rename, delete (Windows 11 command buttons)
const CMD_GLYPHS: [&str; 5] = ["\u{E8C6}", "\u{E8C8}", "\u{E77F}", "\u{E8AC}", "\u{E74D}"];
const CAP_MIN: i32 = 20; // the window's own minimize / maximize / close, at the right end of the tab row
const CAP_MAX: i32 = 21;
const CAP_X: i32 = 22;
const CAP_W: i32 = 46; // one of them, Windows 11's size
const CAP_H: i32 = 32;
const TAB_ROW: i32 = 40; // the tab row is the title bar: its free part moves the window
const EDGE: i32 = 6; // the strip along the top edge that resizes it
const TAB: i32 = 100; // + index
const CLOSE: i32 = 200; // + index
const CRUMB: i32 = 400; // + index: a part of the path in the address pill

thread_local! {
    static CRUMBS: RefCell<Vec<(RECT, PathBuf)>> = const { RefCell::new(Vec::new()) }; // where each path part was painted
    static SEARCHING: RefCell<Option<String>> = const { RefCell::new(None) }; // the list shows hits for this query
}

/// The list shows search hits for `q` (None: a folder again); the pill says so instead of showing the path.
pub fn set_search(q: Option<String>) { SEARCHING.set(q); }
pub fn searching() -> bool { SEARCHING.with_borrow(|query| query.is_some()) }

thread_local! { static ASKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
/// The address box is taking a search (Ctrl+F, the magnifier button): what is typed is a query, not a path.
pub fn set_asking(on: bool) { ASKING.set(on); }
pub fn asking() -> bool { ASKING.get() }

/// Folder of the path part `i` of the address pill.
pub fn crumb_path(i: usize) -> Option<PathBuf> { CRUMBS.with_borrow(|c| c.get(i).map(|x| x.1.clone())) }

fn crumb_at(x: i32, y: i32) -> Option<usize> { CRUMBS.with_borrow(|c| c.iter().position(|(r, _)| inside(r, x, y))) }

/// Path parts with the folder each one opens: C:\Users\me -> [("C:", C:\), ("Users", C:\Users), ("me", C:\Users\me)].
fn crumbs_of(dir: &Path) -> Vec<(String, PathBuf)> {
    if this_pc(dir) { return vec![(pc_label().into(), dir.to_path_buf())]; }
    // network paths start at Network: Network > \\server > share > folders
    let net = (crate::network::label().to_string(), PathBuf::from(crate::network::NETWORK));
    if crate::network::is_network(dir) { return vec![net]; }
    if let Some(server) = crate::network::unc_server(dir) { return vec![net, (format!(r"\\{server}"), dir.to_path_buf())]; }
    let mut acc = PathBuf::new();
    let mut v: Vec<(String, PathBuf)> = dir.components().filter_map(|c| {
        acc.push(c.as_os_str());
        match c {
            std::path::Component::RootDir => None, // folded into the drive part
            std::path::Component::Prefix(p) => { acc.push("\\"); Some((p.as_os_str().to_string_lossy().into_owned(), acc.clone())) }
            _ => Some((c.as_os_str().to_string_lossy().into_owned(), acc.clone())),
        }
    }).collect();
    if let Some(std::path::Component::Prefix(p)) = dir.components().next()
        && let std::path::Prefix::UNC(server, share) = p.kind()
        && !crate::network::is_wsl(&server.to_string_lossy()) // a Linux distribution is not on the network
        && let Some(first) = v.first_mut()
    {
        let server = format!(r"\\{}", server.to_string_lossy());
        first.0 = share.to_string_lossy().into_owned();
        v.splice(0..0, [net, (server.clone(), PathBuf::from(server))]);
    }
    v
}

thread_local! {
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static HV: RefCell<HashMap<i32, (f32, u64)>> = RefCell::new(HashMap::new()); // eased hover per element: (0..1, last update)
    static BUSY: Cell<bool> = const { Cell::new(false) }; // something is still easing: paint another frame
    static HOT: Cell<i32> = const { Cell::new(NONE) };
    static PRESS: Cell<(i32, u64)> = const { Cell::new((i32::MIN, 0)) };
    static BRUSH: Cell<isize> = const { Cell::new(0) }; // address box background
    static TABIND: Cell<Option<(usize, f32, bool)>> = const { Cell::new(None) }; // the active tab's underline: (tab, middle x, still sliding)
    static TABTICK: Cell<Option<u64>> = const { Cell::new(None) }; // its last frame while it slides
}

pub fn init_scale() {
    unsafe {
        let dc = GetDC(ptr::null_mut());
        set_dpi(GetDeviceCaps(dc, LOGPIXELSX as i32) as u32);
        ReleaseDC(ptr::null_mut(), dc);
    }
}

pub fn set_dpi(dpi: u32) {
    if dpi != 0 { SCALE.set(dpi as f32 / 96.0); }
}

pub fn sc(v: i32) -> i32 { (v as f32 * SCALE.get()).round() as i32 }

fn now() -> u64 { unsafe { GetTickCount64() } }

fn ease(t: f32) -> f32 { t * t * (3.0 - 2.0 * t) }

pub(crate) fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        (x + (y - x) * t) as u32
    };
    ch(0) | ch(8) << 8 | ch(16) << 16
}

/// Eased 0..1 hover value of one element; keeps the painter running while it moves.
fn hv(key: i32, on: bool) -> f32 {
    let t = now();
    let target = if on { 1.0 } else { 0.0 };
    let v = HV.with_borrow_mut(|m| {
        let e = m.entry(key).or_insert((0.0, t));
        let dt = t.saturating_sub(e.1).min(50) as f32;
        e.1 = t;
        e.0 = if e.0 < target { (e.0 + dt / 120.0).min(target) } else { (e.0 - dt / 200.0).max(target) };
        e.0
    });
    if v != target { BUSY.set(true); }
    ease(v)
}

/// 1.0 right after a click, easing to 0 over 320 ms.
fn press_t(key: i32) -> f32 {
    let (k, t0) = PRESS.get();
    let t = now().saturating_sub(t0) as f32 / 320.0;
    if k != key || t >= 1.0 { return 0.0; }
    BUSY.set(true);
    (1.0 - t) * (1.0 - t)
}

pub fn font(px: i32, weight: i32, face: &str) -> isize {
    unsafe { CreateFontW(-sc(px), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr()) as isize }
}

// ---------- window frame ----------

/// Dark title bar in the bar's colours, rounded corners.
pub fn dark_title(h: HWND) {
    unsafe {
        let set = |attr: u32, v: i32| { DwmSetWindowAttribute(h, attr, &v as *const _ as _, 4); };
        set(20, !winrust_common::style::style().light() as i32); // immersive dark mode, except on the light style
        set(33, if winrust_common::style::style().square() { 1 } else { 2 }); // round corners, square in the terminal and tiling styles
        set(35, pal().bg as i32); // caption
        set(36, pal().text as i32); // caption text
        set(34, pal().line as i32); // border
    }
}

/// Dark context menus / scrollbars for the whole process (uxtheme's unnamed exports 135 and 136). Missing = stays light.
pub fn dark_mode() {
    unsafe {
        let m = LoadLibraryW(w("uxtheme.dll").as_ptr());
        if m.is_null() { return; }
        if let Some(f) = GetProcAddress(m, 135usize as *const u8) { std::mem::transmute::<_, extern "system" fn(i32) -> i32>(f)(if winrust_common::style::style().light() { 3 } else { 2 }); } // SetPreferredAppMode: ForceLight on the light style, else ForceDark (#547)
        if let Some(f) = GetProcAddress(m, 136usize as *const u8) { std::mem::transmute::<_, extern "system" fn()>(f)(); } // FlushMenuThemes
    }
}

/// The WinRust style changed (the topbar's broadcast): the lists take the new colours and font, everything repaints.
pub unsafe fn restyle(h: HWND) {
    unsafe extern "system" fn each(c: HWND, _: LPARAM) -> i32 {
        let mut cls = [0u16; 32];
        let n = GetClassNameW(c, cls.as_mut_ptr(), 32).max(0) as usize;
        if String::from_utf16_lossy(&cls[..n]) == "SysListView32" {
            style_list(c);
        }
        1
    }
    let old_brush = BRUSH.replace(0);
    if old_brush != 0 { DeleteObject(old_brush as HGDIOBJ); }
    let (a, b) = FONTS.replace((0, 0)); // keep old fonts alive until the controls switch to their replacements
    let (list, edit) = ST.with_borrow(|s| (s.list, s.edit));
    if list.is_null() { EnumChildWindows(h, Some(each), 0); } // Recycle Bin owns its controls
    else { style_browser_list(list, edit); }
    for f in [a, b].into_iter().filter(|&f| f != 0) {
        DeleteObject(f as HGDIOBJ);
    }
    dark_title(h);
    dark_mode();
    // the window class was registered with the old background brush (shows while a pane resizes)
    let old = SetClassLongPtrW(h, GCLP_HBRBACKGROUND, CreateSolidBrush(pal().bg) as isize);
    DeleteObject(old as HGDIOBJ);
    RedrawWindow(h, ptr::null(), ptr::null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME);
}

/// Dark list: themed scrollbars and header, own colours and font, taller rows.
pub fn style_list(list: HWND) {
    style_list_with_font(list, font(14, 400, ui_face()));
}

pub fn style_browser_list(list: HWND, edit: HWND) {
    let (body, _) = list_fonts();
    style_list_with_font(list, body);
    unsafe { SendMessageW(edit, WM_SETFONT, body as usize, 1); }
}

fn style_list_with_font(list: HWND, body: isize) {
    unsafe {
        let light = winrust_common::style::style().light(); // the dark scrollbar theme on a light list was #547
        SetWindowTheme(list, w(if light { "Explorer" } else { "DarkMode_Explorer" }).as_ptr(), ptr::null());
        let hdr = SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND;
        SetWindowTheme(hdr, w(if light { "ItemsView" } else { "DarkMode_ItemsView" }).as_ptr(), ptr::null());
        for (m, c) in [(LVM_SETBKCOLOR, listbg()), (LVM_SETTEXTBKCOLOR, listbg()), (LVM_SETTEXTCOLOR, pal().text)] { SendMessageW(list, m, 0, c as isize); }
        SendMessageW(list, WM_SETFONT, body as usize, 1);
        row_height(list, SendMessageW(list, LVM_GETVIEW, 0, 0) == LV_VIEW_DETAILS as isize);
        SetWindowSubclass(list, Some(list_sub), 1, 0); // paints the column header (the theme alone leaves it dim)
        crate::listbar::attach(list); // its scrollbars in the palette, not the theme's black
    }
}

pub const ROW_H: i32 = 36;

/// Details rows get ROW_H tall through an empty 1 px wide state image list (a row is as tall as its tallest image).
/// Off for the thumbnail view, where a state image would take room next to every thumbnail.
pub fn row_height(list: HWND, on: bool) {
    unsafe {
        let il = if on { ImageList_Create(1, sc(ROW_H), ILC_COLOR32, 1, 1) as isize } else { 0 };
        let old = SendMessageW(list, LVM_SETIMAGELIST, LVSIL_STATE as usize, il);
        if old != 0 { ImageList_Destroy(old as _); }
    }
}

thread_local! {
    static ROWHOT: Cell<isize> = const { Cell::new(-1) }; // list row under the pointer
    static FONTS: Cell<(isize, isize)> = const { Cell::new((0, 0)) }; // (name, details) fonts of the list rows
    static EDIT_ROW: Cell<isize> = const { Cell::new(-1) }; // row currently being renamed inline
    static EDIT_RECT: Cell<RECT> = const { Cell::new(RECT { left: 0, top: 0, right: 0, bottom: 0 }) }; // clamped rect for the rename EDIT control
}

// ---------- motion in the file list: rows cascade in, hover and selection glide, the wheel scrolls smoothly ----------
// Each runs on a timer of the list that stops as soon as nothing moves: no frame is painted while the list is still.

thread_local! {
    static ROWFX: RefCell<HashMap<usize, (f32, f32, u64)>> = RefCell::new(HashMap::new()); // per row: hover 0..1, selection 0..1, last update
    static ENTER: Cell<Option<(u64, u64)>> = const { Cell::new(None) }; // a listing coming in: (ms of it shown so far, time of the last frame)
    static LIST_BUSY: Cell<bool> = const { Cell::new(false) }; // something in the list still moves: paint another frame
    static FITTING: Cell<bool> = const { Cell::new(false) }; // fit_columns is resizing the list: its own WM_SIZE must not fit again
    static WHEEL: Cell<(i32, i32, bool)> = const { Cell::new((0, 0, false)) }; // the wheel: delta not yet a unit, units still to scroll, units are rows (else px)
    static RING_T: Cell<u64> = const { Cell::new(0) }; // when the busy ring of an empty list started (0: none shown)
}
const FX_TIMER: usize = 0x5246; // our timers on the list, far from the ids the list uses itself
const WHEEL_TIMER: usize = 0x5257;
const ICON_LINE: i32 = 40; // a wheel "line" in the thumbnail view, px

/// A new listing is in the list: its rows cascade in, and none keeps the hover or selection glide of the one before.
pub fn list_enter() {
    ROWFX.with_borrow_mut(|m| m.clear());
    ENTER.set(Some((0, 0)));
    let (_, _, rows) = WHEEL.get();
    WHEEL.set((0, 0, rows)); // the old folder's scroll does not carry over
}

/// Advances the cascade by the time since the last frame.
fn enter_frame() {
    let Some((shown, last)) = ENTER.get() else { return };
    let t = now();
    let gap = t.saturating_sub(last);
    // a slow frame (a big folder's icons) counts as 34 ms, so the rows still come in visibly; a list that was not painted
    // for a second (a minimized window) just shows them
    let shown = if last == 0 { 0 } else if gap > 1000 { u64::MAX / 2 } else { shown + gap.min(34) };
    if anim::entered(shown) { ENTER.set(None); } else { ENTER.set(Some((shown, t))); LIST_BUSY.set(true); }
}

/// How far row `k` of those in sight has come in: 1 = in place (also when no listing is coming in).
fn entering(k: usize) -> f32 { ENTER.get().map_or(1.0, |(shown, _)| anim::enter(shown, k)) }

/// The eased hover and selection of row `i` now: they glide towards `hot` / `sel`. A row seen for the first time starts
/// with its selection as it is, so scrolling to selected rows does not fade them in.
fn row_fx(i: usize, hot: bool, sel: bool) -> (f32, f32) {
    let t = now();
    let (h, s, moving) = ROWFX.with_borrow_mut(|m| {
        let e = m.entry(i).or_insert((0.0, if sel { 1.0 } else { 0.0 }, t));
        let rest = (e.0 == 0.0 || e.0 == 1.0) && (e.1 == 0.0 || e.1 == 1.0);
        let dt = if rest { 16 } else { t.saturating_sub(e.2) }; // a row at rest starts with one frame, not the pause before it
        e.2 = t;
        e.0 = anim::approach(e.0, hot, dt, 90.0, 240.0);
        e.1 = anim::approach(e.1, sel, dt, 120.0, 160.0);
        (e.0, e.1, e.0 != f32::from(u8::from(hot)) || e.1 != f32::from(u8::from(sel)))
    });
    if moving { LIST_BUSY.set(true); }
    (anim::ease(h), anim::ease(s))
}

/// Keeps the glide table to the rows in sight once it has grown: a long scroll paints many rows. A row scrolled away
/// mid-glide is forgotten: it shows as it is when it comes back.
unsafe fn prune_fx(list: HWND) {
    if ROWFX.with_borrow(|m| m.len()) <= 160 { return; }
    let top = SendMessageW(list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
    let page = SendMessageW(list, LVM_GETCOUNTPERPAGE, 0, 0).max(0) as usize + 2;
    ROWFX.with_borrow_mut(|m| m.retain(|&i, _| (top..top + page).contains(&i)));
}

/// A frame of the list's motion: the whole list while rows come in or the ring turns, else just the rows that glide.
unsafe fn fx_tick(list: HWND) {
    if ENTER.get().is_some() || RING_T.get() != 0 { InvalidateRect(list, ptr::null(), 0); return; }
    let moving: Vec<usize> = ROWFX.with_borrow(|m| m.iter().filter(|(_, e)| (e.0 > 0.0 && e.0 < 1.0) || (e.1 > 0.0 && e.1 < 1.0)).map(|(&i, _)| i).collect());
    for i in moving { redraw_row(list, i as isize); }
}

/// The mouse wheel over the list: instead of jumping three rows it glides there over a few frames, and a fast spin slows
/// down at the end. In the details view the list only scrolls by whole rows, so the glide is a row a frame or more; the
/// thumbnail view scrolls by the pixel. Ctrl / Shift + wheel, "a page a notch" and a list with a name box open keep the
/// list's own scrolling (false).
unsafe fn wheel_glide(list: HWND, wp: WPARAM) -> bool {
    if wp & 0x000C != 0 { return false; } // MK_SHIFT | MK_CONTROL
    if SendMessageW(list, LVM_GETEDITCONTROL, 0, 0) != 0 { return false; }
    let mut lines = 3u32;
    SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &mut lines as *mut u32 as _, 0);
    if lines == 0 || lines == u32::MAX { return false; } // off, or WHEEL_PAGESCROLL
    let rows = SendMessageW(list, LVM_GETVIEW, 0, 0) == LV_VIEW_DETAILS as isize;
    let per_notch = lines.min(100) as i32 * if rows { 1 } else { sc(ICON_LINE) };
    let (rest, left, was_rows) = WHEEL.get();
    let left = if was_rows == rows { left } else { 0 };
    let (units, rest) = anim::wheel(rest, i32::from((wp >> 16) as u16 as i16), per_notch);
    // turned the other way: the rest of the old glide is dropped
    let left = if units != 0 && left != 0 && units.signum() != left.signum() { units } else { left + units };
    WHEEL.set((rest, left, rows));
    if left != 0 {
        SetTimer(list, WHEEL_TIMER, 15, None);
        wheel_tick(list); // the first step at once: the wheel answers without a frame's delay
    }
    true
}

/// The list's vertical scroll position (rows in the details view, px in the thumbnail view).
unsafe fn scroll_pos(list: HWND) -> i32 {
    let mut si = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_POS, ..std::mem::zeroed() };
    GetScrollInfo(list, SB_VERT, &mut si);
    si.nPos
}

/// One frame of the wheel's glide.
unsafe fn wheel_tick(list: HWND) {
    let (rest, left, rows) = WHEEL.get();
    let now_rows = SendMessageW(list, LVM_GETVIEW, 0, 0) == LV_VIEW_DETAILS as isize;
    if left == 0 || now_rows != rows { wheel_stop(list); return; }
    let step = anim::glide_step(left, if rows { 3 } else { 5 });
    let px = if rows {
        let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
        let top = SendMessageW(list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
        let h = if SendMessageW(list, LVM_GETITEMRECT, top, &mut r as *mut _ as isize) != 0 { r.bottom - r.top } else { sc(ROW_H) };
        step * h.max(1)
    } else { step };
    let before = scroll_pos(list);
    SendMessageW(list, LVM_SCROLL, 0, px as isize);
    let left = if scroll_pos(list) != before { left - step } else { 0 }; // at the top or the bottom: the rest is dropped
    WHEEL.set((rest, left, rows));
    if left == 0 { KillTimer(list, WHEEL_TIMER); }
    rehover(list);
}

/// Something else scrolls or the user acts: the wheel's glide stops where it is.
pub(crate) unsafe fn wheel_stop(list: HWND) {
    let (_, left, rows) = WHEEL.get();
    if left != 0 { KillTimer(list, WHEEL_TIMER); }
    WHEEL.set((0, 0, rows));
}

/// The rows moved under a pointer that did not: the hover follows to the row now under it.
unsafe fn rehover(list: HWND) {
    let mut at = POINT { x: 0, y: 0 };
    GetCursorPos(&mut at);
    ScreenToClient(list, &mut at);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    if !inside(&cr, at.x, at.y) { return; }
    let mut ht: LVHITTESTINFO = std::mem::zeroed();
    ht.pt = at;
    let i = SendMessageW(list, LVM_HITTEST, 0, &mut ht as *mut _ as isize);
    let old = ROWHOT.replace(i);
    if old != i {
        redraw_row(list, old);
        redraw_row(list, i);
    }
}

/// The list has no rows: a round badge with the folder (the magnifier after a search), what that means and a hint under
/// it; while the network is still being asked, a turning ring instead of the badge's glyph. It comes in like the rows.
unsafe fn paint_empty(dc: HDC, cr: &RECT) {
    let k = entering(0);
    let fade = |c: u32| mix(listbg(), c, k);
    let dy = ((1.0 - k) * sc(12) as f32).round() as i32;
    let dir = ST.with(|c| c.try_borrow().map(|s| s.dir.clone()).unwrap_or_default());
    let search = searching();
    let net = !search && crate::network::is_net_view(&dir);
    let loading = net && crate::network::loading(&dir);
    let d = sc(76);
    let (cx, cy) = (cr.right / 2, (cr.bottom * 2 / 5).max(d / 2 + sc(12)) + dy);
    let badge = rc(cx - d / 2, cy - d / 2, cx + d / 2, cy + d / 2);
    fill(dc, badge, fade(mix(listbg(), pal().accent, 0.12)), d);
    SetBkMode(dc, TRANSPARENT as i32);
    if loading {
        let t = now();
        if RING_T.get() == 0 { RING_T.set(t); }
        let (start, sweep) = anim::ring(t - RING_T.get());
        ring(dc, cx, cy, sc(18), sc(3) as f32, fade(pal().accent), start, sweep);
        LIST_BUSY.set(true);
    } else {
        RING_T.set(0);
        let f = font(32, 400, winrust_common::style::icon_face()) as HFONT;
        let of = SelectObject(dc, f);
        text(dc, if search { "\u{E721}" } else { "\u{E8B7}" }, badge, fade(mix(pal().dim, pal().accent, 0.7)), DT_CENTER);
        SelectObject(dc, of);
        DeleteObject(f);
    }
    let status = if net { crate::network::status(&dir) } else { None };
    let (title, hint) = if loading {
        (status.unwrap_or_default(), t!("Это может занять несколько секунд", "This can take a few seconds", ja: "数秒かかることがあります", pt: "Isso pode levar alguns segundos", zh: "这可能需要几秒钟", es: "Esto puede tardar unos segundos", de: "Das kann einige Sekunden dauern", fr: "Cela peut prendre quelques secondes", tr: "Bu birkaç saniye sürebilir", tw: "這可能需要幾秒鐘", ko: "몇 초 정도 걸릴 수 있습니다").to_string())
    } else if search {
        (t!("Ничего не найдено", "Nothing found", ja: "何も見つかりません", pt: "Nada encontrado", zh: "未找到任何内容", es: "No se encontró nada", de: "Nichts gefunden", fr: "Aucun résultat", tr: "Bir şey bulunamadı", tw: "找不到任何項目", ko: "검색 결과가 없습니다").to_string(),
            t!("Проверьте написание или поищите в другой папке", "Check the spelling or search another folder", ja: "綴りを確認するか、別のフォルダーで検索してください", pt: "Verifique a ortografia ou pesquise em outra pasta", zh: "请检查拼写或在其他文件夹中搜索", es: "Revisa la ortografía o busca en otra carpeta", de: "Schreibweise prüfen oder in einem anderen Ordner suchen", fr: "Vérifiez l’orthographe ou cherchez dans un autre dossier", tr: "Yazımı denetleyin veya başka bir klasörde arayın", tw: "請檢查拼字或在其他資料夾中搜尋", ko: "철자를 확인하거나 다른 폴더에서 검색하세요").to_string())
    } else {
        (t!("Эта папка пуста", "This folder is empty", ja: "このフォルダーは空です", pt: "Esta pasta está vazia", zh: "此文件夹为空", es: "Esta carpeta está vacía", de: "Dieser Ordner ist leer", fr: "Ce dossier est vide", tr: "Bu klasör boş", tw: "此資料夾是空的", ko: "이 폴더는 비어 있습니다").to_string(),
            status.unwrap_or_else(|| t!("Перетащите сюда файлы или нажмите Ctrl+Shift+N, чтобы создать папку", "Drag files here, or press Ctrl+Shift+N for a new folder", ja: "ここにファイルをドラッグするか、Ctrl+Shift+N で新しいフォルダーを作成します", pt: "Arraste arquivos para cá ou pressione Ctrl+Shift+N para criar uma pasta", zh: "将文件拖到此处，或按 Ctrl+Shift+N 新建文件夹", es: "Arrastra archivos aquí o pulsa Ctrl+Shift+N para crear una carpeta", de: "Dateien hierher ziehen oder Strg+Umschalt+N für einen neuen Ordner drücken", fr: "Glissez des fichiers ici ou appuyez sur Ctrl+Maj+N pour créer un dossier", tr: "Dosyaları buraya sürükleyin veya yeni klasör için Ctrl+Shift+N tuşlarına basın", tw: "將檔案拖曳到這裡，或按 Ctrl+Shift+N 建立新資料夾", ko: "파일을 여기로 끌어 오거나 Ctrl+Shift+N을 눌러 새 폴더를 만드세요").to_string()))
    };
    let (f_title, f_hint) = (font(15, 600, ui_face()) as HFONT, font(13, 400, ui_face()) as HFONT);
    let of = SelectObject(dc, f_title);
    text(dc, &title, rc(sc(24), badge.bottom + sc(14), cr.right - sc(24), badge.bottom + sc(38)), fade(pal().text), DT_CENTER);
    SelectObject(dc, f_hint);
    text(dc, &hint, rc(sc(24), badge.bottom + sc(40), cr.right - sc(24), badge.bottom + sc(62)), fade(pal().dim), DT_CENTER);
    SelectObject(dc, of);
    DeleteObject(f_title);
    DeleteObject(f_hint);
}

/// UTF-16 code-unit length of the stem to pre-select on rename (keeps file extensions unselected).
pub(crate) fn stem_utf16_len(name: &str, is_dir: bool) -> usize {
    if is_dir { return name.encode_utf16().count(); }
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[..dot].encode_utf16().count(),
        _ => name.encode_utf16().count(),
    }
}

/// Aligns and styles the native SysListView32 rename EDIT control to match list_draw's custom row layout.
pub unsafe fn begin_rename(list: HWND, edit: HWND, item: usize, is_dir: bool, name: &str) {
    PostMessageW(edit, EM_SETSEL, 0, stem_utf16_len(name, is_dir) as isize);
    let (drives, thumbs) = ST.with(|c| c.try_borrow().map_or((false, true), |s| (this_pc(&s.dir) && !searching(), s.thumbs)));
    if thumbs && !drives { return; }
    let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
    if SendMessageW(list, LVM_GETITEMRECT, item, &mut r as *mut _ as isize) == 0 { return; }
    let cw0 = SendMessageW(list, LVM_GETCOLUMNWIDTH, 0, 0) as i32;
    let himl = SendMessageW(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0);
    let (mut iw, mut ih) = (0, 0);
    ImageList_GetIconSize(himl as _, &mut iw, &mut ih);
    let left = r.left + sc(16) + iw + sc(12);
    let right = (r.left + cw0 - sc(12)).max(left + sc(48));
    let eh = sc(20).min((r.bottom - r.top - sc(8)).max(sc(16)));
    let top = (r.top + r.bottom - eh) / 2;
    let er = rc(left, top, right, top + eh);
    EDIT_ROW.set(item as isize);
    EDIT_RECT.set(er);
    SendMessageW(edit, WM_SETFONT, list_fonts().0 as usize, 1);
    let style = GetWindowLongPtrW(edit, GWL_STYLE);
    SetWindowLongPtrW(edit, GWL_STYLE, style & !(WS_BORDER as isize));
    SetWindowPos(edit, ptr::null_mut(), er.left, er.top, er.right - er.left, er.bottom - er.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    redraw_row(list, item as isize);
}

/// Prevents SysListView32 from shrinking or shifting the rename EDIT control while typing.
pub unsafe fn clamp_rename_pos(lp: LPARAM) {
    if EDIT_ROW.get() < 0 { return; }
    let wp = &mut *(lp as *mut WINDOWPOS);
    if (wp.flags & SWP_HIDEWINDOW) != 0 { return; }
    let r = EDIT_RECT.get();
    wp.x = r.left;
    wp.y = r.top;
    wp.cx = r.right - r.left;
    wp.cy = r.bottom - r.top;
}

/// Clears inline rename state and repaints the row when editing ends or cancels.
pub unsafe fn end_rename(list: HWND) {
    let prev = EDIT_ROW.replace(-1);
    if prev >= 0 { redraw_row(list, prev); }
}

fn list_fonts() -> (isize, isize) {
    if FONTS.get().0 == 0 { FONTS.set((font(14, 400, ui_face()), font(13, 400, ui_face()))); }
    FONTS.get()
}

/// "Today, 09:48" / "Yesterday, 21:50" for recent files, the plain date otherwise.
pub(crate) fn friendly_date(ft: u64) -> String {
    let s = date_text(ft);
    let mut now: windows_sys::Win32::Foundation::FILETIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut now) };
    let now = (now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64;
    let (today, yest) = (date_text(now), date_text(now.saturating_sub(864_000_000_000))); // 24 h in 100 ns ticks
    match s.get(..10) {
        Some(d) if s.len() >= 16 && today.get(..10) == Some(d) => tf!("Сегодня, {}", "Today, {}", ja: "今日 {}", pt: "Hoje, {}", zh: "今天 {}", es: "Hoy, {}", de: "Heute, {}", fr: "Aujourd’hui, {}", tr: "Bugün, {}", tw: "今天 {}", &s[11..]),
        Some(d) if s.len() >= 16 && yest.get(..10) == Some(d) => tf!("Вчера, {}", "Yesterday, {}", ja: "昨日 {}", pt: "Ontem, {}", zh: "昨天 {}", es: "Ayer, {}", de: "Gestern, {}", fr: "Hier, {}", tr: "Dün, {}", tw: "昨天 {}", &s[11..]),
        _ => s,
    }
}

/// "3 items" with the right plural: the status line counts rows and the selection.
fn items_text(k: usize) -> String {
    match lang!() {
        Lang::Ru => match (k % 10, k % 100) {
            (1, x) if x != 11 => format!("{k} объект"),
            (2..=4, x) if !(12..=14).contains(&x) => format!("{k} объекта"),
            _ => format!("{k} объектов"),
        },
        Lang::Ja => format!("{k} 個の項目"),
        Lang::Pt => format!("{k} ite{}", if k == 1 { "m" } else { "ns" }),
        Lang::Zh => format!("{k} 个项目"),
        Lang::ZhTw => format!("{k} 個項目"),
        Lang::Tr => format!("{k} öğe"),
        Lang::Ko => format!("{k}개 항목"),
        Lang::Fr => format!("{k} élément{}", if k == 1 { "" } else { "s" }),
        Lang::De => format!("{k} Element{}", if k == 1 { "" } else { "e" }),
        Lang::Es => format!("{k} elemento{}", if k == 1 { "" } else { "s" }),
        Lang::En | Lang::Cs => format!("{k} item{}", if k == 1 { "" } else { "s" }),
    }
}

/// The details rows, painted by hand (NM_CUSTOMDRAW of the list): a rounded accent pill with a marker for the selection,
/// a soft one under the pointer, the name bright and the rest dimmed. The thumbnail view keeps the list's own drawing.
pub unsafe fn list_draw(lp: LPARAM) -> LRESULT {
    let cd = &*(lp as *const NMLVCUSTOMDRAW);
    let list = cd.nmcd.hdr.hwndFrom;
    let (drives, thumbs) = ST.with(|c| c.try_borrow().map_or((false, true), |s| (this_pc(&s.dir) && !searching(), s.thumbs)));
    if thumbs && !drives {
        if cd.nmcd.dwDrawStage == CDDS_PREPAINT { ENTER.set(None); } // the thumbnail view keeps the list's own drawing, unanimated
        return CDRF_DODEFAULT as isize;
    }
    let dc = cd.nmcd.hdc;
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    match cd.nmcd.dwDrawStage {
        CDDS_PREPAINT => {
            LIST_BUSY.set(false);
            enter_frame();
            prune_fx(list);
            (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize
        }
        CDDS_POSTPAINT => {
            // an empty folder says so instead of showing a blank list
            let count = SendMessageW(list, LVM_GETITEMCOUNT, 0, 0);
            if count == 0 { paint_empty(dc, &cr); } else {
                RING_T.set(0);
                // below the last row the list draws its own background with column lines: cover it with ours
                let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
                if SendMessageW(list, LVM_GETITEMRECT, (count - 1) as usize, &mut r as *mut _ as isize) != 0 && r.bottom < cr.bottom {
                    let b = CreateSolidBrush(listbg());
                    FillRect(dc, &rc(0, r.bottom.max(0), cr.right, cr.bottom), b);
                    DeleteObject(b);
                }
            }
            if LIST_BUSY.get() { SetTimer(list, FX_TIMER, 16, None); } // the tick stops itself; a frame that still moves starts it again
            CDRF_DODEFAULT as isize
        }
        CDDS_ITEMPREPAINT => {
            let i = cd.nmcd.dwItemSpec;
            let row = ST.with(|c| {
                let mut st = c.try_borrow_mut().ok()?;
                let State { dir, rows, .. } = &mut *st;
                let r = rows.get_mut(i)?;
                if r.icon < 0 && !r.hdr { r.icon = icon_of(&dir.join(&r.name), r.dir); }
                Some((r.name.clone(), r.dir, r.time, r.size, r.icon, r.hdr))
            });
            let Some((name, is_dir, time, size, icon, hdr)) = row else { return CDRF_DODEFAULT as isize };
            let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
            SendMessageW(list, LVM_GETITEMRECT, i, &mut r as *mut _ as isize);
            let row_r = rc(0, r.top, cr.right, r.bottom);
            let b = CreateSolidBrush(listbg());
            FillRect(dc, &row_r, b);
            DeleteObject(b);
            // a new listing: each row in sight fades in and rises into place a little after the one above it
            let first = SendMessageW(list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
            let k = entering(i.saturating_sub(first));
            let fade = |c: u32| mix(listbg(), c, k);
            let dy = ((1.0 - k) * sc(8) as f32).round() as i32; // text rects start 2 * dy lower: their middle moves by dy
            if hdr {
                // a date heading: only its name, in the accent colour, never highlighted
                let x0 = r.left;
                SetBkMode(dc, TRANSPARENT as i32);
                let of = SelectObject(dc, list_fonts().0 as HFONT);
                text(dc, &name[1..], rc(x0 + sc(16), r.top + sc(8) + dy, cr.right, r.bottom), fade(pal().accent), DT_LEFT);
                fill(dc, rc(sc(16), r.bottom - 1, cr.right - sc(16), r.bottom), fade(pal().line), 0);
                SelectObject(dc, of);
                return CDRF_SKIPDEFAULT as isize;
            }
            let sel = SendMessageW(list, LVM_GETITEMSTATE, i, (LVIS_SELECTED | LVIS_DROPHILITED) as isize) as u32 & (LVIS_SELECTED | LVIS_DROPHILITED) != 0; // or a drag is over it
            let hot = ROWHOT.get() == i as isize;
            let focus = GetFocus() == list;
            let pill = rc(sc(6), r.top + sc(2), cr.right - sc(6), r.bottom - sc(2));
            // hover and selection glide in and out: the soft hover pill, the accent one of the selection over it
            let (hv, sv) = row_fx(i, hot, sel);
            let chosen = if focus { mix(listbg(), pal().accent, 0.20 + 0.06 * hv) } else { mix(listbg(), pal().text, 0.10) };
            let bg = fade(mix(mix(listbg(), pal().text, 0.055 * hv), chosen, sv));
            if bg != listbg() { fill(dc, pill, bg, sc(10)); }
            if sv > 0.01 {
                // the selection marker grows from the middle of the row
                let full = (pill.bottom - pill.top - 2 * sc(8)).max(sc(2));
                let len = ((full as f32 * sv).round() as i32).max(sc(2));
                let mid = (pill.top + pill.bottom) / 2;
                fill(dc, rc(pill.left, mid - len / 2, pill.left + sc(3), mid - len / 2 + len), fade(mix(bg, if focus { pal().accent } else { pal().dim }, sv)), sc(3));
            }
            // columns from the header widths (left of the row = minus the horizontal scroll)
            let cw: Vec<i32> = (0..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).collect();
            let x: Vec<i32> = (0..4).map(|k| r.left + cw[..k].iter().sum::<i32>()).collect();
            let himl = SendMessageW(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0);
            let (mut iw, mut ih) = (0, 0);
            ImageList_GetIconSize(himl as _, &mut iw, &mut ih);
            if icon >= 0 && k > 0.15 {
                // coming in: the icon shows through the list's colour, three quarters, then half of it, then whole
                let blend = if k < 0.45 { ILD_BLEND50 } else if k < 0.8 { ILD_BLEND25 } else { 0 };
                ImageList_DrawEx(himl as _, icon, dc, x[0] + sc(16), (r.top + r.bottom - ih) / 2 + dy, 0, 0, CLR_NONE as u32, listbg(), ILD_TRANSPARENT | blend);
            }
            let (f_name, f_det) = list_fonts();
            SetBkMode(dc, TRANSPARENT as i32);
            let of = SelectObject(dc, f_name as HFONT);
            let p = Path::new(&name);
            let hit_of_search = p.is_absolute(); // search hits are absolute paths: show the name, and where it lies in the type column
            let shown = if drives { drive_text(&name, 0) } else if hit_of_search { p.file_name().map_or(name.clone(), |n| n.to_string_lossy().into_owned()) } else { name.clone() };
            if EDIT_ROW.get() == i as isize {
                let er = EDIT_RECT.get();
                let frame = rc(er.left - sc(5), er.top - sc(3), er.right + sc(5), er.bottom + sc(3));
                fill(dc, frame, pal().line, sc(5));
                fill(dc, rc(frame.left + 1, frame.top + 1, frame.right - 1, frame.bottom - 1), self::pill(), sc(4));
                fill(dc, rc(frame.left + 1, frame.bottom - sc(2), frame.right - 1, frame.bottom), pal().accent, sc(2));
            } else {
                text(dc, &shown, rc(x[0] + sc(16) + iw + sc(12), r.top + 2 * dy, x[1] - sc(8), r.bottom), fade(pal().text), DT_LEFT);
            }
            SelectObject(dc, f_det as HFONT);
            let dim = fade(mix(pal().dim, pal().text, 0.45 * sv));
            let top = r.top + 2 * dy;
            let details = if drives { drive_text(&name, 1) } else { friendly_date(time) };
            text(dc, &details, rc(x[1] + sc(10), top, x[2] - sc(8), r.bottom), dim, DT_LEFT);
            let kind = if drives { drive_text(&name, 2) } else if hit_of_search { p.parent().map_or(String::new(), |d| d.to_string_lossy().into_owned()) } else { type_text(&name, is_dir) };
            text(dc, &kind, rc(x[2] + sc(10), top, x[3] - sc(8), r.bottom), dim, DT_LEFT | DT_PATH_ELLIPSIS);
            if drives || !is_dir {
                let capacity = if drives { drive_text(&name, 3) } else { size_text(size) };
                text(dc, &capacity, rc(x[3], top, x[3] + cw[3] - sc(14), r.bottom), dim, DT_RIGHT);
            }
            SelectObject(dc, of);
            CDRF_SKIPDEFAULT as isize
        }
        _ => CDRF_DODEFAULT as isize,
    }
}

/// Name column takes what the other three leave, so the list never needs a horizontal scrollbar. Also called from the
/// list's own WM_SIZE: the vertical scrollbar coming or going changes the width without the window being resized.
pub unsafe fn fit_columns(list: HWND) {
    if FITTING.replace(true) { return; }
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    let rest: i32 = (1..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).sum();
    let want = (cr.right - rest).max(sc(200));
    if SendMessageW(list, LVM_GETCOLUMNWIDTH, 0, 0) as i32 != want { SendMessageW(list, LVM_SETCOLUMNWIDTH, 0, want as isize); }
    // widths set before the window was shown leave the list its old scroll range: a horizontal bar under columns that
    // fit. Only a width that changes makes it count again (the same one is ignored), so step off it and back.
    let mut si = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_RANGE, ..std::mem::zeroed() };
    if want + rest <= cr.right && GetScrollInfo(list, SB_HORZ, &mut si) != 0 && si.nMax >= cr.right {
        SendMessageW(list, LVM_SETCOLUMNWIDTH, 0, (want - 1) as isize);
        SendMessageW(list, LVM_SETCOLUMNWIDTH, 0, want as isize);
    }
    FITTING.set(false);
}

/// This PC shows free and total space where a folder shows date and size.
pub fn drive_columns(list: HWND, drives: bool) {
    let date = t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期", es: "Fecha de modificación", de: "Änderungsdatum", fr: "Date de modification", tr: "Değiştirilme tarihi", tw: "修改日期");
    let free = t!("Свободно", "Free space", ja: "空き領域", pt: "Espaço livre", zh: "可用空间");
    let size = t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기");
    let cap = t!("Ёмкость", "Capacity", ja: "容量", pt: "Capacidade", zh: "容量");
    for (i, txt) in [(1, if drives { free } else { date }), (3, if drives { cap } else { size })] {
        let mut text = w(txt);
        let col = LVCOLUMNW { mask: LVCF_TEXT, pszText: text.as_mut_ptr(), ..Default::default() };
        put(list, LVM_SETCOLUMNW, i, &col as *const _ as isize);
    }
}

/// The list row under the pointer (-1: none), kept by the list's subclass.
pub fn row_hot() -> isize { ROWHOT.get() }

/// Repaints one row (hover moved on or off it).
unsafe fn redraw_row(list: HWND, i: isize) {
    if i < 0 { return; }
    let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
    if SendMessageW(list, LVM_GETITEMRECT, i as usize, &mut r as *mut _ as isize) != 0 {
        let mut cr: RECT = std::mem::zeroed();
        GetClientRect(list, &mut cr);
        InvalidateRect(list, &rc(0, r.top, cr.right, r.bottom), 0);
    }
}

/// Column header, drawn by hand: bar colour, white / dim title, a sort arrow on the sorted column. The header reports its
/// custom draw to its parent, the list, so the hook sits on the list.
unsafe extern "system" fn list_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, id: usize, data: usize) -> LRESULT {
    if m == WM_NCDESTROY { crate::listbar::detach(h); }
    let r = list_sub_body(h, m, wp, lp, id, data);
    // anything that may scroll, resize, show or hide the list: the palette scrollbars follow the native ones
    if matches!(m, WM_PAINT | WM_NCPAINT | WM_VSCROLL | WM_HSCROLL | WM_WINDOWPOSCHANGED | WM_STYLECHANGED | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_KEYDOWN | LVM_SCROLL | LVM_ENSUREVISIBLE | LVM_SETVIEW) {
        crate::listbar::sync(h);
    }
    r
}

unsafe fn list_sub_body(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if m == WM_CTLCOLOREDIT {
        let dc = wp as HDC;
        SetTextColor(dc, pal().text);
        SetBkColor(dc, pill());
        if BRUSH.get() == 0 { BRUSH.set(CreateSolidBrush(pill()) as isize); }
        return BRUSH.get();
    }
    match m {
        WM_TIMER if wp == FX_TIMER => { KillTimer(h, FX_TIMER); fx_tick(h); return 0; } // our frames, not the list's timers
        WM_TIMER if wp == WHEEL_TIMER => { wheel_tick(h); return 0; }
        WM_MOUSEWHEEL if wheel_glide(h, wp) => return 0,
        WM_SIZE => {
            let r = DefSubclassProc(h, m, wp, lp);
            if SendMessageW(h, LVM_GETVIEW, 0, 0) == LV_VIEW_DETAILS as isize { fit_columns(h); }
            return r;
        }
        // the user takes over (keys, a click, the scrollbar): the glide stops. Not on WM_VSCROLL: the glide's own steps may send it
        WM_KEYDOWN | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN => wheel_stop(h),
        _ => {}
    }
    if m == WM_MOUSEMOVE {
        // hover row for list_draw
        let mut ht: LVHITTESTINFO = std::mem::zeroed();
        ht.pt = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
        let i = SendMessageW(h, LVM_HITTEST, 0, &mut ht as *mut _ as isize);
        let old = ROWHOT.replace(i);
        if old != i {
            redraw_row(h, old);
            redraw_row(h, i);
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
        }
    } else if m == WM_MOUSELEAVE {
        redraw_row(h, ROWHOT.replace(-1));
    } else if m == WM_SETFOCUS || m == WM_KILLFOCUS {
        InvalidateRect(h, ptr::null(), 0); // the selection is accent-coloured only while the list has the focus
    }
    if m == WM_NOTIFY {
        let nm = &*(lp as *const NMCUSTOMDRAW);
        let hdr = SendMessageW(h, LVM_GETHEADER, 0, 0) as HWND;
        if nm.hdr.hwndFrom == hdr && nm.hdr.code == NM_CUSTOMDRAW {
            return match nm.dwDrawStage {
                CDDS_PREPAINT => {
                    let b = CreateSolidBrush(pal().bg); // the bar behind the columns too
                    FillRect(nm.hdc, &nm.rc, b);
                    DeleteObject(b);
                    (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize
                }
                CDDS_POSTPAINT => {
                    // the strip right of the last column: the dark header theme paints it near black after our fill
                    let n = SendMessageW(hdr, HDM_GETITEMCOUNT, 0, 0).max(0) as usize;
                    let end = (0..n).fold(0, |end, i| {
                        let mut r: RECT = std::mem::zeroed();
                        if SendMessageW(hdr, HDM_GETITEMRECT, i, &mut r as *mut _ as isize) != 0 { end.max(r.right) } else { end }
                    });
                    let mut cr: RECT = std::mem::zeroed();
                    GetClientRect(hdr, &mut cr);
                    if end < cr.right { fill(nm.hdc, rc(end, cr.top, cr.right, cr.bottom), pal().bg, 0); }
                    0
                }
                CDDS_ITEMPREPAINT => {
                    let (dc, r, i) = (nm.hdc, nm.rc, nm.dwItemSpec);
                    let b = CreateSolidBrush(pal().bg);
                    FillRect(dc, &r, b);
                    DeleteObject(b);
                    fill(dc, rc(r.right - 1, r.top + sc(8), r.right, r.bottom - sc(8)), pal().line, 0);
                    let mut buf = [0u16; 128];
                    let mut it: HDITEMW = std::mem::zeroed();
                    it.mask = HDI_TEXT;
                    it.pszText = buf.as_mut_ptr();
                    it.cchTextMax = 128;
                    SendMessageW(hdr, HDM_GETITEMW, i, &mut it as *mut _ as isize);
                    let drives = ST.with(|s| s.try_borrow().is_ok_and(|s| this_pc(&s.dir))) && !searching();
                    let sorted = !drives && SORT_COL.load(Relaxed) == i;
                    let arrow = if !sorted { "" } else if SORT_ASC.load(Relaxed) { "  \u{2191}" } else { "  \u{2193}" };
                    let f = font(13, if sorted { 600 } else { 400 }, ui_face()) as HFONT;
                    let of = SelectObject(dc, f);
                    SetBkMode(dc, TRANSPARENT as i32);
                    let align = if i == 3 { DT_RIGHT } else { DT_LEFT }; // the size column is right-aligned like its numbers
                    text(dc, &format!("{}{arrow}", wstr(buf.as_ptr())), rc(r.left + sc(10), r.top, r.right - sc(12), r.bottom), if sorted { pal().text } else { pal().dim }, align);
                    SelectObject(dc, of);
                    DeleteObject(f);
                    CDRF_SKIPDEFAULT as isize
                }
                _ => 0,
            };
        }
    }
    DefSubclassProc(h, m, wp, lp)
}

// ---------- layout and hit testing ----------

struct Layout { tabs: Vec<RECT>, close: Vec<RECT>, caps: [RECT; 3], plus: RECT, back: RECT, fwd: RECT, up: RECT, reload: RECT, pill: RECT, search: RECT, view: RECT, more: RECT, cmds: Vec<RECT> }

pub(crate) fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT { RECT { left: l, top: t, right: r, bottom: b } }

fn layout(cw: i32, n: usize) -> Layout {
    let (ty0, ty1) = (sc(8), sc(36));
    // the tabs stop short of the window's buttons, with a piece of the row left free to drag the window by
    let caps = [3, 2, 1].map(|i| rc(cw - sc(CAP_W) * i, 0, cw - sc(CAP_W) * (i - 1), sc(CAP_H)));
    let tw = ((cw - sc(12) - sc(36) - sc(CAP_W) * 3 - sc(32)) / n.max(1) as i32 - sc(4)).clamp(sc(48), sc(220));
    let tabs: Vec<RECT> = (0..n as i32).map(|i| { let l = sc(12) + i * (tw + sc(4)); rc(l, ty0, l + tw, ty1) }).collect();
    let close = tabs.iter().map(|t| rc(t.right - sc(26), (t.top + t.bottom) / 2 - sc(10), t.right - sc(6), (t.top + t.bottom) / 2 + sc(10))).collect();
    let px = tabs.last().map_or(sc(12), |t| t.right + sc(4));
    let plus = rc(px, ty0 + sc(2), px + sc(26), ty1 - sc(2));
    let (by0, by1, bs) = (sc(44), sc(80), sc(36));
    let btn = |i: i32| rc(sc(12) + i * (bs + sc(4)), by0, sc(12) + i * (bs + sc(4)) + bs, by1);
    let more = rc(cw - sc(12) - bs, by0, cw - sc(12), by1);
    let view = rc(more.left - sc(4) - bs, by0, more.left - sc(4), by1);
    let search = rc(view.left - sc(4) - bs, by0, view.left - sc(4), by1);
    let reload = btn(3);
    // command buttons only while the address pill keeps a usable width
    let drives = ST.with(|s| s.try_borrow().is_ok_and(|s| this_pc(&s.dir)));
    let cmds: Vec<RECT> = if cw >= sc(900) && !drives { (4..9).map(btn).collect() } else { vec![] };
    let pill = rc(cmds.last().unwrap_or(&reload).right + sc(8), by0, search.left - sc(8), by1);
    Layout { tabs, close, caps, plus, back: btn(0), fwd: btn(1), up: btn(2), reload, pill, search, view, more, cmds }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool { x >= r.left && x < r.right && y >= r.top && y < r.bottom }

/// The tab under (x, y), the chrome's client coordinates: files dragged over the tabs go there.
pub unsafe fn tab_at(chrome: HWND, x: i32, y: i32) -> Option<usize> {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(chrome, &mut r);
    let n = ST.with(|c| c.try_borrow().map_or(1, |s| s.tabs.len()));
    layout(r.right, n).tabs.iter().position(|t| inside(t, x, y))
}

fn hit(l: &Layout, x: i32, y: i32) -> i32 {
    for (i, c) in l.caps.iter().enumerate() { if inside(c, x, y) { return CAP_MIN + i as i32; } } // first: they win over a tab squeezed under them
    for (i, c) in l.close.iter().enumerate() { if inside(c, x, y) && l.tabs.len() > 1 { return CLOSE + i as i32; } }
    for (i, t) in l.tabs.iter().enumerate() { if inside(t, x, y) { return TAB + i as i32; } }
    for (k, r) in [(BACK, &l.back), (FWD, &l.fwd), (UP, &l.up), (RELOAD, &l.reload), (SEARCH, &l.search), (VIEW, &l.view), (MORE, &l.more), (PLUS, &l.plus)] {
        if inside(r, x, y) { return k; }
    }
    for (i, r) in l.cmds.iter().enumerate() { if inside(r, x, y) { return CMD + i as i32; } }
    NONE
}

/// Puts the address box inside the pill.
pub fn place_edit(chrome: HWND) {
    unsafe {
        let edit = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.edit));
        if edit.is_null() { return; }
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(chrome, &mut r);
        let p = layout(r.right, 1).pill;
        let eh = sc(20);
        MoveWindow(edit, p.left + sc(40), (p.top + p.bottom - eh) / 2, (p.right - p.left - sc(40) - sc(16)).max(0), eh, 1);
        if GetFocus() != edit { ShowWindow(edit, SW_HIDE); } // the path parts are painted instead until the pill is clicked
    }
}

// ---------- painting ----------

/// GDI+ for anti-aliased rounded shapes (started once in main); fill() falls back to plain GDI without it.
pub fn gdiplus_start() {
    use windows_sys::Win32::Graphics::GdiPlus::{GdiplusStartup, GdiplusStartupInput};
    unsafe {
        let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, std::mem::zeroed());
        inp.GdiplusVersion = 1;
        GdiplusStartup(&mut tok, &inp, ptr::null_mut());
    }
}

/// Fills `r` (right / bottom exclusive) in `c`; `rad` > 0 rounds the corners (rad = corner diameter), anti-aliased.
pub(crate) unsafe fn fill(dc: HDC, r: RECT, c: u32, rad: i32) {
    let rad = if winrust_common::style::style().square() { 0 } else { rad };
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let (wd, ht) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if wd <= 0.0 || ht <= 0.0 { return; }
    let mut g: *mut GpGraphics = ptr::null_mut();
    if rad <= 0 || GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        let b = CreateSolidBrush(c);
        if rad <= 0 {
            FillRect(dc, &r, b);
        } else {
            let (ob, op) = (SelectObject(dc, b), SelectObject(dc, GetStockObject(NULL_PEN)));
            RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad, rad);
            SelectObject(dc, ob);
            SelectObject(dc, op);
        }
        DeleteObject(b);
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf); // pixel i spans [i, i+1): straight edges stay crisp
    let (x, y, d) = (r.left as f32, r.top as f32, (rad as f32).min(wd).min(ht));
    let mut path: *mut GpPath = ptr::null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y, d, d, 270.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y + ht - d, d, d, 0.0, 90.0);
    GdipAddPathArc(path, x, y + ht - d, d, d, 90.0, 90.0);
    GdipClosePathFigure(path);
    let mut br: *mut GpSolidFill = ptr::null_mut();
    GdipCreateSolidFill(0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), &mut br); // COLORREF -> ARGB
    GdipFillPath(g, br as *mut GpBrush, path);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeletePath(path);
    GdipDeleteGraphics(g);
}

/// An anti-aliased arc with round ends around (cx, cy): `start` degrees from the top, clockwise, `sweep` degrees long.
unsafe fn ring(dc: HDC, cx: i32, cy: i32, r: i32, width: f32, c: u32, start: f32, sweep: f32) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let mut g: *mut GpGraphics = ptr::null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() { return; }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut pen: *mut GpPen = ptr::null_mut();
    GdipCreatePen1(0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), width, UnitPixel, &mut pen); // COLORREF -> ARGB
    if !pen.is_null() {
        GdipSetPenStartCap(pen, LineCapRound);
        GdipSetPenEndCap(pen, LineCapRound);
        let (x, y, d) = ((cx - r) as f32, (cy - r) as f32, (2 * r) as f32);
        GdipDrawArc(g, pen, x, y, d, d, start - 90.0, sweep); // GDI+ counts from 3 o'clock
        GdipDeletePen(pen);
    }
    GdipDeleteGraphics(g);
}

pub(crate) unsafe fn text(dc: HDC, s: &str, mut r: RECT, c: u32, flags: u32) {
    SetTextColor(dc, c);
    DrawTextW(dc, w(s).as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

/// A rounded highlight that eases in on hover and flashes in the accent colour on click; `base` is what it sits on.
unsafe fn glow(dc: HDC, key: i32, r: RECT, base: u32, to: u32, rad: i32, on: bool) {
    let (t, p) = (hv(key, on), press_t(key));
    if t > 0.01 || p > 0.0 { fill(dc, r, mix(mix(base, to, t), pal().accent, 0.45 * p), rad); }
}

/// The active tab's accent underline: it slides to the tab chosen and stretches on the way; otherwise (the window resized,
/// a tab opened) it stays under its tab.
unsafe fn tab_underline(dc: HDC, tabs: &[RECT], active: usize) {
    let Some(t) = tabs.get(active) else { TABIND.set(None); return };
    let goal = (t.left + t.right) as f32 / 2.0;
    let x = match TABIND.get() {
        Some((was, x, sliding)) if was != active || sliding => {
            let now_t = now();
            let dt = TABTICK.replace(Some(now_t)).map_or(16, |last| now_t.saturating_sub(last));
            anim::follow(x, goal, dt, 45.0)
        }
        _ => goal,
    };
    let sliding = x != goal;
    TABIND.set(Some((active, x, sliding)));
    if sliding { BUSY.set(true); } else { TABTICK.set(None); }
    let wd = sc(24) as f32 + ((goal - x).abs() * 0.5).min(sc(60) as f32);
    fill(dc, rc((x - wd / 2.0).round() as i32, t.bottom - sc(3), (x + wd / 2.0).round() as i32, t.bottom), pal().accent, sc(3));
}

unsafe fn paint_chrome(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    // everything painting needs from the window state, copied out so nothing is borrowed while drawing
    let snap = ST.with(|c| c.try_borrow().ok().map(|s| (s.tabs.iter().map(label).collect::<Vec<_>>(), s.active, s.hist.pos > 0, s.hist.pos + 1 < s.hist.v.len(), s.thumbs, s.edit, s.dir.clone())));
    let Some((labels, active, can_back, can_fwd, thumbs, edit, dir)) = snap else { EndPaint(hwnd, &ps); return };
    BUSY.set(false);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, cr.bottom));
    let old = SelectObject(dc, bmp);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &cr, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    let l = layout(cr.right, labels.len());
    let hot = HOT.get();
    let (f_txt, f_glyph, f_small) = (font(13, 400, ui_face()) as HFONT, font(16, 400, winrust_common::style::icon_face()) as HFONT, font(12, 400, winrust_common::style::icon_face()) as HFONT);
    let of = SelectObject(dc, f_txt);

    // tabs
    for (i, t) in l.tabs.iter().enumerate() {
        let on = i == active;
        let (th, ta) = (hv(TAB + i as i32, hot == TAB + i as i32 || hot == CLOSE + i as i32), hv(1000 + i as i32, on));
        let p = press_t(TAB + i as i32);
        fill(dc, *t, mix(mix(mix(pal().bg, pal().hover, th), pal().active, ta), pal().accent, 0.35 * p), sc(8));
        SelectObject(dc, f_txt);
        text(dc, &labels[i], rc(t.left + sc(14), t.top, t.right - sc(if labels.len() > 1 { 30 } else { 10 }), t.bottom), mix(pal().dim, pal().text, ta.max(th)), DT_LEFT);
        if labels.len() > 1 && (on || th > 0.05) {
            let c = l.close[i];
            glow(dc, CLOSE + i as i32, c, mix(pal().bg, pal().active, ta), pal().hover, sc(6), hot == CLOSE + i as i32);
            SelectObject(dc, f_small);
            text(dc, "\u{E711}", c, mix(pal().dim, pal().text, if hot == CLOSE + i as i32 { 1.0 } else { 0.4 }), DT_CENTER);
        }
    }
    tab_underline(dc, &l.tabs, active);
    glow(dc, PLUS, l.plus, pal().bg, pal().hover, sc(6), hot == PLUS);
    SelectObject(dc, f_small);
    text(dc, "\u{E710}", l.plus, pal().dim, DT_CENTER);

    // the window's own buttons, where Windows' were: the title bar is gone, the tabs sit in its place
    let (zoomed, down) = (IsZoomed(GetParent(hwnd)) != 0, CAPDOWN.get());
    let f_cap = font(10, 400, winrust_common::style::icon_face()) as HFONT;
    SelectObject(dc, f_cap);
    for (k, r, g) in [(CAP_MIN, l.caps[0], "\u{E921}"), (CAP_MAX, l.caps[1], if zoomed { "\u{E923}" } else { "\u{E922}" }), (CAP_X, l.caps[2], "\u{E8BB}")] {
        let (t, red) = (hv(k, hot == k && (down == NONE || down == k)), k == CAP_X);
        if t > 0.01 { fill(dc, r, mix(pal().bg, if red { 0x001C_2BC4 } else if down == k { pal().active } else { pal().hover }, t), 0); }
        text(dc, g, r, if red { mix(pal().text, 0x00FF_FFFF, t) } else { pal().text }, DT_CENTER);
    }
    SelectObject(dc, f_txt);
    DeleteObject(f_cap);

    // toolbar buttons
    SelectObject(dc, f_glyph);
    for (k, r, g, enabled) in [(BACK, l.back, "\u{E72B}", can_back), (FWD, l.fwd, "\u{E72A}", can_fwd), (UP, l.up, "\u{E74A}", true), (RELOAD, l.reload, "\u{E72C}", true), (SEARCH, l.search, "\u{E721}", true), (VIEW, l.view, if thumbs { "\u{E8FD}" } else { "\u{E80A}" }, true), (MORE, l.more, "\u{E712}", true)] {
        if enabled { glow(dc, k, r, pal().bg, pal().hover, sc(8), hot == k); }
        text(dc, g, r, if enabled { pal().text } else { off() }, DT_CENTER);
    }

    for (i, r) in l.cmds.iter().enumerate() {
        glow(dc, CMD + i as i32, *r, pal().bg, pal().hover, sc(8), hot == CMD + i as i32);
        text(dc, CMD_GLYPHS[i], *r, pal().text, DT_CENTER);
    }

    // address pill: accent outline while it is being edited
    let focused = !edit.is_null() && GetFocus() == edit;
    let f = hv(2000, focused);
    fill(dc, l.pill, mix(pal().line, pal().accent, f), sc(18));
    fill(dc, rc(l.pill.left + 1, l.pill.top + 1, l.pill.right - 1, l.pill.bottom - 1), pill(), sc(17));
    SelectObject(dc, f_glyph);
    let searching = SEARCHING.with_borrow(|s| s.clone());
    text(dc, if searching.is_some() || asking() { "\u{E721}" } else { "\u{E838}" }, rc(l.pill.left + sc(10), l.pill.top, l.pill.left + sc(38), l.pill.bottom), mix(pal().dim, pal().accent, f), DT_CENTER);
    // not being edited: the path as clickable parts, like Windows 11 Explorer ("C: > Users > me"); the edit box is hidden
    let mut crumbs = vec![];
    if !focused {
        let (x0, x1) = (l.pill.left + sc(40), l.pill.right - sc(12));
        let (t, b) = (l.pill.top + sc(5), l.pill.bottom - sc(5));
        if let Some(q) = &searching {
            SelectObject(dc, f_txt);
            text(dc, &format!("Results for \u{201C}{q}\u{201D}"), rc(x0 + sc(6), l.pill.top, x1, l.pill.bottom), pal().accent, DT_LEFT);
        } else {
            let parts = crumbs_of(&dir);
            let width = |s: &str| { let mut r = rc(0, 0, 0, 0); DrawTextW(dc, w(s).as_ptr(), -1, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX); r.right + sc(16) };
            let chev = sc(18);
            SelectObject(dc, f_txt);
            let ws: Vec<i32> = parts.iter().map(|p| width(&p.0)).collect();
            // too long: drop parts from the left; a "..." part then opens the last one dropped
            let mut first = 0;
            while first + 1 < parts.len() && ws[first..].iter().sum::<i32>() + chev * (parts.len() - first) as i32 + width("\u{2026}") > x1 - x0 { first += 1; }
            let mut shown: Vec<(String, PathBuf, i32)> = vec![];
            if first > 0 { shown.push(("\u{2026}".into(), parts[first - 1].1.clone(), width("\u{2026}"))); }
            shown.extend(parts[first..].iter().zip(&ws[first..]).map(|(p, &wd)| (p.0.clone(), p.1.clone(), wd)));
            let mut x = x0;
            let last = shown.len().saturating_sub(1);
            for (i, (label, path, wd)) in shown.into_iter().enumerate() {
                let r = rc(x, t, (x + wd).min(x1), b);
                glow(dc, CRUMB + i as i32, r, pill(), pal().hover, sc(8), hot == CRUMB + i as i32);
                SelectObject(dc, f_txt);
                text(dc, &label, r, if i == last { pal().text } else { mix(pal().dim, pal().text, if hot == CRUMB + i as i32 { 1.0 } else { 0.35 }) }, DT_CENTER);
                crumbs.push((r, path));
                x = r.right;
                if i < last {
                    SelectObject(dc, f_small);
                    text(dc, "\u{E76C}", rc(x, t, x + chev, b), mix(pal().dim, pill(), 0.3), DT_CENTER);
                    x += chev;
                }
            }
        }
    }
    CRUMBS.set(crumbs);

    fill(dc, rc(0, cr.bottom - 1, cr.right, cr.bottom), pal().line, 0); // hairline under the chrome
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_txt, f_glyph, f_small] { DeleteObject(f); }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if BUSY.get() { SetTimer(hwnd, 4, 16, None); } else { KillTimer(hwnd, 4); }
    EndPaint(hwnd, &ps);
}

/// Item / selection counts and the sort order, along the bottom edge.
pub unsafe fn paint_status(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(h, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &strip, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, strip, sc(100) as f32 / 100.0);
    fill(dc, rc(0, strip.top, cr.right, strip.top + 1), pal().line, 0); // hairline above the status line
    let snap = ST.with(|c| {
        c.try_borrow().ok().map(|s| {
            // selected count and the total size of the selected files
            let (mut n, mut bytes, mut i) = (0usize, 0u64, -1isize);
            loop {
                i = SendMessageW(s.list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
                let Some(r) = usize::try_from(i).ok().and_then(|i| s.rows.get(i)) else { break };
                if r.hdr { continue; }
                n += 1;
                if !r.dir { bytes += r.size; }
            }
            let net = if searching() { None } else { crate::network::status(&s.dir) }; // still asking the network, or found nothing
            (s.rows.iter().filter(|r| !r.hdr).count(), n, bytes, this_pc(&s.dir) && !searching(), net)
        })
    });
    if let Some((n, sel, bytes, drives, net)) = snap {
        let selected = |s: usize| tf!("выбрано: {}", "{} selected", ja: "{} 個選択", pt: "{} selecionado(s)", zh: "已选择 {} 项", es: "{} seleccionados", de: "{} ausgewählt", fr: "{} élément(s) sélectionné(s)", tr: "{} seçili", tw: "已選取 {} 個項目", s);
        let left = match (sel, bytes) {
            (0, _) => items_text(n),
            (s, 0) => format!("{}  \u{00B7}  {}", items_text(n), selected(s)),
            (s, b) => format!("{}  \u{00B7}  {}  \u{00B7}  {}", items_text(n), selected(s), size_text(b)),
        };
        let left = net.unwrap_or(left);
        let left = crate::jobs::status_text().unwrap_or(left); // a copy, packing or unpacking in progress
        let by = [
            t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称", es: "Nombre", fr: "Nom", tr: "Ad", tw: "名稱", ko: "이름"),
            t!("Дата", "Date", ja: "日付", pt: "Data", zh: "日期", es: "Fecha", de: "Datum", tr: "Tarih", tw: "日期", ko: "날짜"),
            t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型", es: "Tipo", de: "Typ", tr: "Tür", tw: "類型", ko: "유형"),
            t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기"),
        ][SORT_COL.load(Relaxed).min(3)];
        let right = format!("{by} {}", if SORT_ASC.load(Relaxed) { "\u{2191}" } else { "\u{2193}" });
        let f = font(12, 400, ui_face()) as HFONT;
        let of = SelectObject(dc, f);
        SetBkMode(dc, TRANSPARENT as i32);
        text(dc, &left, rc(strip.left + sc(14), strip.top, strip.right / 2, strip.bottom), pal().dim, DT_LEFT);
        if !drives {
            text(dc, &right, rc(strip.right / 2, strip.top, strip.right - sc(14), strip.bottom), pal().dim, DT_RIGHT);
        }
        SelectObject(dc, of);
        DeleteObject(f);
    }
    EndPaint(h, &ps);
}

pub unsafe fn status_dirty(h: HWND) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    InvalidateRect(h, &strip, 0);
}

// ---------- the window frame: no title bar, the tabs sit there ----------

thread_local! { static CAPDOWN: Cell<i32> = const { Cell::new(NONE) }; } // the caption button the mouse went down on

/// WM_NCCALCSIZE of the window: Windows' frame on the left, right and bottom (resizing, the shadow and the rounded
/// corners stay its own), nothing on top: the title bar's height goes to the tabs (Windows 11 Explorer does the same).
pub unsafe fn frame_calc(h: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = lp as *mut RECT; // the window's rectangle in, its client area out (the first RECT of NCCALCSIZE_PARAMS when wp != 0)
    if r.is_null() { return DefWindowProcW(h, WM_NCCALCSIZE, wp, lp); }
    let top = (*r).top;
    let res = DefWindowProcW(h, WM_NCCALCSIZE, wp, lp);
    // maximized, the frame hangs off the screen on every side: keep as much off the top, or the tabs would be cut
    let dpi = GetDpiForWindow(h);
    (*r).top = top + if IsZoomed(h) != 0 { GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) } else { 0 };
    res
}

/// WM_NCHITTEST of the window, for what the chrome lets through: the top edge resizes, the rest of the tab row is the
/// caption (drag to move or snap, double click to maximize, right click for the window menu).
pub unsafe fn frame_hit(h: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let res = DefWindowProcW(h, WM_NCHITTEST, wp, lp);
    if res != HTCLIENT as LRESULT { return res; }
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(h, &mut wr);
    if IsZoomed(h) == 0 && y < wr.top + sc(EDGE) {
        return (if x < wr.left + sc(16) { HTTOPLEFT } else if x >= wr.right - sc(16) { HTTOPRIGHT } else { HTTOP }) as LRESULT;
    }
    let mut p = POINT { x, y };
    ScreenToClient(h, &mut p);
    if p.y < sc(TAB_ROW) { HTCAPTION as LRESULT } else { res }
}

// ---------- chrome window ----------

pub unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let layout_now = || {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        layout(r.right, ST.with(|c| c.try_borrow().map_or(1, |s| s.tabs.len())))
    };
    match m {
        WM_PAINT => paint_chrome(h),
        WM_ERASEBKGND => return 1,
        WM_SIZE => { place_edit(h); InvalidateRect(h, ptr::null(), 0); } // the pill and the tabs re-flow: repaint it all
        WM_TIMER if wp == 4 => { InvalidateRect(h, ptr::null(), 0); }
        WM_MOUSEMOVE => {
            let k = match hit(&layout_now(), x, y) { NONE => crumb_at(x, y).map_or(NONE, |i| CRUMB + i as i32), k => k };
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            if HOT.replace(k) != k { InvalidateRect(h, ptr::null(), 0); }
        }
        WM_MOUSELEAVE => {
            HOT.set(NONE);
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let l = layout_now();
            let k = hit(&l, x, y);
            if (CAP_MIN..=CAP_X).contains(&k) {
                // the window's buttons act on release over the same button, like Windows' own
                if m == WM_LBUTTONDOWN { CAPDOWN.set(k); SetCapture(h); InvalidateRect(h, ptr::null(), 0); }
                return 0;
            }
            if k == NONE {
                if let Some(i) = crumb_at(x, y) {
                    PRESS.set((CRUMB + i as i32, now()));
                    PostMessageW(GetParent(h), WM_UI, 21, i as isize); // a path part: go there
                } else if inside(&l.pill, x, y) {
                    // the rest of the pill: type a path
                    let edit = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.edit));
                    SetFocus(edit);
                    SendMessageW(edit, EM_SETSEL, 0, -1);
                }
                InvalidateRect(h, ptr::null(), 0);
                return 0;
            }
            PRESS.set((k, now()));
            InvalidateRect(h, ptr::null(), 0);
            let (act, idx) = match k {
                k if (CMD..CMD + 5).contains(&k) => (k as usize - CMD as usize + 10, 0), BACK => (4, 0), FWD => (5, 0), UP => (6, 0), RELOAD => (7, 0), SEARCH => (9, 0), VIEW => (8, 0), MORE => (23, 0), PLUS => (3, 0),
                k if k >= CLOSE => (2, (k - CLOSE) as isize),
                k => (if m == WM_MBUTTONDOWN { 2 } else { 1 }, (k - TAB) as isize), // middle click on a tab closes it
            };
            PostMessageW(GetParent(h), WM_UI, act, idx);
        }
        WM_LBUTTONUP => {
            let k = CAPDOWN.replace(NONE);
            if k != NONE {
                ReleaseCapture();
                if hit(&layout_now(), x, y) == k {
                    let top = GetParent(h);
                    let cmd = match k { CAP_MIN => SC_MINIMIZE, CAP_MAX if IsZoomed(top) != 0 => SC_RESTORE, CAP_MAX => SC_MAXIMIZE, _ => SC_CLOSE };
                    PostMessageW(top, WM_SYSCOMMAND, cmd as usize, 0);
                }
                InvalidateRect(h, ptr::null(), 0);
            }
        }
        WM_CAPTURECHANGED => { if CAPDOWN.replace(NONE) != NONE { InvalidateRect(h, ptr::null(), 0); } }
        WM_NCHITTEST => {
            // the strip along the top edge (resize) and the free part of the tab row (move, double click, the window
            // menu) belong to the window: let them through to it (see frame_hit)
            let mut p = POINT { x, y };
            ScreenToClient(h, &mut p);
            let k = hit(&layout_now(), p.x, p.y);
            let cap = (CAP_MIN..=CAP_X).contains(&k);
            if !cap && ((IsZoomed(GetParent(h)) == 0 && p.y < sc(EDGE)) || (k == NONE && p.y < sc(TAB_ROW))) { return HTTRANSPARENT as LRESULT; }
            return DefWindowProcW(h, m, wp, lp);
        }
        WM_COMMAND if (wp >> 16) == 0x0100 || (wp >> 16) == 0x0200 => {
            // edit got / lost focus: shown only while typing (the path parts otherwise), outline colour
            ShowWindow(lp as HWND, if (wp >> 16) == 0x0100 { SW_SHOW } else { SW_HIDE });
            if (wp >> 16) == 0x0200 {
                set_asking(false); // left without a search: the box is an address again
                SendMessageW(lp as HWND, 0x1501, 0, w("").as_ptr() as isize); // EM_SETCUEBANNER: no hint
            }
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_CTLCOLOREDIT => {
            // the address box: white text on the pill's colour
            let dc = wp as HDC;
            SetTextColor(dc, pal().text);
            SetBkColor(dc, pill());
            if BRUSH.get() == 0 { BRUSH.set(CreateSolidBrush(pill()) as isize); }
            return BRUSH.get();
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}


// ---------- navigation pane (left): quick access folders and the drives, like Explorer's ----------

pub const NAV_W: i32 = 232;
const NAV_ROW: i32 = 34;
const NAV_HEAD: i32 = 32;

#[derive(PartialEq)]
struct NavItem { title: String, path: PathBuf, glyph: &'static str, cap: Option<(u64, u64)> } // empty path = section heading; cap = (free, total) bytes of a drive

const NAV_DRIVE: i32 = 52; // a drive row also shows how full it is

fn nav_h(it: &NavItem) -> i32 {
    sc(if it.path.as_os_str().is_empty() { NAV_HEAD } else if it.cap.is_some() { NAV_DRIVE } else { NAV_ROW })
}

thread_local! {
    static NAV: RefCell<Vec<NavItem>> = const { RefCell::new(Vec::new()) };
    static NAVWND: Cell<isize> = const { Cell::new(0) };
    static NAVHOT: Cell<i32> = const { Cell::new(-1) };
    static NAVSCROLL: Cell<i32> = const { Cell::new(0) }; // px the pane is scrolled down (many drives, #326), where it is now
    static NAVGOAL: Cell<i32> = const { Cell::new(0) }; // where its scroll glides to (the wheel, a click in the track)
    static NAVPOS: Cell<f32> = const { Cell::new(0.0) }; // NAVSCROLL unrounded, for the glide
    static NAVTICK: Cell<Option<u64>> = const { Cell::new(None) }; // the last frame of the pane's motion (None: at rest)
    static NAVIND: Cell<Option<f32>> = const { Cell::new(None) }; // middle of the accent marker of where we are, in list px
    static NAVGRAB: Cell<Option<i32>> = const { Cell::new(None) }; // dragging the pane's scrollbar: pointer y minus the thumb's top
    static NAVBAR_HOT: Cell<bool> = const { Cell::new(false) }; // the pointer is over the scrollbar: it widens
    static KNOWN_FOLDERS: std::cell::OnceCell<Vec<pins::KnownFolder>> = const { std::cell::OnceCell::new() };
    static PIN_COUNT: Cell<usize> = const { Cell::new(0) };
}

const FIRST_PIN: usize = 2; // after the Quick access heading and Home

fn pin_rows() -> Vec<NavItem> {
    KNOWN_FOLDERS.with(|cell| {
        let folders = cell.get_or_init(pins::known_folders);
        pins::load(folders).into_iter().map(|path| {
            let known = folders.iter().find(|f| pins::same_path(&f.path, &path));
            let (title, glyph) = match known {
                Some(f) => (f.label.into(), f.glyph),
                None => (path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(), "\u{E718}"),
            };
            NavItem { title, path, glyph, cap: None }
        }).collect()
    })
}

pub fn pin_action(path: &Path) -> Option<pins::Action> {
    KNOWN_FOLDERS.with(|cell| {
        let folders = cell.get_or_init(pins::known_folders);
        pins::Action::for_path(path, &pins::load(folders))
    })
}

pub fn save_pin(path: &Path, action: pins::Action) -> std::io::Result<()> {
    KNOWN_FOLDERS.with(|cell| pins::edit(path, action, cell.get_or_init(pins::known_folders)))
}

/// Update pins without rescanning the drives and portable devices.
pub fn nav_refresh_pins() {
    if NAVWND.get() == 0 { return; }
    let rows = pin_rows();
    let changed = NAV.with_borrow_mut(|nav| {
        let range = FIRST_PIN..FIRST_PIN + PIN_COUNT.get();
        let Some(old) = nav.get(range.clone()) else { return false; };
        if old == rows { return false; }
        PIN_COUNT.set(rows.len());
        nav.splice(range, rows);
        true
    });
    if changed {
        NAVHOT.set(-1);
        unsafe { nav_scroll(NAVWND.get() as HWND, 0); }
        nav_dirty();
    }
}

/// Reads the drives again: one was plugged in or removed (#186).
pub fn nav_refresh() {
    let h = NAVWND.get() as HWND;
    if !h.is_null() { nav_init(h); nav_dirty(); }
}

pub fn nav_window() -> isize { NAVWND.get() }

/// The pane's item at height `y` and the folder it opens (for a drop onto it).
pub fn nav_at(y: i32) -> Option<(usize, PathBuf)> { nav_hit(y).and_then(|i| nav_path(i).map(|p| (i, p))) }

/// Lights the item a drag is over (-1: none).
pub fn nav_hot(i: i32) {
    if NAVHOT.replace(i) != i { nav_dirty(); }
}

/// The installed Linux distributions, from the registry: asking the \\wsl.localhost share would start them.
fn wsl_distros() -> Vec<String> {
    use windows_sys::Win32::System::Registry::*;
    const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let (mut out, mut k) = (vec![], ptr::null_mut());
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, w(LXSS).as_ptr(), 0, KEY_READ, &mut k) != 0 { return out; }
        for i in 0.. {
            let (mut name, mut n) = ([0u16; 64], 64u32);
            if RegEnumKeyExW(k, i, name.as_mut_ptr(), &mut n, ptr::null(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) != 0 { break; }
            let key = format!(r"HKCU\{LXSS}\{}", String::from_utf16_lossy(&name[..n as usize]));
            out.extend(winrust_common::reg::get_text(&key, "DistributionName").filter(|d| !d.starts_with("docker-desktop")));
        }
        RegCloseKey(k);
    }
    out
}

struct Drive { root: String, title: String, kind: &'static str, cap: Option<(u64, u64)>, icon: SHSTOCKICONID }

thread_local! { static DRIVES: RefCell<Vec<Drive>> = const { RefCell::new(Vec::new()) }; }

fn drive_inventory() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
    let mut drives = Vec::new();
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 { continue; }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let path = w(&root);
            let (kind, icon) = match GetDriveTypeW(path.as_ptr()) {
                2 => (t!("Съёмный диск", "Removable drive", ja: "リムーバブル ドライブ", pt: "Unidade removível", zh: "可移动驱动器"), SIID_DRIVEREMOVE),
                3 => (t!("Локальный диск", "Local disk", ja: "ローカル ディスク", pt: "Disco local", zh: "本地磁盘", es: "Disco local", de: "Lokaler Datenträger", fr: "Disque local", tr: "Yerel disk", tw: "本機磁碟"), SIID_DRIVEFIXED),
                4 => (t!("Сетевой диск", "Network drive", ja: "ネットワーク ドライブ", pt: "Unidade de rede", zh: "网络驱动器"), SIID_DRIVENET),
                5 => (t!("Оптический диск", "Optical drive", ja: "光学ドライブ", pt: "Unidade ótica", zh: "光驱"), SIID_DRIVECD),
                6 => (t!("RAM-диск", "RAM disk", ja: "RAM ディスク", pt: "Disco RAM", zh: "内存盘"), SIID_DRIVEFIXED),
                _ => continue,
            };
            // Do not query a network share's metadata: an unavailable share can stall the UI.
            let mut label = [0u16; 64];
            let mut cap = None;
            if icon != SIID_DRIVENET && GetVolumeInformationW(path.as_ptr(), label.as_mut_ptr(), label.len() as u32,
                ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), 0) != 0
            {
                let (mut free, mut total) = (0u64, 0u64);
                if GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, ptr::null_mut()) != 0 && total > 0 {
                    cap = Some((free, total));
                }
            }
            let label = wstr(label.as_ptr());
            let name = if label.is_empty() { kind } else { &label };
            drives.push(Drive { root, title: format!("{name} ({letter}:)"), kind, cap, icon });
        }
    }
    drives
}

pub fn drive_rows() -> Vec<Row> {
    DRIVES.with_borrow(|drives| drives.iter().map(|d| {
        let mut info = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        let icon = if unsafe { SHGetStockIconInfo(d.icon, SHGSI_SYSICONINDEX, &mut info) } >= 0 { info.iSysImageIndex } else { -1 };
        Row { name: d.root.clone(), dir: true, size: 0, time: 0, icon, thumb: -1, hdr: false }
    }).collect())
}

pub fn drive_text(root: &str, column: i32) -> String {
    DRIVES.with_borrow(|drives| drives.iter().find(|d| d.root == root).map_or_else(String::new, |d| match column {
        0 => d.title.clone(),
        1 => d.cap.map_or_else(String::new, |(free, _)| size_text(free)),
        2 => d.kind.into(),
        _ => d.cap.map_or_else(String::new, |(_, total)| size_text(total)),
    }))
}

pub fn nav_init(h: HWND) {
    NAVWND.set(h as isize);
    let home = PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default());
    let head = |lbl: &str| NavItem { title: lbl.into(), path: PathBuf::new(), glyph: "", cap: None };
    let mut v = vec![head(t!("Быстрый доступ", "Quick access", ja: "クイック アクセス", pt: "Acesso rápido", zh: "快速访问", es: "Acceso rápido", de: "Schnellzugriff", fr: "Accès rapide", tr: "Hızlı erişim", tw: "快速存取", ko: "빠른 액세스")), NavItem { title: t!("Главная", "Home", ja: "ホーム", pt: "Início", zh: "主页", es: "Inicio", de: "Start", fr: "Accueil", tr: "Ana sayfa", tw: "首頁", ko: "홈").into(), path: home.clone(), glyph: "\u{E80F}", cap: None }];
    let rows = pin_rows();
    let pin_count = rows.len();
    v.extend(rows);
    if let Some(p) = env::var_os("OneDrive").map(PathBuf::from).filter(|p| p.is_dir()) {
        v.push(NavItem { title: "OneDrive".into(), path: p, glyph: "\u{E753}", cap: None });
    }
    v.push(NavItem { title: t!("Корзина", "Recycle Bin", ja: "ごみ箱", pt: "Lixeira", zh: "回收站", es: "Papelera de reciclaje", de: "Papierkorb", fr: "Corbeille", tr: "Geri Dönüşüm Kutusu", tw: "資源回收筒", ko: "휴지통").into(), path: PathBuf::from(crate::BIN), glyph: "\u{E74D}", cap: None });
    v.push(NavItem { title: pc_label().into(), path: THIS_PC.into(), glyph: "\u{E7F4}", cap: None });
    let drives = drive_inventory();
    v.extend(drives.iter().map(|d| NavItem {
        title: d.title.clone(), path: PathBuf::from(&d.root), glyph: if d.icon == SIID_DRIVENET { "\u{E8CE}" } else { "\u{EDA2}" }, cap: d.cap,
    }));
    DRIVES.set(drives);
    // computers and their shares (#75); always there, like Explorer's: listing it is what asks the network
    v.push(NavItem { title: crate::network::label().into(), path: PathBuf::from(crate::network::NETWORK), glyph: "\u{E968}", cap: None });
    v.push(NavItem { title: t!("Подключить сетевой диск…", "Map network drive…", ja: "ネットワーク ドライブの割り当て…", pt: "Mapear unidade de rede…", zh: "映射网络驱动器…", es: "Conectar a unidad de red…", fr: "Connecter un lecteur réseau…", ko: "네트워크 드라이브 연결…").into(), path: PathBuf::from(MAPDRIVE), glyph: "\u{E710}", cap: None });
    for d in wsl_distros() {
        v.push(NavItem { path: PathBuf::from(format!(r"\\wsl.localhost\{d}\")), title: d, glyph: "\u{E756}", cap: None });
    }
    if !crate::sh::portable_devices().is_empty() {
        v.push(NavItem { title: crate::sh::PORTABLE.into(), path: PathBuf::from(crate::sh::PORTABLE), glyph: "\u{E8EA}", cap: None }); // cell phone glyph
    }
    NAV.with_borrow_mut(|n| *n = v);
    PIN_COUNT.set(pin_count);
}


/// Not a folder: the left-pane row that opens the "Map network drive" dialog.
pub const MAPDRIVE: &str = "::mapdrive";
pub fn nav_wnd() -> HWND { NAVWND.get() as HWND }

pub fn nav_path(i: usize) -> Option<PathBuf> {
    NAV.with_borrow(|n| n.get(i).map(|x| x.path.clone()).filter(|p| !p.as_os_str().is_empty()))
}

pub fn nav_dirty() {
    let h = NAVWND.get() as HWND;
    if !h.is_null() { unsafe { InvalidateRect(h, ptr::null(), 0) }; }
}

/// Chrome on top, the pane on the left (hidden when the window is narrow), the list takes the rest.
pub unsafe fn layout_children(cw: i32, ch: i32) {
    let (chrome, list) = ST.with(|c| c.try_borrow().map_or((ptr::null_mut(), ptr::null_mut()), |s| (s.tab, s.list)));
    let nav = NAVWND.get() as HWND;
    let (top, status) = (sc(CHROME_H), sc(STATUS_H));
    let nw = if cw > sc(760) { sc(NAV_W) } else { 0 };
    let h = (ch - top - status).max(0);
    MoveWindow(chrome, 0, 0, cw, top, 1);
    MoveWindow(nav, 0, top, nw, h, 1);
    MoveWindow(list, nw, top, cw - nw, h, 1);
    fit_columns(list);
}

/// The pane's scroll offset after moving by `by` px: never past the first or the last item.
fn nav_clamp(cur: i32, by: i32, content: i32, view: i32) -> i32 {
    (cur + by).min(content - view).max(0)
}

/// Height of everything in the pane, its margins included.
fn nav_content() -> i32 { NAV.with_borrow(|n| n.iter().map(nav_h).sum::<i32>()) + sc(16) }

/// Scrolls the pane by `by` px: it glides there, and another wheel turn adds to where it is going. Also keeps it inside
/// the list after the window grew or a drive left.
unsafe fn nav_scroll(hwnd: HWND, by: i32) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let (content, view) = (nav_content(), cr.bottom);
    let goal = nav_clamp(NAVGOAL.get(), by, content, view);
    let cur = nav_clamp(NAVSCROLL.get(), 0, content, view);
    let moved = NAVSCROLL.replace(cur) != cur;
    if moved { NAVPOS.set(cur as f32); }
    if (NAVGOAL.replace(goal) != goal) | moved { InvalidateRect(hwnd, ptr::null(), 0); }
}

/// Puts the pane at `to` px at once (the thumb is dragged: it must stay under the pointer).
unsafe fn nav_jump(hwnd: HWND, to: i32) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let s = nav_clamp(to, 0, nav_content(), cr.bottom);
    NAVGOAL.set(s);
    NAVPOS.set(s as f32);
    if NAVSCROLL.replace(s) != s { InvalidateRect(hwnd, ptr::null(), 0); }
}

/// ms since the pane's last frame of motion; a motion that starts counts one frame.
fn nav_dt() -> u64 {
    let t = now();
    NAVTICK.replace(Some(t)).map_or(16, |last| t.saturating_sub(last))
}

/// One frame of the pane's scroll towards its goal; true while it still moves. The hover moves on to the item that is
/// now under the pointer.
unsafe fn nav_glide(hwnd: HWND, cr: &RECT, dt: u64) -> bool {
    let goal = NAVGOAL.get();
    if NAVSCROLL.get() == goal { NAVPOS.set(goal as f32); return false; }
    let p = anim::follow(NAVPOS.get(), goal as f32, dt, 55.0);
    NAVPOS.set(p);
    NAVSCROLL.set(p.round() as i32);
    if NAVGRAB.get().is_none() {
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        ScreenToClient(hwnd, &mut at);
        if inside(cr, at.x, at.y) && !on_nav_bar(hwnd, at.x) { NAVHOT.set(nav_hit(at.y).map_or(-1, |i| i as i32)); }
    }
    NAVSCROLL.get() != goal
}

// ---------- the pane's scrollbar (#75): thin, painted like the rest of the pane, only when the items do not fit ----------

const BAR_W: i32 = 4; // the thumb at rest
const BAR_W_HOT: i32 = 8; // under the pointer or dragged
const BAR_HIT: i32 = 14; // the strip at the right edge that takes the pointer
const BAR_PAD: i32 = 4; // the track's gap to the top and bottom edges

/// The bar of a pane with client rect `cr`: (track top, track length, thumb top inside the track, thumb length).
/// None when everything fits.
fn nav_bar(cr: &RECT) -> Option<(i32, i32, i32, i32)> {
    let (top, track) = (sc(BAR_PAD), cr.bottom - 2 * sc(BAR_PAD));
    scrollbar::thumb(nav_content(), cr.bottom, NAVSCROLL.get(), track, sc(24)).map(|(at, len)| (top, track, at, len))
}

/// Whether x (client) is on the scrollbar strip of a pane that has a bar.
unsafe fn on_nav_bar(hwnd: HWND, x: i32) -> bool {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    x >= cr.right - sc(BAR_HIT) && nav_bar(&cr).is_some()
}

/// Paints the bar onto the pane's back buffer.
unsafe fn paint_nav_bar(dc: HDC, cr: &RECT) {
    let Some((top, track, at, len)) = nav_bar(cr) else { return };
    let (dragging, hot) = (NAVGRAB.get().is_some(), NAVBAR_HOT.get());
    let wide = dragging || hot;
    let bw = sc(if wide { BAR_W_HOT } else { BAR_W });
    let right = cr.right - sc(4); // clear of the hairline on the pane's edge
    if wide { fill(dc, rc(right - bw, top, right, top + track), mix(pal().bg, pal().text, 0.06), bw / 2); } // the track shows while in use
    let thumb = if dragging { mix(pal().text, pal().accent, 0.5) } else { mix(pal().bg, pal().text, if hot { 0.45 } else { 0.25 }) };
    fill(dc, rc(right - bw, top + at, right, top + at + len), thumb, bw / 2);
}

/// Mouse down on the bar: on the thumb a drag starts, in the track the pane moves a page towards the click.
unsafe fn nav_bar_down(hwnd: HWND, y: i32) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let Some((top, _, at, len)) = nav_bar(&cr) else { return };
    match scrollbar::page(y - top, at, len) {
        0 => { NAVGRAB.set(Some(y - top - at)); SetCapture(hwnd); InvalidateRect(hwnd, ptr::null(), 0); }
        dir => nav_scroll(hwnd, dir * (cr.bottom - sc(NAV_ROW)).max(sc(NAV_ROW))), // a page, keeping one row in sight
    }
}

/// The pointer moved while dragging the thumb: the pane follows it.
unsafe fn nav_bar_drag(hwnd: HWND, y: i32, grab: i32) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let Some((top, track, _, len)) = nav_bar(&cr) else { return };
    nav_jump(hwnd, scrollbar::offset_at(nav_content(), cr.bottom, track, len, y - top - grab));
}

/// Item under y (None over headings or empty space).
fn nav_hit(y: i32) -> Option<usize> {
    let mut top = sc(8) - NAVSCROLL.get();
    NAV.with_borrow(|n| {
        for (i, it) in n.iter().enumerate() {
            let hgt = nav_h(it);
            if y >= top && y < top + hgt { return (!it.path.as_os_str().is_empty()).then_some(i); }
            top += hgt;
        }
        None
    })
}

unsafe fn paint_nav(hwnd: HWND) {
    nav_scroll(hwnd, 0); // the window grew or a drive left: back inside the list
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    BUSY.set(false);
    let dt = nav_dt();
    let mut moving = nav_glide(hwnd, &cr, dt);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right.max(1), cr.bottom.max(1)));
    let old = SelectObject(dc, bmp);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &cr, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    let (f_txt, f_head, f_glyph, f_small) = (font(13, 400, ui_face()) as HFONT, font(12, 600, ui_face()) as HFONT, font(16, 400, winrust_common::style::icon_face()) as HFONT, font(11, 400, ui_face()) as HFONT);
    let of = SelectObject(dc, f_txt);
    // where we are = the deepest item that contains the current folder
    let cur = ST.with(|c| c.try_borrow().ok().map(|s| s.dir.to_string_lossy().to_lowercase())).unwrap_or_default();
    let hot = NAVHOT.get();
    let here_at = NAV.with_borrow(|n| {
        let here = n.iter().enumerate().filter(|(_, it)| !it.path.as_os_str().is_empty() && cur.starts_with(&it.path.to_string_lossy().to_lowercase())).max_by_key(|(_, it)| it.path.as_os_str().len()).map(|(i, _)| i)
            // \\server\share that is no mapped drive or WSL: under Network
            .or_else(|| n.iter().position(|it| crate::network::is_network(&it.path)).filter(|_| cur.starts_with(r"\\")));
        let mut y = sc(8) - NAVSCROLL.get();
        let mut here_at = None; // middle of the title line of where we are, in list px
        for (i, it) in n.iter().enumerate() {
            if it.path.as_os_str().is_empty() {
                SelectObject(dc, f_head);
                text(dc, &it.title.to_uppercase(), rc(sc(18), y + sc(6), cr.right - sc(8), y + sc(NAV_HEAD)), pal().dim, DT_LEFT);
                y += sc(NAV_HEAD);
                continue;
            }
            let hgt = nav_h(it);
            let r = rc(sc(8), y, cr.right - sc(8), y + hgt);
            let (th, ta) = (hv(5000 + i as i32, hot == i as i32), hv(6000 + i as i32, here == Some(i)));
            let p = press_t(5000 + i as i32);
            if th.max(ta) > 0.01 || p > 0.0 { fill(dc, r, mix(mix(mix(pal().bg, pal().hover, th), pal().active, ta), pal().accent, 0.3 * p), sc(10)); }
            if here == Some(i) { here_at = Some((y + NAVSCROLL.get()) as f32 + sc(NAV_ROW) as f32 / 2.0); }
            let line = rc(r.left, y, r.right, y + sc(NAV_ROW)); // the title line (a drive has its usage bar below it)
            SelectObject(dc, f_glyph);
            text(dc, it.glyph, rc(r.left + sc(10), line.top, r.left + sc(40), line.bottom), mix(pal().dim, pal().accent, ta), DT_CENTER);
            SelectObject(dc, f_txt);
            text(dc, &it.title, rc(r.left + sc(48), line.top, r.right - sc(8), line.bottom), mix(pal().dim, pal().text, ta.max(th)), DT_LEFT);
            if let Some((free, total)) = it.cap {
                // usage bar like Windows' "This PC": accent, red once the drive is more than 90 % full
                let used = 1.0 - free as f32 / total as f32;
                let bar = rc(r.left + sc(48), y + sc(30), r.right - sc(14), y + sc(34));
                fill(dc, bar, mix(pal().bg, pal().text, 0.12), sc(4));
                let fw = ((bar.right - bar.left) as f32 * used) as i32;
                fill(dc, rc(bar.left, bar.top, bar.left + fw.max(sc(4)), bar.bottom), if used > 0.9 { winrust_common::style::BAD } else { pal().accent }, sc(4));
                SelectObject(dc, f_small);
                let gb = |b: u64| b as f64 / 1_073_741_824.0;
                text(dc, &tf!("Свободно {} ГБ из {} ГБ", "{} GB free of {} GB", ja: "空き {} GB / {} GB", pt: "{} GB livres de {} GB", zh: "可用 {} GB，共 {} GB", es: "{} GB libres de {} GB", de: "{} GB frei von {} GB", fr: "{} Go libres sur {} Go", tr: "{} GB boş / {} GB", tw: "可用 {} GB，共 {} GB", format!("{:.0}", gb(free)), format!("{:.0}", gb(total))), rc(bar.left, bar.bottom + sc(1), r.right - sc(8), y + hgt - sc(2)), pal().dim, DT_LEFT);
            }
            y += hgt;
        }
        here_at
    });
    // the accent marker of where we are slides from the old item to the new one and stretches on the way, as in
    // Windows 11's navigation pane; it shows up in place the first time
    let ind = match (NAVIND.get(), here_at) {
        (Some(cur), Some(goal)) => Some(anim::follow(cur, goal, dt, 45.0)),
        (_, goal) => goal,
    };
    NAVIND.set(ind);
    if let (Some(c), Some(goal)) = (ind, here_at) {
        moving |= c != goal;
        let len = sc(16) as f32 + ((goal - c).abs() * 0.6).min(sc(30) as f32);
        let mid = c - NAVSCROLL.get() as f32;
        fill(dc, rc(sc(8), (mid - len / 2.0).round() as i32, sc(11), (mid + len / 2.0).round() as i32), pal().accent, sc(3));
    }
    if moving { BUSY.set(true); } else { NAVTICK.set(None); }
    paint_nav_bar(dc, &cr);
    fill(dc, rc(cr.right - 1, 0, cr.right, cr.bottom), pal().line, 0); // hairline between the pane and the list
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_txt, f_head, f_glyph, f_small] { DeleteObject(f); }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if BUSY.get() { SetTimer(hwnd, 4, 16, None); } else { KillTimer(hwnd, 4); }
    EndPaint(hwnd, &ps);
}

pub unsafe extern "system" fn nav_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
    let x = (lp & 0xFFFF) as i16 as i32;
    match m {
        WM_PAINT => paint_nav(h),
        WM_ERASEBKGND => return 1,
        WM_TIMER if wp == 4 => { InvalidateRect(h, ptr::null(), 0); }
        WM_MOUSEMOVE if NAVGRAB.get().is_some() => nav_bar_drag(h, y, NAVGRAB.get().unwrap_or(0)),
        WM_MOUSEMOVE => {
            let bar = on_nav_bar(h, x);
            let k = if bar { -1 } else { nav_hit(y).map_or(-1, |i| i as i32) }; // no row lights up under the bar
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            if (NAVHOT.replace(k) != k) | (NAVBAR_HOT.replace(bar) != bar) { InvalidateRect(h, ptr::null(), 0); }
        }
        WM_MOUSELEAVE => { NAVHOT.set(-1); NAVBAR_HOT.set(false); InvalidateRect(h, ptr::null(), 0); }
        WM_LBUTTONDOWN if on_nav_bar(h, x) => nav_bar_down(h, y),
        WM_LBUTTONUP if NAVGRAB.get().is_some() => { ReleaseCapture(); } // WM_CAPTURECHANGED ends the drag
        WM_CAPTURECHANGED => {
            if NAVGRAB.take().is_some() {
                let mut at = POINT { x: 0, y: 0 };
                GetCursorPos(&mut at);
                ScreenToClient(h, &mut at);
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(h, &mut cr);
                // still over the pane's bar: it stays wide, else it narrows again
                NAVBAR_HOT.set(at.y >= 0 && at.y < cr.bottom && at.x < cr.right && on_nav_bar(h, at.x));
                InvalidateRect(h, ptr::null(), 0);
            }
        }
        // one wheel notch (120) = two rows
        WM_MOUSEWHEEL => nav_scroll(h, -i32::from((wp >> 16) as u16 as i16) * sc(NAV_ROW * 2) / 120),
        WM_RBUTTONUP => {
            if let Some((i, path)) = nav_at(y).filter(|(_, p)| p.as_os_str() != MAPDRIVE) {
                let mut at = POINT { x: (lp & 0xFFFF) as i16 as i32, y };
                ClientToScreen(h, &mut at);
                crate::nav_menu(GetParent(h), path, (FIRST_PIN..FIRST_PIN + PIN_COUNT.get()).contains(&i), at);
            }
        }
        WM_LBUTTONDOWN => {
            if let Some(i) = nav_hit(y) {
                PRESS.set((5000 + i as i32, now()));
                InvalidateRect(h, ptr::null(), 0);
                PostMessageW(GetParent(h), WM_UI, 20, i as isize);
            }
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}

#[cfg(test)]
mod nav_tests {
    #[test]
    fn pane_scroll_stays_inside_the_list() {
        use super::nav_clamp;
        assert_eq!(nav_clamp(0, -50, 900, 400), 0);
        assert_eq!(nav_clamp(0, 50, 900, 400), 50);
        assert_eq!(nav_clamp(480, 50, 900, 400), 500);
        assert_eq!(nav_clamp(500, 0, 300, 400), 0); // everything fits
    }
}

#[cfg(test)]
mod rename_tests {
    use super::stem_utf16_len;

    #[test]
    fn selects_stem_for_files_and_full_name_for_dirs_and_dotfiles() {
        assert_eq!(stem_utf16_len("WORD1.exe", false), 5);
        assert_eq!(stem_utf16_len("archive.tar.gz", false), 11);
        assert_eq!(stem_utf16_len(".gitignore", false), 10);
        assert_eq!(stem_utf16_len("README", false), 6);
        assert_eq!(stem_utf16_len("v0.8.3", true), 6);
        assert_eq!(stem_utf16_len("新建文档.txt", false), 4);
    }
}
