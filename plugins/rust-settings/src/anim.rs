//! rust-settings: what moves on screen: hover and press fades, switch knobs, the page sliding in, the navigation pill,
//! smooth scrolling, an adapter's details unfolding, the bottom bar rising. Every value steps only while it is painted;
//! a painter that finds something still moving asks for another frame (timer `FRAME`), and the timer stops as soon as
//! everything is at rest, so an idle window costs nothing. The curves are in motion.rs.

use super::*;
use super::motion::*;
use std::{cell::Cell, collections::HashMap};

/// The id of the frame timer.
pub(super) const FRAME: usize = 5;
const FRAME_MS: u32 = 15;
const PAGE_MS: u32 = 190;
const PILL_MS: u32 = 300;
const FOLD_MS: u32 = 220;
const BAR_MS: u32 = 200;
/// Length of the navigation pill, in items.
pub(super) const PILL_LEN: f32 = 0.4;

/// Keys of the faded values: a kind in the high bits, an index or a hash in the low ones.
pub(super) const NAV: u64 = 1 << 32; // hover of a navigation item
pub(super) const NAV_SEL: u64 = 2 << 32; // the selected navigation item's background
pub(super) const ROW: u64 = 3 << 32; // hover of a row
const SW: u64 = 4 << 32; // a switch's knob, by the hash of its label
const PRESS: u64 = 1 << 40; // added to a NAV or ROW key: held down

/// An adapter whose details unfold (or fold away: then `n` rows went away).
struct Fold {
    name: String,
    opening: bool,
    n: usize,
    t0: u64,
}

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static HV: RefCell<HashMap<u64, (f32, u64)>> = RefCell::new(HashMap::new());
    static HELD: Cell<Option<u64>> = const { Cell::new(None) };
    static NAV_HOVER: Cell<Option<usize>> = const { Cell::new(None) };
    static PAGE_T0: Cell<u64> = const { Cell::new(0) };
    static PILL: Cell<Option<(f32, usize, u64)>> = const { Cell::new(None) }; // from (items), to, start
    static SCROLL: Cell<(f32, u64)> = const { Cell::new((0.0, 0)) }; // shown scroll (logical px), last step
    static FOLD: RefCell<Option<Fold>> = const { RefCell::new(None) };
    static BAR: Cell<(bool, u64)> = const { Cell::new((false, 0)) }; // the bottom bar shows, since
}

pub(super) fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Something is still moving: the painter asks for another frame.
fn busy() {
    BUSY.set(true);
}

/// Called first thing in a paint.
pub(super) fn begin_frame() {
    BUSY.set(false);
}

/// Called last thing in a paint: the next frame comes in `FRAME_MS` while anything moves, otherwise the timer stops.
pub(super) unsafe fn end_frame(hwnd: HWND) {
    unsafe {
        if BUSY.get() {
            SetTimer(hwnd, FRAME, FRAME_MS, None);
        } else {
            KillTimer(hwnd, FRAME);
        }
    }
}

/// A value of `key` gliding toward 1 (`on`) or 0 in `up` / `down` ms. A value at rest at 0 is not kept.
fn fade(key: u64, on: bool, up: f32, down: f32) -> f32 {
    let now = now_ms();
    let target = if on { 1.0 } else { 0.0 };
    let v = HV.with_borrow_mut(|m| {
        if !on && !m.contains_key(&key) {
            return 0.0;
        }
        let e = m.entry(key).or_insert((0.0, now));
        let dt = now.saturating_sub(e.1).min(50) as f32; // a long pause must not make the first frame jump
        *e = (approach(e.0, target, dt, up, down), now);
        let v = e.0;
        if v == 0.0 && !on {
            m.remove(&key);
        }
        v
    });
    if v != target {
        busy();
    }
    v
}

/// Eased hover highlight of `key` (NAV + item, NAV_SEL + item, ROW + row): fades in quickly and out a little slower.
pub(super) fn hover(key: u64, on: bool) -> f32 {
    ease(fade(key, on, 110.0, 220.0))
}

/// How far `key` (NAV + item or ROW + row) is pressed: in at once while the button is held, out softly after.
pub(super) fn pressed(key: u64) -> f32 {
    ease(fade(key | PRESS, HELD.get() == Some(key), 60.0, 240.0))
}

/// The button went down on `key`.
pub(super) fn press(key: Option<u64>) {
    HELD.set(key);
}

/// The button went up: true when something was held (repaint).
pub(super) fn release() -> bool {
    HELD.take().is_some()
}

/// The navigation item under the pointer changed: true when it did (repaint).
pub(super) fn nav_hover(i: Option<usize>) -> bool {
    NAV_HOVER.replace(i) != i
}

pub(super) fn nav_hovered() -> Option<usize> {
    NAV_HOVER.get()
}

/// The key of a switch: by its label, so a switch keeps its knob when rows above it come and go.
pub(super) fn switch_key(label: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    label.hash(&mut h);
    SW | (h.finish() & 0xFFFF_FFFF)
}

/// Eased knob position of a switch (0 off, 1 on). A switch seen for the first time starts where it is.
pub(super) fn knob(key: u64, on: bool) -> f32 {
    let target = if on { 1.0 } else { 0.0 };
    let now = now_ms();
    HV.with_borrow_mut(|m| {
        m.entry(key).or_insert((target, now));
    });
    ease(fade(key, on, 170.0, 170.0))
}

