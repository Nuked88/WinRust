//! Snap Assist geometry (#78): which drop zone the pointer is in while a window is dragged, the rectangle each zone
//! stands for, which part of the screen is still free after a snap, and the arrow keys of the window picker.
//! Pure (rectangles are `[left, top, right, bottom]`), so the rules are tested without Windows.

/// Where a dragged window lands: a half, a quarter, or the whole work area (`Top` = maximized).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Zone {
    Left,
    Right,
    Top,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

pub(crate) type R4 = [i32; 4];

/// The quarters of the work area as bits: top left, top right, bottom left, bottom right.
pub(crate) const QUADS: [u8; 4] = [1, 2, 4, 8];

/// The zone the pointer is in. `a` is the work area of the pointer's monitor; a pointer outside it (over a bar that
/// takes that edge) counts as on the edge. `depth`: how far each band reaches into the work area from its left, top
/// and right edge; `corner`: how far from a corner a band still means a quarter.
pub(crate) fn zone_at(a: R4, (x, y): (i32, i32), depth: [i32; 3], corner: i32) -> Option<Zone> {
    let (up, down) = (y < a[1] + corner, y >= a[3] - corner);
    if x < a[0] + depth[0] {
        Some(if up { Zone::TopLeft } else if down { Zone::BottomLeft } else { Zone::Left })
    } else if x >= a[2] - depth[2] {
        Some(if up { Zone::TopRight } else if down { Zone::BottomRight } else { Zone::Right })
    } else if y < a[1] + depth[1] {
        Some(if x < a[0] + corner { Zone::TopLeft } else if x >= a[2] - corner { Zone::TopRight } else { Zone::Top })
    } else {
        None
    }
}

/// Which of monitor `m`'s left, top and right edges touch another monitor: the pointer crosses those on its way
/// there, so their bands are kept thin.
pub(crate) fn shared_edges(m: R4, all: &[R4]) -> [bool; 3] {
    let beside = |o: &R4| o[1] < m[3] && o[3] > m[1];
    let above = |o: &R4| o[0] < m[2] && o[2] > m[0];
    [all.iter().any(|o| o[2] == m[0] && beside(o)), all.iter().any(|o| o[3] == m[1] && above(o)), all.iter().any(|o| o[0] == m[2] && beside(o))]
}

/// The pointer on the last pixel of an outer edge of monitor `m`: where Windows' own snapping takes a drop for
/// certain when it is at work.
pub(crate) fn hard_edge(m: R4, (x, y): (i32, i32), shared: [bool; 3]) -> bool {
    (x <= m[0] && !shared[0]) || (y <= m[1] && !shared[1]) || (x >= m[2] - 1 && !shared[2])
}

/// The rectangle of a zone in work area `a`. An odd pixel goes to the right / bottom part, so the parts always meet.
pub(crate) fn zone_rect(a: R4, z: Zone) -> R4 {
    let (mx, my) = (a[0] + (a[2] - a[0]) / 2, a[1] + (a[3] - a[1]) / 2);
    match z {
        Zone::Left => [a[0], a[1], mx, a[3]],
        Zone::Right => [mx, a[1], a[2], a[3]],
        Zone::Top => a,
        Zone::TopLeft => [a[0], a[1], mx, my],
        Zone::TopRight => [mx, a[1], a[2], my],
        Zone::BottomLeft => [a[0], my, mx, a[3]],
        Zone::BottomRight => [mx, my, a[2], a[3]],
    }
}

/// The quarters a zone covers (bits of `QUADS`).
pub(crate) fn quads(z: Zone) -> u8 {
    match z {
        Zone::Left => 1 | 4,
        Zone::Right => 2 | 8,
        Zone::Top => 15,
        Zone::TopLeft => 1,
        Zone::TopRight => 2,
        Zone::BottomLeft => 4,
        Zone::BottomRight => 8,
    }
}

/// The middle of one quarter (a bit of `QUADS`) of work area `a`.
pub(crate) fn quad_center(a: R4, bit: u8) -> (i32, i32) {
    let (w, h) = (a[2] - a[0], a[3] - a[1]);
    (a[0] + if bit & (2 | 8) != 0 { w * 3 / 4 } else { w / 4 }, a[1] + if bit & (4 | 8) != 0 { h * 3 / 4 } else { h / 4 })
}

