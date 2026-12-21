//! A right-click menu in the WinRust style for any app: the native popup menu (keyboard, submenus, accessibility stay
//! Windows' own), its rows drawn by us in the palette of the chosen style. The owner window is subclassed only while the
//! menu is open, so a caller needs no WM_MEASUREITEM / WM_DRAWITEM handling of its own.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::style::{Style, icon_face, mix, pal, style, ui_face};
use std::{cell::{Cell, RefCell}, ptr};
use windows_sys::Win32::{Foundation::*, Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*}, System::Threading::GetCurrentThreadId, UI::{Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU}, Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass}, WindowsAndMessaging::*}};

/// One row of a menu.
pub enum Item {
    /// `glyph`: a Segoe Fluent Icons character or "". `off`: shown greyed, not pickable.
    Text { label: String, glyph: &'static str, checked: bool, off: bool },
    Sep,
    Sub { label: String, glyph: &'static str, items: Vec<Item> },
}

impl Item {
    pub fn text(label: impl Into<String>) -> Self { Item::Text { label: label.into(), glyph: "", checked: false, off: false } }
    pub fn glyph(mut self, g: &'static str) -> Self {
        match &mut self { Item::Text { glyph, .. } | Item::Sub { glyph, .. } => *glyph = g, Item::Sep => {} }
        self
    }
    pub fn checked(mut self, on: bool) -> Self {
        if let Item::Text { checked, .. } = &mut self { *checked = on; }
        self
    }
    pub fn off(mut self, yes: bool) -> Self {
        if let Item::Text { off, .. } = &mut self { *off = yes; }
        self
    }
    pub fn sub(label: impl Into<String>, items: Vec<Item>) -> Self { Item::Sub { label: label.into(), glyph: "", items } }
}

struct Row {
    label: Vec<u16>,
    glyph: &'static str,
    checked: bool,
    off: bool,
    sep: bool,
    sub: bool,
}

thread_local! {
    static ROWS: RefCell<Vec<Box<Row>>> = const { RefCell::new(Vec::new()) }; // alive while the menu is open
    static SHAPED: RefCell<Vec<(usize, i32, i32)>> = const { RefCell::new(Vec::new()) }; // popups already given round corners
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
}

fn sc(v: i32) -> i32 { (v as f32 * SCALE.get()).round() as i32 }
fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

/// Appends `items` to `m`; ids count the pickable rows depth first from 1, so the caller's own list maps 1:1.
unsafe fn build(m: HMENU, items: &[Item], next: &mut usize) {
    for it in items {
        let (row, id, sub) = match it {
            Item::Sep => (Row { label: vec![0], glyph: "", checked: false, off: false, sep: true, sub: false }, 0, ptr::null_mut()),
            Item::Text { label, glyph, checked, off } => {
                *next += 1;
                (Row { label: w(label), glyph, checked: *checked, off: *off, sep: false, sub: false }, *next, ptr::null_mut())
            }
            Item::Sub { label, glyph, items } => {
                let sub = CreatePopupMenu();
                build(sub, items, next);
                (Row { label: w(label), glyph, checked: false, off: false, sep: false, sub: true }, 0, sub)
            }
        };
        let row = Box::new(row);
        let data = &*row as *const Row as usize;
        let mut flags = MF_OWNERDRAW;
        if row.sep { flags |= MF_SEPARATOR; }
        if row.off { flags |= MF_GRAYED; }
        if !sub.is_null() { flags |= MF_POPUP; }
        ROWS.with_borrow_mut(|v| v.push(row));
        AppendMenuW(m, flags, if sub.is_null() { id } else { sub as usize }, data as *const u16);
        // MF_OWNERDRAW keeps the last argument as the item data
    }
}

/// Opens the menu at screen point (x, y) for `owner` and waits; the index (from 0) of the picked row, counted depth
/// first over the pickable rows, or None when it was dismissed.
///
/// # Safety
/// `owner` must be a window of the calling thread; it is subclassed while the menu is open.
pub unsafe fn show(owner: HWND, items: &[Item], x: i32, y: i32) -> Option<usize> {
    let dc = GetDC(ptr::null_mut());
    SCALE.set(GetDeviceCaps(dc, LOGPIXELSY as i32) as f32 / 96.0);
    ReleaseDC(ptr::null_mut(), dc);
    let m = CreatePopupMenu();
    let mut n = 0;
    build(m, items, &mut n);
    let bg = CreateSolidBrush(pal().bg);
    let info = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND | MIM_APPLYTOSUBMENUS, hbrBack: bg, ..std::mem::zeroed() };
    SetMenuInfo(m, &info);
    SetWindowSubclass(owner, Some(sub_proc), 0x57524D, 0);
    SetForegroundWindow(owner); // else a click elsewhere does not close it
    let id = TrackPopupMenuEx(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, x, y, owner, ptr::null());
    RemoveWindowSubclass(owner, Some(sub_proc), 0x57524D);
    DestroyMenu(m);
    DeleteObject(bg as HGDIOBJ);
    ROWS.with_borrow_mut(Vec::clear);
    SHAPED.with_borrow_mut(Vec::clear);
    (id > 0).then(|| id as usize - 1)
}

fn ours<'a>(ctl: u32, data: usize) -> Option<&'a Row> {
    if ctl != ODT_MENU { return None; }
    let p = ROWS.with_borrow(|v| v.iter().map(|r| &**r as *const Row).find(|&p| p as usize == data))?;
    Some(unsafe { &*p }) // boxed: stays put until `show` clears the list, after the menu is gone
}

unsafe fn font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(-sc(px), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, w(face).as_ptr())
}

