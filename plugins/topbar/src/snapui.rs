//! topbar: Snap Assist (#78). While a window is dragged, a timer follows the pointer: inside a drop zone (snapzone.rs)
//! a translucent preview shows where the window would land, and letting go there snaps it to exactly that rectangle.
//! After a half or a quarter, a picker in the part of the screen that is still free offers the other open windows.
//! Both windows live only as long as they are needed: the preview from the start of a drag until it has faded out,
//! the picker until a window is picked or it is dismissed. Neither is made where Windows snaps windows itself
//! (Explorer is the shell): see `native`.
//! (shares main.rs's items through `super::*`)

use super::*;
use snapzone::{R4, Zone};

const TICK: usize = 1;
const DRAG_MS: u32 = 30; // following the pointer during a drag
const FADE_MS: u32 = 15; // while the preview fades in or out
const WATCH_MS: u32 = 200; // the picker looks after its windows and the foreground
const RIM: f32 = 0.85; // the preview's alpha on its rim
const FILL: f32 = 0.28; // ... and inside it
const GONE: u32 = WM_APP + 78; // the picker to itself: it was deactivated

/// The drag in progress.
#[derive(Clone, Copy)]
struct Drag {
    w: HWND,
    start: R4, // its window rectangle when the drag began
    zone: Option<(Zone, R4)>, // the zone at the last tick, with the work area of the pointer's monitor
    seen: u64, // when that tick was
    lost: bool, // the window left its move loop and no end event came: no longer followed
}

/// The preview window.
#[derive(Clone, Copy)]
struct Ghost {
    hwnd: HWND,
    alpha: f32,
    on: bool, // fading in (the pointer is in a zone) or out
    shown: bool,
    fast: bool, // the timer runs at the fade's pace
    t: u64, // the last fade step
    at: R4, // the rectangle its picture was drawn for
    dc: HDC, // the picture: a premultiplied 32-bit DIB, kept for the fade
    bmp: HBITMAP,
    old: HGDIOBJ,
}

/// The window picker.
struct Pick {
    hwnd: HWND,
    wins: Vec<HWND>, // the windows on offer, the most recently used first
    rects: Vec<RECT>, // their cards
    ids: Vec<Option<thumbs::Thumbnail>>,
    sel: usize,
    hover: Option<usize>,
    press: Option<(HWND, bool)>, // the card the button went down on (its window), and whether on its close box
    area: Zone, // the free part a pick goes to
    work: R4,
    done: u8, // the quarters filled in this round (bits of snapzone::QUADS)
    placed: Vec<HWND>, // the windows that fill them, the last one snapped at the end
    pt: Option<(i32, i32)>, // the pointer when the cards were laid out: until it really moves it picks nothing (as SW_PT)
    front: bool, // the picker got the foreground: losing it dismisses
    was: HWND, // the foreground window when it did not
}

thread_local! {
    static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
    static GHOST: Cell<Option<Ghost>> = const { Cell::new(None) };
    static PICK: RefCell<Option<Pick>> = const { RefCell::new(None) };
    static NATIVE: Cell<Option<bool>> = const { Cell::new(None) }; // Windows snaps by itself; None = not looked yet
    static CLASSES: Cell<bool> = const { Cell::new(false) };
}

fn q(r: RECT) -> R4 {
    [r.left, r.top, r.right, r.bottom]
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn window_rect(w: HWND) -> RECT {
    let mut r: RECT = zeroed();
    GetWindowRect(w, &mut r);
    r
}

unsafe fn classes() {
    if CLASSES.replace(true) {
        return;
    }
    let hi = GetModuleHandleW(null());
    let (g, p) = (wide("topbar_snap"), wide("topbar_snap_pick"));
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(ghost_proc), hInstance: hi, lpszClassName: g.as_ptr(), ..zeroed() });
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(pick_proc), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: p.as_ptr(), ..zeroed() });
}

/// A window the drop zones are for: top-level and resizable. Dialogs, fixed-size windows and MDI children stay as
/// they are dropped.
unsafe fn can_snap(w: HWND) -> bool {
    let st = GetWindowLongW(w, GWL_STYLE) as u32;
    IsWindowVisible(w) != 0 && st & WS_THICKFRAME != 0 && st & WS_CHILD == 0
}