/// The half or quarter of `a` that a window with visible frame `f` fills, every edge within `tol` px.
pub(crate) fn tiled(f: R4, a: R4, tol: i32) -> Option<Zone> {
    [Zone::Left, Zone::Right, Zone::TopLeft, Zone::TopRight, Zone::BottomLeft, Zone::BottomRight].into_iter().find(|&z| zone_rect(a, z).iter().zip(f).all(|(&want, got)| (want - got).abs() <= tol))
}

/// The part of the screen to offer a window for after one landed in `last`; `occupied`: the quarters already taken
/// (bits of `QUADS`, `last` among them). The other quarter of the same half first, then the other half whole, then
/// what is left of it. None when nothing is free: the layout is complete.
pub(crate) fn next_area(occupied: u8, last: Zone) -> Option<Zone> {
    let (same, other) = if quads(last) & quads(Zone::Left) != 0 {
        ([Zone::TopLeft, Zone::BottomLeft], [Zone::Right, Zone::TopRight, Zone::BottomRight])
    } else {
        ([Zone::TopRight, Zone::BottomRight], [Zone::Left, Zone::TopLeft, Zone::BottomLeft])
    };
    same.into_iter().chain(other).find(|&z| quads(z) & occupied == 0)
}

/// Was the window moved? A resize leaves a corner where it was, and a press that went nowhere leaves all four:
/// neither may snap, even with the pointer in a zone. A move takes both edges of an axis along. The size is not asked
/// about: a window pulled off its maximized state, or onto a monitor of another DPI, changes it while it moves.
pub(crate) fn moved(start: R4, now: R4) -> bool {
    (now[0] != start[0] && now[2] != start[2]) || (now[1] != start[1] && now[3] != start[3])
}

/// The window rectangle that puts the visible frame on `target`: Windows 10/11 keep invisible resize borders around
/// the frame (`wr` is the window rectangle, `fr` the visible frame inside it). A border wider than `max` is not one
/// (a window that reports odd bounds) and is ignored.
pub(crate) fn outer(target: R4, wr: R4, fr: R4, max: i32) -> R4 {
    let pad = |d: i32| if (0..=max).contains(&d) { d } else { 0 };
    [target[0] - pad(fr[0] - wr[0]), target[1] - pad(fr[1] - wr[1]), target[2] + pad(wr[2] - fr[2]), target[3] + pad(wr[3] - fr[3])]
}

/// `r` made smaller by `d` on every side, as long as something is left of it.
pub(crate) fn inset(r: R4, d: i32) -> R4 {
    let d = d.min((r[2] - r[0]) / 4).min((r[3] - r[1]) / 4).max(0);
    [r[0] + d, r[1] + d, r[2] - d, r[3] - d]
}

/// The card an arrow key moves to from card `sel`: left / right walk the cards in order, up / down go to the nearest
/// card of the next row in that direction. Stays put at the ends.
pub(crate) fn step(cards: &[R4], sel: usize, dx: i32, dy: i32) -> usize {
    let Some(cur) = cards.get(sel) else { return 0 };
    if dx != 0 {
        return (sel as i32 + dx.signum()).clamp(0, cards.len() as i32 - 1) as usize;
    }
    let mid = |r: &R4| ((r[0] + r[2]) / 2, (r[1] + r[3]) / 2);
    let (cx, cy) = mid(cur);
    cards.iter().enumerate().filter(|(_, r)| (mid(r).1 - cy) * dy > 0).min_by_key(|(_, r)| ((mid(r).1 - cy).abs(), (mid(r).0 - cx).abs())).map_or(sel, |(i, _)| i)
}

/// How much of pixel (x, y) a `w` x `h` rectangle with corners of radius `r` covers, 0..=1: all of it inside, a soft
/// step across the arc of a corner (anti-aliasing), nothing outside.
pub(crate) fn coverage(w: i32, h: i32, r: f32, x: i32, y: i32) -> f32 {
    if x < 0 || y < 0 || x >= w || y >= h {
        return 0.0;
    }
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    // how far into a corner square the pixel is, on each axis
    let (dx, dy) = ((r - px).max(px - (w as f32 - r)).max(0.0), (r - py).max(py - (h as f32 - r)).max(0.0));
    if dx <= 0.0 || dy <= 0.0 {
        return 1.0;
    }
    (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0)
}

