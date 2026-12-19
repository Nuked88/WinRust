//! The file list's scrollbars in the palette. The native ones are near black on the dark theme whatever colours the
//! WinRust style has, so a thin bar painted like the left pane's sits on top of each: a sibling window over the native
//! bar, which the list (WS_CLIPSIBLINGS) then never paints over. The native bar keeps the scroll state; this one shows
//! it and drives it (drag the thumb, click the track for a page, the wheel goes to the list).
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use crate::ui::{fill, listbg, mix, pal, rc, sc, wheel_stop};
use std::{cell::{Cell, RefCell}, collections::HashMap};
use windows_sys::Win32::{Graphics::Gdi::*, UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent}};

const CLASS: &str = "RxListBar";
const PROP_V: &str = "RxListBarV";
const PROP_H: &str = "RxListBarH";
const OBJID_VSCROLL: i32 = -5;
const OBJID_HSCROLL: i32 = -6;
const INVISIBLE: u32 = 0x8000; // STATE_SYSTEM_INVISIBLE
const OFFSCREEN: u32 = 0x1_0000; // STATE_SYSTEM_OFFSCREEN
const THIN: i32 = 4; // the thumb at rest
const WIDE: i32 = 8; // under the pointer or dragged
const PAD: i32 = 3; // the track's gap to the bar's ends
const MIN_THUMB: i32 = 24;
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported under the enabled features

thread_local! {
    static REGISTERED: Cell<bool> = const { Cell::new(false) };
    static HOT: Cell<isize> = const { Cell::new(0) }; // the bar under the pointer
    static GRAB: Cell<Option<(isize, i32)>> = const { Cell::new(None) }; // the bar whose thumb is dragged, and where on the thumb it was taken
    static SEEN: RefCell<HashMap<isize, [i32; 8]>> = RefCell::new(HashMap::new()); // what each bar last showed: repaint only on a change
}

unsafe fn bar_of(list: HWND, vert: bool) -> HWND {
    GetPropW(list, w(if vert { PROP_V } else { PROP_H }).as_ptr()) as HWND
}

/// Puts the palette bars over `list`'s native scrollbars (again after a style change: they repaint in the new colours).
pub unsafe fn attach(list: HWND) {
    if crate::desk() { return; } // the desktop's icons never scroll
    let parent = GetParent(list);
    if parent.is_null() { return; }
    if !REGISTERED.replace(true) {
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: GetModuleHandleW(ptr::null()), lpszClassName: w(CLASS).as_ptr(), hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW), ..std::mem::zeroed() });
    }
    let style = GetWindowLongPtrW(list, GWL_STYLE);
    if style & WS_CLIPSIBLINGS as isize == 0 { SetWindowLongPtrW(list, GWL_STYLE, style | WS_CLIPSIBLINGS as isize); }
    for vert in [true, false] {
        let bar = bar_of(list, vert);
        if !bar.is_null() { InvalidateRect(bar, ptr::null(), 0); continue; }
        let id = if vert { 1 } else { 2 };
        let bar = CreateWindowExW(0, w(CLASS).as_ptr(), ptr::null(), WS_CHILD | WS_CLIPSIBLINGS, 0, 0, 0, 0, parent, id as _, GetModuleHandleW(ptr::null()), ptr::null());
        if bar.is_null() { continue; }
        SetWindowLongPtrW(bar, GWLP_USERDATA, list as isize);
        SetPropW(list, w(if vert { PROP_V } else { PROP_H }).as_ptr(), bar as _);
    }
    sync(list);
}

/// The list is going away: its bars too.
pub unsafe fn detach(list: HWND) {
    for vert in [true, false] {
        let bar = bar_of(list, vert);
        if bar.is_null() { continue; }
        RemovePropW(list, w(if vert { PROP_V } else { PROP_H }).as_ptr());
        SEEN.with_borrow_mut(|s| s.remove(&(bar as isize)));
        DestroyWindow(bar);
    }
}