/// Does Windows snap dragged windows itself? It does while Explorer is the shell and "Snap windows" is on: its own
/// preview and suggestions are at work then, and ours on top would double them. A guess at first; `drag_end` corrects
/// it by what a drop on the screen edge shows.
unsafe fn native() -> bool {
    NATIVE.get().unwrap_or_else(|| {
        let mut on = 0i32;
        SystemParametersInfoW(SPI_GETWINARRANGING, 0, &mut on as *mut _ as *mut _, 0);
        let n = on != 0 && !find_other("Shell_TrayWnd").is_null();
        NATIVE.set(Some(n));
        n
    })
}

/// IsWindowArranged: did Windows itself snap this window? Looked up by name: Windows 10 before 1903 lacks it and
/// cannot tell (None).
unsafe fn arranged(w: HWND) -> Option<bool> {
    let f = GetProcAddress(GetModuleHandleW(wide("user32.dll").as_ptr()), b"IsWindowArranged\0".as_ptr())?;
    Some(std::mem::transmute::<_, unsafe extern "system" fn(HWND) -> i32>(f)(w) != 0)
}

/// The zone under the pointer with its monitor's work area, and whether the pointer is on the last pixel of an
/// outer screen edge. The top band is shallow: a window parked under the top edge must not maximize. So is a band on
/// the way to another monitor.
unsafe fn pointer_zone() -> (Option<(Zone, R4)>, bool) {
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
        return (None, false);
    }
    let (m, a) = (q(mi.rcMonitor), q(mi.rcWork));
    let shared = if GetSystemMetrics(SM_CMONITORS) > 1 { snapzone::shared_edges(m, &monitors()) } else { [false; 3] };
    let band = |i: usize, d: i32| sc(if shared[i] { 6 } else { d });
    let corner = sc(64).min((a[2] - a[0]) / 4).min((a[3] - a[1]) / 4);
    let z = snapzone::zone_at(a, (pt.x, pt.y), [band(0, 20), band(1, 8), band(2, 20)], corner);
    (z.map(|z| (z, a)), snapzone::hard_edge(m, (pt.x, pt.y), shared))
}

/// A drag begins (EVENT_SYSTEM_MOVESIZESTART): remember where the window was and start following the pointer.
pub(super) unsafe fn drag_start(w: HWND) {
    DRAG.set(None);
    close_picker(false); // what it offered belongs to the layout before this drag
    if !can_snap(w) {
        return;
    }
    DRAG.set(Some(Drag { w, start: q(window_rect(w)), zone: None, seen: 0, lost: false }));
    if native() {
        ghost_close();
        return; // Windows shows its own preview
    }
    // a preview still fading out from the last drag is taken over
    let Some(mut g) = GHOST.get().or_else(|| ghost_new()) else { return };
    (g.on, g.fast, g.t) = (false, false, now_ms());
    GHOST.set(Some(g));
    SetTimer(g.hwnd, TICK, DRAG_MS, None);
}

/// The drag is over (EVENT_SYSTEM_MOVESIZEEND): the zone the window was let go in, with the work area it belongs to.
/// None when nothing is to snap: a resize, a window that cannot snap, or one Windows has snapped itself.
pub(super) unsafe fn drag_end(w: HWND) -> Option<(Zone, R4)> {
    let d = DRAG.take();
    if let Some(mut g) = GHOST.get() {
        if g.alpha <= 0.0 {
            ghost_close(); // nothing on screen: gone at once
        } else {
            g.on = false; // the timer fades it out and then closes it
            GHOST.set(Some(g));
        }
    }
    let d = d.filter(|d| d.w == w && can_snap(w) && IsZoomed(w) == 0)?;
    if !snapzone::moved(d.start, q(window_rect(w))) {
        return None;
    }
    let by_windows = arranged(w);
    if by_windows == Some(true) {
        NATIVE.set(Some(true)); // Windows put it there: the rest is its business too
        return None;
    }
    let (here, hard) = pointer_zone();
    // what was previewed, if the preview is fresh; the timer may not have run at all in a quick drag
    let zone = d.zone.filter(|_| now_ms().saturating_sub(d.seen) < 100).or(here);
    if native() {
        if !hard || by_windows.is_none() {
            return None;
        }
        NATIVE.set(Some(false)); // dropped on the very edge and Windows left it alone: snapping is ours after all
    }
    zone
}