unsafe fn fill(dc: HDC, r: RECT, c: u32, round: i32) {
    let b = CreateSolidBrush(c);
    if round <= 0 {
        FillRect(dc, &r, b);
    } else {
        let (ob, op) = (SelectObject(dc, b as HGDIOBJ), SelectObject(dc, GetStockObject(NULL_PEN)));
        RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, round, round);
        SelectObject(dc, ob);
        SelectObject(dc, op);
    }
    DeleteObject(b as HGDIOBJ);
}

unsafe fn glyph_text(dc: HDC, s: &str, mut r: RECT, c: u32) {
    if s.is_empty() { return; }
    SetTextColor(dc, c);
    let s = w(s);
    DrawTextW(dc, s.as_ptr(), -1, &mut r, DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
}

/// The dark theme frames a menu with a thin square rectangle: a round region two pixels in takes it off, and DWM is
/// told the window has no border. Every popup of this thread (#32768) is one of the menu's windows; they are returned.
/// Windows 98 keeps the popup square: `frame98` draws its raised frame.
unsafe fn shape() -> Vec<HWND> {
    unsafe extern "system" fn visit(h: HWND, lp: LPARAM) -> i32 {
        let mut class = [0u16; 8];
        let n = GetClassNameW(h, class.as_mut_ptr(), class.len() as i32);
        if n == 6 && class[..6] == *"#32768".encode_utf16().collect::<Vec<_>>() { (*(lp as *mut Vec<HWND>)).push(h); }
        1
    }
    let mut found: Vec<HWND> = Vec::new();
    EnumThreadWindows(GetCurrentThreadId(), Some(visit), &mut found as *mut _ as LPARAM);
    for &h in &found {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut r);
        let (wd, ht) = (r.right - r.left, r.bottom - r.top);
        if wd < 8 || ht < 8 || SHAPED.with_borrow(|s| s.contains(&(h as usize, wd, ht))) { continue; }
        const BORDER_COLOR: u32 = 34; // DWMWA_BORDER_COLOR
        const COLOR_NONE: u32 = 0xFFFF_FFFE;
        DwmSetWindowAttribute(h, BORDER_COLOR, &COLOR_NONE as *const u32 as *const _, 4);
        let d = sc(16);
        SetWindowRgn(h, if style() == Style::Win98 { CreateRectRgn(2, 2, wd - 2, ht - 2) } else { CreateRoundRectRgn(2, 2, wd - 1, ht - 1, d, d) }, TRUE); // the window owns the region
        SHAPED.with_borrow_mut(|s| s.push((h as usize, wd, ht)));
    }
    found
}

/// Windows 98 (#101): a menu is a raised window. The popup has no paint of ours, so the frame is drawn with every row, in
/// the row's own DC (the client area of the popup showing `menu`), just inside the two pixels `shape` cut away.
unsafe fn frame98(dc: HDC, menu: HMENU, popups: &[HWND]) {
    if style() != Style::Win98 { return; }
    let Some(&h) = popups.iter().find(|&&h| SendMessageW(h, MN_GETHMENU, 0, 0) == menu as isize) else { return };
    let (mut r, mut o): (RECT, POINT) = (std::mem::zeroed(), std::mem::zeroed());
    GetWindowRect(h, &mut r);
    ClientToScreen(h, &mut o); // where the client area starts inside the window
    let (ox, oy) = (o.x - r.left, o.y - r.top);
    crate::style::frame(dc, RECT { left: 2 - ox, top: 2 - oy, right: r.right - r.left - 2 - ox, bottom: r.bottom - r.top - 2 - oy }, 0);
}