/// The window shows page `to` instead of `from`: its content slides in, the pill travels, the rows' fades start over.
pub(super) fn page_changed(from: usize, to: usize) {
    let now = now_ms();
    if from == to && PAGE_T0.get() != 0 {
        return;
    }
    PAGE_T0.set(now);
    let at = pill_span(from);
    PILL.set(Some(match PILL.get() {
        Some(_) => ((at.0 + at.1) / 2.0 - 0.5, to, now), // from where the pill is now, also when it is still moving
        None => (to as f32, to, now),
    }));
    HV.with_borrow_mut(|m| m.retain(|k, _| matches!((k & !PRESS) >> 32, 1 | 2))); // NAV and NAV_SEL stay: the sidebar does not change
    SCROLL.set((0.0, now));
    FOLD.set(None);
}

/// Progress (0..1) of the page's content sliding in.
pub(super) fn page_k() -> f32 {
    let k = progress(now_ms().saturating_sub(PAGE_T0.get()), PAGE_MS);
    if k < 1.0 {
        busy();
    }
    k
}

/// Top and bottom of the navigation pill in items (see `motion::pill`); `page` is where it rests.
pub(super) fn pill_span(page: usize) -> (f32, f32) {
    let Some((from, to, t0)) = PILL.get() else { return pill(page as f32, page as f32, PILL_LEN, 1.0) };
    let k = progress(now_ms().saturating_sub(t0), PILL_MS);
    if k < 1.0 {
        busy();
    }
    pill(from, to as f32, PILL_LEN, k)
}

/// The scroll position shown now (logical px); hit tests use it so a click lands on the row under the pointer.
pub(super) fn scroll_shown() -> i32 {
    SCROLL.get().0.round() as i32
}

/// One step of the shown scroll toward `target` (logical px), at paint time.
pub(super) fn scroll_step(target: i32) -> i32 {
    let (v, last) = SCROLL.get();
    let now = now_ms();
    let dt = now.saturating_sub(last).min(50) as f32;
    let n = glide(v, target as f32, dt, 45.0);
    SCROLL.set((n, now));
    if n != target as f32 {
        busy();
    }
    n.round() as i32
}

/// Where adapter `name`'s details start (the adapter's row) and how many rows they take, in `rows`.
pub(super) fn details_of(rows: &[Row], name: &str) -> Option<(usize, usize)> {
    let i = rows.iter().position(|r| matches!(r, Row::Adapter(ad, _) if ad.name == name))?;
    let n = rows[i + 1..].iter().take_while(|r| !matches!(r, Row::Adapter(..) | Row::Header(_))).count();
    Some((i, n))
}

/// Adapter `name` was clicked open (`opening`) or closed; `n` rows of details went away when closed.
pub(super) fn fold_start(name: String, opening: bool, n: usize) {
    FOLD.set(Some(Fold { name, opening, n, t0: now_ms() }));
}

/// The unfolding (or folding) adapter in `rows`: its row, the rows of its details (0 when they went away), whether it
/// opens, and how far (px, `row_h` per row) the rows below still sit from their place.
pub(super) fn fold_now(rows: &[Row], row_h: i32) -> Option<(usize, usize, i32)> {
    FOLD.with_borrow_mut(|f| {
        let fd = f.as_ref()?;
        let k = progress(now_ms().saturating_sub(fd.t0), FOLD_MS);
        if k >= 1.0 {
            *f = None;
            return None;
        }
        busy();
        let (i, n) = details_of(rows, &fd.name)?;
        let (n, h) = if fd.opening { (n, n as i32 * row_h) } else { (0, fd.n as i32 * row_h) };
        Some((i, n, fold_shift(h, ease_out(k), fd.opening)))
    })
}

/// Progress (0..1) of the bottom bar rising in; it starts each time the bar appears.
pub(super) fn bar_k(shows: bool) -> f32 {
    let (was, t0) = BAR.get();
    let now = now_ms();
    let t0 = if shows && !was { now } else { t0 };
    BAR.set((shows, t0));
    let k = progress(now.saturating_sub(t0), BAR_MS);
    if shows && k < 1.0 {
        busy();
    }
    k
}

/// The arc of a "working" ring (see `motion::spinner`); it turns for as long as it is drawn.
pub(super) fn spin() -> (f32, f32) {
    busy();
    spinner(now_ms())
}

/// A copy of part of the frame taken before something is drawn over it. `end` lays the copy back over the new drawing at
/// 1 - `k` opacity, so the new drawing fades in from what was under it. Only made while something fades.
pub(super) struct Fade {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    r: RECT,
}

impl Fade {
    pub(super) unsafe fn begin(mem: HDC, r: RECT) -> Fade {
        unsafe {
            let (w, h) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
            let (dc, bmp) = (CreateCompatibleDC(mem), CreateCompatibleBitmap(mem, w, h));
            let old = SelectObject(dc, bmp);
            BitBlt(dc, 0, 0, w, h, mem, r.left, r.top, SRCCOPY);
            Fade { dc, bmp, old, r }
        }
    }

    pub(super) unsafe fn end(self, mem: HDC, k: f32) {
        unsafe {
            let (w, h) = ((self.r.right - self.r.left).max(1), (self.r.bottom - self.r.top).max(1));
            let a = ((1.0 - k.clamp(0.0, 1.0)) * 255.0).round() as u8;
            if a > 0 {
                let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: a, AlphaFormat: 0 };
                GdiAlphaBlend(mem, self.r.left, self.r.top, w, h, self.dc, 0, 0, w, h, bf);
            }
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp as _);
            DeleteDC(self.dc);
        }
    }
}