/// Puts window `w` on zone `z` of work area `a`: its visible frame exactly on the rectangle that was previewed.
/// `raise`: also above the other windows, without activating it.
pub(super) unsafe fn place(w: HWND, z: Zone, a: R4, raise: bool) {
    if z == Zone::Top {
        ShowWindow(w, SW_MAXIMIZE);
        return;
    }
    if IsZoomed(w) != 0 {
        ShowWindow(w, SW_SHOWNOACTIVATE); // a maximized window keeps its size whatever it is told
    }
    let target = snapzone::zone_rect(a, z);
    // once more if the frame missed: on a monitor of another DPI the window resizes itself on arrival, borders and all
    for again in [false, true] {
        let fr = q(frame(w));
        if again && fr == target {
            break;
        }
        let o = snapzone::outer(target, q(window_rect(w)), fr, sc(16));
        SetWindowPos(w, HWND_TOP, o[0], o[1], o[2] - o[0], o[3] - o[1], SWP_NOACTIVATE | if raise { 0 } else { SWP_NOZORDER });
    }
}

// ---------- the preview ----------

unsafe fn ghost_new() -> Option<Ghost> {
    classes();
    // click-through and never active: the drag under it must not notice it
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    let hwnd = CreateWindowExW(ex, wide("topbar_snap").as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), GetModuleHandleW(null()), null());
    (!hwnd.is_null()).then_some(Ghost { hwnd, alpha: 0.0, on: false, shown: false, fast: false, t: 0, at: [0; 4], dc: null_mut(), bmp: null_mut(), old: null_mut() })
}

unsafe fn ghost_free(g: &mut Ghost) {
    if !g.dc.is_null() {
        SelectObject(g.dc, g.old);
        DeleteObject(g.bmp);
        DeleteDC(g.dc);
    }
    (g.dc, g.bmp, g.old) = (null_mut(), null_mut(), null_mut());
}

unsafe fn ghost_close() {
    if let Some(mut g) = GHOST.take() {
        KillTimer(g.hwnd, TICK);
        ghost_free(&mut g);
        DestroyWindow(g.hwnd);
    }
}

/// The preview's picture for rectangle `at`: the accent colour, light inside a stronger rim, as a 32-bit DIB with
/// premultiplied alpha. Worked out by hand, and only along the outline: the inside is one colour, and filling half a
/// 4K screen through GDI+ would stall this thread (and, through the drag's mouse hook, the pointer) for a moment.
unsafe fn ghost_draw(g: &mut Ghost, at: R4) -> bool {
    ghost_free(g);
    let (w, h) = (at[2] - at[0], at[3] - at[1]);
    if w < 4 || h < 4 {
        return false;
    }
    let screen = GetDC(null_mut());
    let dc = CreateCompatibleDC(screen);
    ReleaseDC(null_mut(), screen);
    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..zeroed() };
    let mut bits: *mut std::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        DeleteDC(dc);
        return false;
    }
    let old = SelectObject(dc, bmp);
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
    let c = pal().accent;
    let pixel = |alpha: f32| {
        let a = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
        a << 24 | ((c & 255) * a / 255) << 16 | ((c >> 8 & 255) * a / 255) << 8 | ((c >> 16 & 255) * a / 255)
    };
    px.fill(pixel(FILL));
    let (rim, rad) = (sc(2).max(1), rr(16) as f32); // square styles: square corners
    let band = (rim + rad.ceil() as i32 + 1).min(w / 2).min(h / 2); // everything that is not plain inside lies this near an edge
    for y in 0..h {
        let across = y < band || y >= h - band;
        let xs = if across { (0..w).chain(0..0) } else { (0..band).chain(w - band..w) };
        for x in xs {
            px[(y * w + x) as usize] = pixel(snapzone::preview_alpha(w, h, rad, rim, (x, y), RIM, FILL));
        }
    }
    (g.dc, g.bmp, g.old, g.at) = (dc, bmp, old, at);
    true
}