/// The native bar of `list` in its parent's client coordinates; None while it is not shown.
unsafe fn native(list: HWND, vert: bool) -> Option<RECT> {
    if IsWindowVisible(list) == 0 { return None; }
    let mut sbi: SCROLLBARINFO = std::mem::zeroed();
    sbi.cbSize = size_of::<SCROLLBARINFO>() as u32;
    if GetScrollBarInfo(list, if vert { OBJID_VSCROLL } else { OBJID_HSCROLL }, &mut sbi) == 0 { return None; }
    if sbi.rgstate[0] & (INVISIBLE | OFFSCREEN) != 0 { return None; }
    let mut r = sbi.rcScrollBar;
    if r.right <= r.left || r.bottom <= r.top { return None; }
    MapWindowPoints(ptr::null_mut(), GetParent(list), &mut r as *mut RECT as *mut POINT, 2);
    Some(r)
}

/// (minimum, units in all, units in sight, position) of one of `list`'s scrollbars.
unsafe fn info(list: HWND, vert: bool) -> (i32, i32, i32, i32) {
    let mut si = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..std::mem::zeroed() };
    GetScrollInfo(list, if vert { SB_VERT } else { SB_HORZ }, &mut si);
    (si.nMin, si.nMax - si.nMin + 1, si.nPage as i32, si.nPos)
}

/// The track (its length inside the padding) and the thumb in it (top, length); None when there is nothing to scroll.
unsafe fn thumb_of(list: HWND, vert: bool) -> Option<(i32, i32, i32)> {
    let r = native(list, vert)?;
    let track = if vert { r.bottom - r.top } else { r.right - r.left } - 2 * sc(PAD);
    let (min, content, view, pos) = info(list, vert);
    crate::scrollbar::thumb(content, view, pos - min, track, sc(MIN_THUMB)).map(|(at, len)| (track, at, len))
}

/// Puts the bars where the native ones are and repaints the ones whose thumb moved. Called after anything that may scroll,
/// resize, show or hide the list; cheap when nothing changed.
pub unsafe fn sync(list: HWND) {
    let (v, hz) = (native(list, true), native(list, false));
    for vert in [true, false] {
        let bar = bar_of(list, vert);
        if bar.is_null() { continue; }
        let mut r = if vert { v } else { hz };
        if vert && let (Some(r), Some(hz)) = (r.as_mut(), hz) { r.bottom = r.bottom.max(hz.bottom); } // the corner between the two too
        let (min, content, view, pos) = info(list, vert);
        let key = r.map_or([0; 8], |r| [1, r.left, r.top, r.right, r.bottom, content, view, pos - min]);
        if SEEN.with_borrow_mut(|s| s.insert(bar as isize, key)) == Some(key) { continue; }
        let Some(r) = r else { ShowWindow(bar, SW_HIDE); continue };
        // right above the list in the z-order: over its native bar, under anything that was over the list before
        let prev = GetWindow(list, GW_HWNDPREV);
        let (after, z) = if prev == bar { (ptr::null_mut(), SWP_NOZORDER) } else if prev.is_null() { (HWND_TOP, 0) } else { (prev, 0) };
        SetWindowPos(bar, after, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW | z);
        InvalidateRect(bar, ptr::null(), 0);
    }
}

unsafe fn paint(h: HWND, list: HWND, vert: bool) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right.max(1), cr.bottom.max(1)));
    let old = SelectObject(dc, bmp);
    let bg = listbg();
    fill(dc, cr, bg, 0);
    if let Some((track, at, len)) = thumb_of(list, vert) {
        let grabbed = GRAB.get().is_some_and(|(b, _)| b == h as isize);
        let hot = grabbed || HOT.get() == h as isize;
        let thick = sc(if hot { WIDE } else { THIN });
        let mid = (if vert { cr.right } else { cr.bottom } - thick) / 2;
        let pad = sc(PAD);
        let span = |a: i32, b: i32| if vert { rc(mid, a, mid + thick, b) } else { rc(a, mid, b, mid + thick) };
        if hot { fill(dc, span(pad, pad + track), mix(bg, pal().text, 0.07), thick); } // the track shows while in use
        let c = if grabbed { mix(pal().text, pal().accent, 0.5) } else { mix(bg, pal().text, if hot { 0.5 } else { 0.3 }) };
        fill(dc, span(pad + at, pad + at + len), c, thick);
    }
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    EndPaint(h, &ps);
}