/// The drag preview's alpha (0..=1) at pixel (x, y) of its `w` x `h` picture: `edge` on a rim `rim` px wide that
/// follows the rounded outline, `fill` inside it.
pub(crate) fn preview_alpha(w: i32, h: i32, r: f32, rim: i32, (x, y): (i32, i32), edge: f32, fill: f32) -> f32 {
    let inner = coverage(w - 2 * rim, h - 2 * rim, (r - rim as f32).max(0.0), x - rim, y - rim);
    edge * coverage(w, h, r, x, y) - (edge - fill) * inner
}

/// One step of the preview's fade: `alpha` moves toward 1 (`on`) or 0 over `ms_in` / `ms_out`, `dt` ms after the last.
pub(crate) fn fade(alpha: f32, on: bool, dt: f32, ms_in: f32, ms_out: f32) -> f32 {
    if on { (alpha + dt / ms_in).min(1.0) } else { (alpha - dt / ms_out).max(0.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: R4 = [0, 40, 1920, 1080]; // a bar takes the top 40 px
    const DEPTH: [i32; 3] = [20, 8, 20];

    #[test]
    fn the_bands_reach_into_the_work_area() {
        let at = |x, y| zone_at(A, (x, y), DEPTH, 96);
        assert_eq!(at(0, 500), Some(Zone::Left));
        assert_eq!(at(19, 500), Some(Zone::Left));
        assert_eq!(at(20, 500), None);
        assert_eq!(at(1900, 500), Some(Zone::Right));
        assert_eq!(at(1899, 500), None);
        assert_eq!(at(900, 47), Some(Zone::Top));
        assert_eq!(at(900, 48), None);
        assert_eq!(at(900, 1079), None); // no band along the bottom
    }

    #[test]
    fn the_pointer_over_the_bar_counts_as_the_edge() {
        assert_eq!(zone_at(A, (900, 5), DEPTH, 96), Some(Zone::Top));
        assert_eq!(zone_at([48, 0, 1920, 1080], (10, 500), DEPTH, 96), Some(Zone::Left)); // a bar on the left
    }

    #[test]
    fn the_ends_of_a_band_are_quarters() {
        let at = |x, y| zone_at(A, (x, y), DEPTH, 96);
        assert_eq!(at(0, 40), Some(Zone::TopLeft));
        assert_eq!(at(10, 135), Some(Zone::TopLeft));
        assert_eq!(at(10, 136), Some(Zone::Left));
        assert_eq!(at(10, 984), Some(Zone::BottomLeft));
        assert_eq!(at(1919, 1079), Some(Zone::BottomRight));
        assert_eq!(at(1919, 40), Some(Zone::TopRight));
        assert_eq!(at(95, 42), Some(Zone::TopLeft)); // along the top band too
        assert_eq!(at(96, 42), Some(Zone::Top));
        assert_eq!(at(1824, 42), Some(Zone::TopRight));
    }

    #[test]
    fn a_band_of_no_depth_is_only_the_strip_outside() {
        assert_eq!(zone_at(A, (0, 500), [0, 0, 0], 96), None);
        assert_eq!(zone_at(A, (900, 39), [0, 0, 0], 96), Some(Zone::Top));
    }

    #[test]
    fn edges_between_monitors_are_shared() {
        let (l, r) = ([0, 0, 1920, 1080], [1920, 0, 3840, 1080]);
        assert_eq!(shared_edges(l, &[l, r]), [false, false, true]);
        assert_eq!(shared_edges(r, &[l, r]), [true, false, false]);
        assert_eq!(shared_edges(l, &[l]), [false, false, false]);
        assert_eq!(shared_edges(l, &[l, [0, -1080, 1920, 0]]), [false, true, false]);
        assert_eq!(shared_edges(l, &[l, [1920, 1080, 3840, 2160]]), [false, false, false]); // only the corners touch
    }

    #[test]
    fn the_last_pixel_of_an_outer_edge() {
        let m = [0, 0, 1920, 1080];
        assert!(hard_edge(m, (0, 500), [false; 3]));
        assert!(hard_edge(m, (1919, 500), [false; 3]));
        assert!(hard_edge(m, (900, 0), [false; 3]));
        assert!(!hard_edge(m, (1, 500), [false; 3]));
        assert!(!hard_edge(m, (1918, 500), [false; 3]));
        assert!(!hard_edge(m, (900, 1079), [false; 3])); // the bottom edge snaps nothing
        assert!(!hard_edge(m, (1919, 500), [false, false, true])); // the way to the next monitor
    }

    #[test]
    fn the_parts_meet_and_fill_the_work_area() {
        let a = [0, 40, 1921, 1081]; // odd on both axes
        assert_eq!(zone_rect(a, Zone::Left), [0, 40, 960, 1081]);
        assert_eq!(zone_rect(a, Zone::Right), [960, 40, 1921, 1081]);
        assert_eq!(zone_rect(a, Zone::Top), a);
        assert_eq!(zone_rect(a, Zone::TopLeft), [0, 40, 960, 560]);
        assert_eq!(zone_rect(a, Zone::BottomRight), [960, 560, 1921, 1081]);
        assert_eq!(zone_rect(a, Zone::TopRight)[3], zone_rect(a, Zone::BottomRight)[1]);
        let second = [-1920, 0, 0, 1040]; // a monitor to the left of the primary one
        assert_eq!(zone_rect(second, Zone::Right), [-960, 0, 0, 1040]);
    }

    #[test]
    fn a_quarter_centre_lies_in_its_quarter() {
        for (bit, z) in QUADS.into_iter().zip([Zone::TopLeft, Zone::TopRight, Zone::BottomLeft, Zone::BottomRight]) {
            assert_eq!(quads(z), bit);
            let ((x, y), r) = (quad_center(A, bit), zone_rect(A, z));
            assert!(x > r[0] && x < r[2] && y > r[1] && y < r[3], "{z:?}");
        }
        assert_eq!(quads(Zone::Left) | quads(Zone::Right), quads(Zone::Top));
    }

    #[test]
    fn a_window_on_a_half_or_quarter_is_tiled() {
        assert_eq!(tiled([0, 40, 960, 1080], A, 12), Some(Zone::Left));
        assert_eq!(tiled([7, 40, 953, 1073], A, 12), Some(Zone::Left)); // snapped without its invisible borders
        assert_eq!(tiled([960, 560, 1920, 1080], A, 12), Some(Zone::BottomRight));
        assert_eq!(tiled(A, A, 12), None); // maximized
        assert_eq!(tiled([100, 100, 900, 700], A, 12), None);
        assert_eq!(tiled([0, 40, 1100, 1080], A, 12), None); // too wide for the half: it could not shrink that far
    }

    #[test]
    fn the_other_half_is_offered_after_a_half() {
        assert_eq!(next_area(quads(Zone::Left), Zone::Left), Some(Zone::Right));
        assert_eq!(next_area(quads(Zone::Right), Zone::Right), Some(Zone::Left));
        // a window already tiled in the top right quarter: only the quarter under it is free
        assert_eq!(next_area(quads(Zone::Left) | quads(Zone::TopRight), Zone::Left), Some(Zone::BottomRight));
        assert_eq!(next_area(15, Zone::Left), None);
    }

    #[test]
    fn a_quarter_fills_its_half_first() {
        assert_eq!(next_area(quads(Zone::TopLeft), Zone::TopLeft), Some(Zone::BottomLeft));
        assert_eq!(next_area(quads(Zone::Left), Zone::BottomLeft), Some(Zone::Right));
        assert_eq!(next_area(quads(Zone::BottomRight), Zone::BottomRight), Some(Zone::TopRight));
        assert_eq!(next_area(quads(Zone::Right) | quads(Zone::TopLeft), Zone::TopRight), Some(Zone::BottomLeft));
        assert_eq!(next_area(15, Zone::TopLeft), None);
    }

    #[test]
    fn only_a_move_snaps() {
        let start = [100, 100, 900, 700];
        assert!(moved(start, [0, 50, 800, 650]));
        assert!(moved(start, [0, 100, 800, 700])); // straight to the left
        assert!(moved([-8, -8, 1928, 1048], [300, 10, 1100, 610])); // pulled off its maximized state
        assert!(moved(start, [2000, 100, 3200, 1000])); // onto a monitor of 150 %: it grew on the way
        assert!(!moved(start, start)); // pressed and let go
        assert!(!moved(start, [0, 100, 900, 700])); // the left border dragged to the screen edge
        assert!(!moved(start, [100, 100, 1920, 700])); // the right border
        assert!(!moved(start, [50, 50, 900, 700])); // the top left corner
    }

    #[test]
    fn the_visible_frame_lands_on_the_target() {
        let (wr, fr) = ([93, 100, 907, 707], [100, 100, 900, 700]); // 7 px of invisible border left, right and below
        assert_eq!(outer([0, 40, 960, 1080], wr, fr, 16), [-7, 40, 967, 1087]);
        assert_eq!(outer([0, 40, 960, 1080], fr, fr, 16), [0, 40, 960, 1080]); // a borderless window
        assert_eq!(outer([0, 40, 960, 1080], [0, 0, 2000, 2000], fr, 16), [0, 40, 960, 1080]); // not borders: ignored
    }

    #[test]
    fn the_preview_keeps_a_margin() {
        assert_eq!(inset([0, 40, 960, 1080], 6), [6, 46, 954, 1074]);
        assert_eq!(inset([0, 0, 16, 16], 6), [4, 4, 12, 12]);
    }

    #[test]
    fn arrows_walk_the_cards() {
        // 3 + 2: the short last row is centered, as thumbs::grid lays it out
        let c = [[0, 0, 100, 50], [110, 0, 210, 50], [220, 0, 320, 50], [55, 60, 155, 110], [165, 60, 265, 110]];
        assert_eq!(step(&c, 0, 1, 0), 1);
        assert_eq!(step(&c, 2, 1, 0), 3);
        assert_eq!(step(&c, 4, 1, 0), 4);
        assert_eq!(step(&c, 0, -1, 0), 0);
        assert_eq!(step(&c, 0, 0, 1), 3);
        assert_eq!(step(&c, 2, 0, 1), 4);
        assert_eq!(step(&c, 4, 0, -1), 1); // as near to two cards: the first
        assert_eq!(step(&c, 3, 0, -1), 0);
        assert_eq!(step(&c, 3, 0, 1), 3);
        assert_eq!(step(&c, 9, 1, 0), 0); // a selection that is gone
        assert_eq!(step(&[], 0, 1, 0), 0);
    }

    #[test]
    fn the_preview_is_a_rim_around_a_lighter_inside() {
        let at = |x, y| preview_alpha(400, 300, 16.0, 2, (x, y), 0.8, 0.25);
        assert_eq!(at(200, 150), 0.25); // inside
        assert_eq!(at(200, 0), 0.8); // the rim along the top
        assert_eq!(at(1, 150), 0.8);
        assert_eq!(at(398, 150), 0.8);
        assert_eq!(at(2, 150), 0.25);
        assert_eq!(at(0, 0), 0.0); // outside the rounded corner
        assert_eq!(at(399, 299), 0.0);
        let soft = at(4, 4); // on the arc: between nothing and the rim
        assert!(soft > 0.0 && soft <= 0.8, "{soft}");
        assert_eq!(at(-1, 150), 0.0);
        // square styles: no radius, the rim goes right into the corners
        assert_eq!(preview_alpha(400, 300, 0.0, 2, (0, 0), 0.8, 0.25), 0.8);
        assert_eq!(preview_alpha(400, 300, 0.0, 2, (2, 2), 0.8, 0.25), 0.25);
    }

    #[test]
    fn the_preview_fades_both_ways() {
        assert_eq!(fade(0.0, true, 70.0, 140.0, 110.0), 0.5);
        assert_eq!(fade(0.9, true, 70.0, 140.0, 110.0), 1.0);
        assert_eq!(fade(0.5, false, 55.0, 140.0, 110.0), 0.0);
        assert_eq!(fade(0.0, false, 16.0, 140.0, 110.0), 0.0);
    }
}