/// Hands the picture to the layered window at the fade's current alpha.
unsafe fn ghost_present(g: &mut Ghost) {
    if g.dc.is_null() {
        return;
    }
    let (dst, size, src) = (POINT { x: g.at[0], y: g.at[1] }, SIZE { cx: g.at[2] - g.at[0], cy: g.at[3] - g.at[1] }, POINT { x: 0, y: 0 });
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (ease(g.alpha) * 255.0) as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
    UpdateLayeredWindow(g.hwnd, null_mut(), &dst, &size, g.dc, &src, 0, &blend, ULW_ALPHA);
    if !g.shown {
        SetWindowPos(g.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        g.shown = true;
    }
}

/// Is `w` still inside the modal move / size loop? The end event can be lost (the window closed in mid-drag, its app
/// hung), and no preview may stay on screen then.
unsafe fn dragging(w: HWND) -> bool {
    if IsWindow(w) == 0 {
        return false;
    }
    let mut gi: GUITHREADINFO = zeroed();
    gi.cbSize = size_of::<GUITHREADINFO>() as u32;
    if GetGUIThreadInfo(GetWindowThreadProcessId(w, null_mut()), &mut gi) != 0 {
        return gi.flags & GUI_INMOVESIZE != 0 && gi.hwndMoveSize == w;
    }
    GetAsyncKeyState(VK_LBUTTON as i32) < 0 || GetAsyncKeyState(VK_RBUTTON as i32) < 0 // not told: a button is still held
}

/// The zone the dragged window would snap to now. None while it is being resized or has not moved yet.
unsafe fn live_zone(d: &Drag) -> Option<(Zone, R4)> {
    if snapzone::moved(d.start, q(window_rect(d.w))) { pointer_zone().0 } else { None }
}

/// The timer of the preview window: follows the pointer while the drag lasts, fades the preview, and closes the
/// window once the drag is over and nothing is left on screen.
unsafe fn ghost_tick(h: HWND) {
    let Some(mut g) = GHOST.get().filter(|g| g.hwnd == h) else {
        KillTimer(h, TICK);
        return;
    };
    let mut redraw = false;
    g.on = false; // on only while a drag that is still followed has the pointer in a zone
    if let Some(mut d) = DRAG.get().filter(|d| !d.lost) {
        if dragging(d.w) {
            (d.zone, d.seen) = (live_zone(&d), now_ms());
            if let Some((z, a)) = d.zone {
                let at = snapzone::inset(snapzone::zone_rect(a, z), sc(6));
                redraw = g.at != at || g.dc.is_null();
                g.on = !redraw || ghost_draw(&mut g, at);
            }
        } else {
            // only the preview goes: should the end event still come, the drop snaps by where the pointer is then
            (d.zone, d.lost) = (None, true);
        }
        DRAG.set(Some(d));
    }
    let now = now_ms();
    let dt = now.saturating_sub(g.t).min(50) as f32; // a late tick must not make the fade jump
    g.t = now;
    let before = g.alpha;
    g.alpha = snapzone::fade(g.alpha, g.on, dt, 140.0, 110.0);
    if g.alpha > 0.0 && (redraw || g.alpha != before) {
        ghost_present(&mut g);
    }
    if g.alpha <= 0.0 && !g.on {
        if g.shown {
            ShowWindow(h, SW_HIDE);
            g.shown = false;
        }
        ghost_free(&mut g); // a half of a large screen is megabytes: not kept while nothing shows
        if DRAG.get().is_none_or(|d| d.lost) {
            GHOST.set(Some(g));
            ghost_close();
            return;
        }
    }
    let fast = g.alpha != if g.on { 1.0 } else { 0.0 };
    if fast != g.fast {
        g.fast = fast;
        SetTimer(h, TICK, if fast { FADE_MS } else { DRAG_MS }, None);
    }
    GHOST.set(Some(g));
}

unsafe extern "system" fn ghost_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wp == TICK => ghost_tick(h),
        WM_NCHITTEST => return HTTRANSPARENT as isize,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}

// ---------- the picker ----------