/// Pixels one scroll unit moves: a row in the details view, a column in the list view, else a pixel.
unsafe fn unit_px(list: HWND, vert: bool) -> i32 {
    let view = SendMessageW(list, LVM_GETVIEW, 0, 0) as u32;
    if (vert && view == LV_VIEW_DETAILS) || (!vert && view == LV_VIEW_LIST) {
        let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
        if SendMessageW(list, LVM_GETITEMRECT, 0, &mut r as *mut _ as isize) != 0 {
            return if vert { r.bottom - r.top } else { r.right - r.left }.max(1);
        }
    }
    1
}

/// Mouse down at `p` along the bar: on the thumb a drag starts, in the track the list moves a page towards it.
unsafe fn down(h: HWND, list: HWND, vert: bool, p: i32) {
    let Some((_, at, len)) = thumb_of(list, vert) else { return };
    wheel_stop(list);
    match crate::scrollbar::page(p - sc(PAD), at, len) {
        0 => { GRAB.set(Some((h as isize, p - sc(PAD) - at))); SetCapture(h); InvalidateRect(h, ptr::null(), 0); }
        dir => {
            let cmd = if dir < 0 { SB_PAGEUP } else { SB_PAGEDOWN };
            SendMessageW(list, if vert { WM_VSCROLL } else { WM_HSCROLL }, cmd as usize, 0);
            sync(list);
        }
    }
}

/// The thumb, taken `grab` px below its top, is dragged to `p`: the list follows.
unsafe fn drag(h: HWND, list: HWND, vert: bool, p: i32, grab: i32) {
    let Some((track, _, len)) = thumb_of(list, vert) else { return };
    let (min, content, view, pos) = info(list, vert);
    let goal = crate::scrollbar::offset_at(content, view, track, len, p - sc(PAD) - grab);
    let by = (goal - (pos - min)) * unit_px(list, vert);
    if by == 0 { return; }
    let (dx, dy) = if vert { (0, by) } else { (by, 0) };
    SendMessageW(list, LVM_SCROLL, dx as usize, dy as isize);
    sync(list);
    UpdateWindow(list);
    UpdateWindow(h);
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let list = GetWindowLongPtrW(h, GWLP_USERDATA) as HWND;
    let vert = GetWindowLongPtrW(h, GWLP_ID) == 1;
    let along = if vert { ((lp >> 16) & 0xFFFF) as i16 as i32 } else { (lp & 0xFFFF) as i16 as i32 };
    match m {
        WM_ERASEBKGND => 1,
        WM_PAINT if !list.is_null() => { paint(h, list, vert); 0 }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_MOUSEMOVE => {
            match GRAB.get() {
                Some((b, grab)) if b == h as isize => drag(h, list, vert, along, grab),
                _ => if HOT.replace(h as isize) != h as isize {
                    let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                    TrackMouseEvent(&mut tme);
                    InvalidateRect(h, ptr::null(), 0);
                },
            }
            0
        }
        WM_MOUSELEAVE => {
            if HOT.get() == h as isize { HOT.set(0); InvalidateRect(h, ptr::null(), 0); }
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if !list.is_null() => { down(h, list, vert, along); 0 }
        WM_LBUTTONUP => {
            if GRAB.get().is_some_and(|(b, _)| b == h as isize) { ReleaseCapture(); }
            0
        }
        WM_CAPTURECHANGED => {
            if GRAB.get().is_some_and(|(b, _)| b == h as isize) { GRAB.set(None); InvalidateRect(h, ptr::null(), 0); }
            0
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL if !list.is_null() => SendMessageW(list, m, wp, lp), // the list's own (eased) scrolling
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