unsafe extern "system" fn sub_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match m {
        WM_MEASUREITEM => {
            let mi = &mut *(lp as *mut MEASUREITEMSTRUCT);
            let Some(r) = ours(mi.CtlType, mi.itemData) else { return DefSubclassProc(h, m, wp, lp) };
            if r.sep {
                (mi.itemWidth, mi.itemHeight) = (0, sc(9) as u32);
                return 1;
            }
            let dc = GetDC(h);
            let f = font(14, 400, ui_face());
            let old = SelectObject(dc, f as HGDIOBJ);
            let mut ext: SIZE = std::mem::zeroed();
            GetTextExtentPoint32W(dc, r.label.as_ptr(), r.label.len() as i32 - 1, &mut ext);
            SelectObject(dc, old);
            DeleteObject(f as HGDIOBJ);
            ReleaseDC(h, dc);
            (mi.itemWidth, mi.itemHeight) = ((ext.cx + sc(80)) as u32, sc(34) as u32);
            1
        }
        WM_DRAWITEM => {
            let di = &*(lp as *const DRAWITEMSTRUCT);
            let Some(row) = ours(di.CtlType, di.itemData) else { return DefSubclassProc(h, m, wp, lp) };
            let popups = shape();
            let (dc, r) = (di.hDC, di.rcItem);
            let p = pal();
            fill(dc, r, p.bg, 0);
            if row.sep {
                let y = (r.top + r.bottom) / 2;
                if crate::style::bevels() {
                    crate::style::etched(dc, r.left + sc(12), y, r.right - r.left - 2 * sc(12), true); // classic: an etched rule
                } else {
                    fill(dc, RECT { left: r.left + sc(12), top: y, right: r.right - sc(12), bottom: y + 1 }, p.line, 0);
                }
                frame98(dc, di.hwndItem as HMENU, &popups);
                return 1;
            }
            if di.itemState & ODS_SELECTED != 0 && !row.off {
                fill(dc, RECT { left: r.left + sc(4), top: r.top + sc(1), right: r.right - sc(4), bottom: r.bottom - sc(1) }, p.hover, sc(8));
            }
            let ink = if row.off { mix(p.bg, p.dim, 0.55) } else { p.text };
            SetBkMode(dc, TRANSPARENT as i32);
            let (ft, fg) = (font(14, 400, ui_face()), font(15, 400, icon_face()));
            let old = SelectObject(dc, fg as HGDIOBJ);
            let icon = RECT { left: r.left + sc(12), right: r.left + sc(36), ..r };
            let right = RECT { left: r.right - sc(32), right: r.right - sc(8), ..r };
            if row.checked {
                glyph_text(dc, "\u{E73E}", if row.glyph.is_empty() { icon } else { right }, p.accent);
            }
            if !(row.checked && row.glyph.is_empty()) { glyph_text(dc, row.glyph, icon, if row.off { ink } else { p.dim }); }
            if row.sub { glyph_text(dc, "\u{E76C}", right, p.dim); }
            SelectObject(dc, ft as HGDIOBJ);
            SetTextColor(dc, ink);
            let mut b = RECT { left: r.left + sc(44), right: r.right - sc(34), ..r };
            DrawTextW(dc, row.label.as_ptr(), -1, &mut b, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
            SelectObject(dc, old);
            DeleteObject(ft as HGDIOBJ);
            DeleteObject(fg as HGDIOBJ);
            frame98(dc, di.hwndItem as HMENU, &popups);
            if row.sub { ExcludeClipRect(dc, r.left, r.top, r.right, r.bottom); } // no system arrow over ours
            1
        }
        _ => DefSubclassProc(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_count_pickable_rows_depth_first() {
        unsafe {
            let items = vec![Item::text("a"), Item::Sep, Item::sub("s", vec![Item::text("b"), Item::text("c")]), Item::text("d")];
            let m = CreatePopupMenu();
            let mut n = 0;
            build(m, &items, &mut n);
            assert_eq!(n, 4);
            assert_eq!(GetMenuItemID(m, 0), 1);
            assert_eq!(GetMenuItemID(m, 1), 0); // the separator
            let sub = GetSubMenu(m, 2);
            assert_eq!((GetMenuItemID(sub, 0), GetMenuItemID(sub, 1)), (2, 3));
            assert_eq!(GetMenuItemID(m, 3), 4);
            DestroyMenu(m);
            ROWS.with_borrow_mut(Vec::clear);
        }
    }
}