/// A window that can be offered for a free part: on screen, resizable, answering, and not a full-screen app.
unsafe fn fits(w: HWND) -> bool {
    if IsWindow(w) == 0 || IsIconic(w) != 0 || IsHungAppWindow(w) != 0 || !can_snap(w) {
        return false;
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
        return false;
    }
    let caption = GetWindowLongW(w, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION;
    IsZoomed(w) != 0 || !covers_monitor(window_rect(w), mi.rcMonitor, caption, false)
}

/// The windows with a button on the bar, front to back.
unsafe fn listed() -> Vec<HWND> {
    let mut v: Vec<HWND> = Vec::new();
    EnumWindows(Some(collect), &mut v as *mut _ as LPARAM);
    v
}

/// The quarters of work area `a` where the window in front already fills a half or a quarter, and those windows:
/// what is tiled and in view is not free, and is not offered for another place. `skip`: the windows of this round.
unsafe fn tiled_now(a: R4, skip: &[HWND]) -> (u8, Vec<HWND>) {
    let frames: Vec<(HWND, R4)> = listed().into_iter().filter(|&w| IsIconic(w) == 0).map(|w| (w, q(frame(w)))).collect();
    let (mut taken, mut there) = (0u8, Vec::new());
    for bit in snapzone::QUADS {
        let (x, y) = snapzone::quad_center(a, bit);
        let front = frames.iter().find(|(_, f)| x >= f[0] && x < f[2] && y >= f[1] && y < f[3]);
        if let Some(&(w, _)) = front.filter(|(w, f)| !skip.contains(w) && snapzone::tiled(*f, a, sc(12)).is_some_and(|z| snapzone::quads(z) & bit != 0)) {
            taken |= bit;
            there.push(w);
        }
    }
    (taken, there)
}

/// Sets the picker up for the next free part after a window landed in `last`: its place, the windows on offer and
/// their cards. False when the layout is complete or no window is left to offer.
unsafe fn offer(p: &mut Pick, last: Zone) -> bool {
    let (taken, there) = tiled_now(p.work, &p.placed);
    let Some(area) = snapzone::next_area(p.done | taken, last) else { return false };
    // most recently used first, always-on-top overlays last (as Alt+Tab orders them)
    let tiers: Vec<(HWND, bool)> = listed().into_iter().map(|w| (w, GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0)).collect();
    let wins: Vec<HWND> = alt_order::switcher_order(&tiers, None).into_iter().filter(|w| !p.placed.contains(w) && !there.contains(w) && fits(*w)).collect();
    if wins.is_empty() {
        return false;
    }
    if p.hwnd.is_null() {
        classes();
        // activatable (unlike the bar's other popups): the arrow keys and Enter go to it, and losing the focus dismisses it
        p.hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, wide("topbar_snap_pick").as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), GetModuleHandleW(null()), null());
        if p.hwnd.is_null() {
            return false;
        }
    }
    (p.area, p.wins, p.sel) = (area, wins, 0);
    layout(p);
    true
}

/// Sizes the picker for its windows, centered in the free part, and puts the live previews on the cards.
unsafe fn layout(p: &mut Pick) {
    let r = snapzone::zone_rect(p.work, p.area);
    let (aw, ah) = (r[2] - r[0], r[3] - r[1]);
    let pad = sc(thumbs::GAP) + sc(4);
    let (mut rects, tw, th) = thumbs::grid(p.wins.len(), aw * 9 / 10 - 2 * pad, ah * 85 / 100 - 2 * pad, sc(thumbs::CARD_W * 3 / 2), sc(thumbs::CARD_H * 3 / 2), sc(thumbs::GAP));
    rects.iter_mut().for_each(|c| *c = RECT { left: c.left + pad, top: c.top + pad, right: c.right + pad, bottom: c.bottom + pad });
    let (w, h) = (tw + 2 * pad, th + 2 * pad);
    thumbs::unregister(p.hwnd, &mut p.ids);
    SetWindowRgn(p.hwnd, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(18), rr(18)), 1);
    // very many windows can outgrow the free part: the picker then stays on its monitor at least
    let (x, y) = ((r[0] + (aw - w) / 2).max(p.work[0]), (r[1] + (ah - h) / 2).max(p.work[1]));
    SetWindowPos(p.hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    p.ids = thumbs::register(p.hwnd, &p.wins, &rects);
    (p.rects, p.hover, p.press, p.pt) = (rects, None, None, Some(cursor()));
    p.sel = p.sel.min(p.wins.len().saturating_sub(1));
    InvalidateRect(p.hwnd, null(), 0);
}

/// Window `w` was just snapped to `z` (a half or a quarter) of work area `a`: offers the other open windows for the
/// part that is still free. Nothing to offer, nothing shown.
pub(super) unsafe fn suggest(w: HWND, z: Zone, a: R4) {
    close_picker(false);
    if z == Zone::Top || !assist() {
        return;
    }
    let mut p = Pick { hwnd: null_mut(), wins: Vec::new(), rects: Vec::new(), ids: Vec::new(), sel: 0, hover: None, press: None, area: z, work: a, done: snapzone::quads(z), placed: vec![w], pt: None, front: false, was: null_mut() };
    if !offer(&mut p, z) {
        return destroy(p);
    }
    // the state is put in place only after the foreground is settled: nothing on the way may read it as lost
    let h = p.hwnd;
    force_fg(h);
    p.was = GetForegroundWindow();
    p.front = p.was == h;
    PICK.set(Some(p));
    InvalidateRect(h, null(), 0);
    SetTimer(h, TICK, WATCH_MS, None);
}

unsafe fn destroy(mut p: Pick) {
    if p.hwnd.is_null() {
        return;
    }
    KillTimer(p.hwnd, TICK);
    thumbs::unregister(p.hwnd, &mut p.ids); // also frees the cards' icons
    DestroyWindow(p.hwnd);
}

/// Closes the picker without a pick. `back`: the keyboard goes back to the window snapped last (Esc, nothing left to
/// offer); otherwise whatever took the foreground keeps it.
pub(super) unsafe fn close_picker(back: bool) {
    let Some(p) = PICK.take() else { return };
    if back && GetForegroundWindow() == p.hwnd {
        if let Some(&w) = p.placed.last().filter(|&&w| IsWindow(w) != 0) {
            force_fg(w);
        }
    }
    destroy(p);
}

/// Card `k` is chosen: its window fills the free part. While another part is still free the picker moves on to it
/// with the windows that are left (as Windows 11 does); at the end the window picked last gets the keyboard.
unsafe fn pick(k: usize) {
    // taken for the whole step: what our own calls stir up (activation, sizing) finds no picker to dismiss
    let Some(mut p) = PICK.take() else { return };
    let Some(&w) = p.wins.get(k).filter(|&&w| IsWindow(w) != 0) else {
        PICK.set(Some(p)); // gone this instant: the watch drops its card
        return;
    };
    let z = p.area;
    place(w, z, p.work, true);
    p.done |= snapzone::quads(z);
    p.placed.push(w);
    if offer(&mut p, z) {
        PICK.set(Some(p));
    } else {
        bring(w);
        destroy(p);
    }
}

/// Asks the window of card `k` to close and takes the card away.
unsafe fn close_card(k: usize) {
    let Some(mut p) = PICK.take() else { return };
    if k < p.wins.len() {
        PostMessageW(p.wins.remove(k), WM_CLOSE, 0, 0);
    }
    if p.wins.is_empty() {
        PICK.set(Some(p));
        return close_picker(true);
    }
    layout(&mut p);
    PICK.set(Some(p));
}

/// Every 200 ms while the picker is open: windows closed or minimized meanwhile leave it, and it goes away once the
/// foreground is someone else's (the deactivation message can be missed, or the foreground was never ours).
unsafe fn watch(hwnd: HWND) {
    let Some(mut p) = PICK.take().filter(|p| p.hwnd == hwnd) else {
        KillTimer(hwnd, TICK);
        return;
    };
    let fg = GetForegroundWindow();
    let (x, y) = cursor();
    // without the foreground a click elsewhere is all there is to go by
    let held = GetAsyncKeyState(VK_LBUTTON as i32) < 0 || GetAsyncKeyState(VK_RBUTTON as i32) < 0;
    let away = !p.front && (fg != p.was || (held && !inside(&window_rect(hwnd), x, y)));
    if !fg.is_null() && fg != hwnd && (p.front || away) {
        return destroy(p);
    }
    let (n, sel) = (p.wins.len(), p.wins.get(p.sel).copied());
    p.wins.retain(|&w| fits(w));
    if p.wins.is_empty() {
        PICK.set(Some(p));
        return close_picker(true);
    }
    if p.wins.len() != n {
        p.sel = sel.and_then(|w| p.wins.iter().position(|&x| x == w)).unwrap_or(0);
        layout(&mut p);
    }
    PICK.set(Some(p));
}

unsafe fn key(hwnd: HWND, vk: u16) {
    match vk {
        VK_ESCAPE => close_picker(true),
        VK_RETURN | VK_SPACE => {
            if let Some(k) = PICK.with_borrow(|p| p.as_ref().map(|p| p.sel)) {
                pick(k);
            }
        }
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_TAB => {
            let back = GetKeyState(VK_SHIFT as i32) < 0;
            PICK.with_borrow_mut(|p| {
                let Some(p) = p else { return };
                let n = p.wins.len().max(1);
                let cards: Vec<R4> = p.rects.iter().map(|&r| q(r)).collect();
                p.sel = match vk {
                    VK_TAB => (p.sel + if back { n - 1 } else { 1 }) % n, // Tab goes round
                    VK_LEFT => snapzone::step(&cards, p.sel, -1, 0),
                    VK_RIGHT => snapzone::step(&cards, p.sel, 1, 0),
                    VK_UP => snapzone::step(&cards, p.sel, 0, -1),
                    _ => snapzone::step(&cards, p.sel, 0, 1),
                };
            });
            InvalidateRect(hwnd, null(), 0);
        }
        _ => {}
    }
}

unsafe extern "system" fn pick_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16) as i16 as i32);
    // the card under the pointer, its window, and whether the pointer is on its close box while that is drawn
    let at = || {
        PICK.with_borrow(|p| {
            let p = p.as_ref()?;
            let k = thumbs::card_at(&p.rects, x, y)?;
            Some((k, p.wins[k], inside(&thumbs::close_rect(&p.rects[k]), x, y) && (p.sel == k || p.hover == Some(k))))
        })
    };
    match msg {
        msg if msg == winrust_common::fg::WM_FORCE => winrust_common::fg::take_foreground(hwnd),
        WM_PAINT => {
            let drawn = PICK.with_borrow(|p| {
                let Some(p) = p.as_ref().filter(|p| p.hwnd == hwnd) else { return false };
                thumbs::paint(hwnd, &p.wins, &p.rects, &p.ids, Some(p.sel), p.hover);
                true
            });
            if !drawn {
                ValidateRect(hwnd, null()); // between two steps: the next one repaints
            }
        }
        WM_ERASEBKGND => return 1,
        WM_ACTIVATE => {
            if wp & 0xffff == WA_INACTIVE as usize {
                PostMessageW(hwnd, GONE, 0, 0); // looked at once the switch is through, not in the middle of it
            } else {
                PICK.with_borrow_mut(|p| if let Some(p) = p { p.front = true });
            }
        }
        // taking the foreground can pass through "inactive" on its way: only a foreground that is really gone counts
        GONE => {
            if GetForegroundWindow() != hwnd {
                close_picker(false);
            }
        }
        WM_CLOSE => close_picker(true), // Alt+F4
        WM_KEYDOWN => key(hwnd, wp as u16),
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            let now = cursor();
            let changed = PICK.with_borrow_mut(|p| {
                let Some(p) = p else { return false };
                // the picker opened under a still pointer: that is not a choice yet
                if p.pt.is_some_and(|was| nudged(was, now, sc(4))) {
                    return false;
                }
                p.pt = None;
                let k = thumbs::card_at(&p.rects, x, y);
                let changed = p.hover != k || k.is_some_and(|k| k != p.sel);
                (p.hover, p.sel) = (k, k.unwrap_or(p.sel));
                changed
            });
            if changed {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            if PICK.with_borrow_mut(|p| p.as_mut().is_some_and(|p| p.hover.take().is_some())) {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_LBUTTONDOWN => {
            let press = at().map(|(_, w, on_close)| (w, on_close));
            PICK.with_borrow_mut(|p| if let Some(p) = p { p.press = press });
        }
        WM_LBUTTONUP => {
            // a click is a press and a release on the same card: a button let go here after a drag picks nothing
            let pressed = PICK.with_borrow_mut(|p| p.as_mut().and_then(|p| p.press.take()));
            let (Some((held, closing)), Some((k, w, on_close))) = (pressed, at()) else { return 0 };
            if held == w && closing && on_close {
                close_card(k);
            } else if held == w && !closing {
                pick(k);
            }
        }
        WM_MBUTTONUP => {
            if let Some((k, ..)) = at() {
                close_card(k);
            }
        }
        WM_TIMER if wp == TICK => watch(hwnd),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
