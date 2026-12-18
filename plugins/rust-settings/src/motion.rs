//! rust-settings: easing and interpolation of the animations, without Windows calls (the state and the frame timer are in
//! anim.rs). Times are in milliseconds, progress values run 0..1.

/// Smoothstep: slow at both ends (hover fades, switch knobs).
pub(super) fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Cubic ease-out: a quick start and a gentle landing (page changes, the navigation pill, unfolding rows).
pub(super) fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

pub(super) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// How far an animation `ms` long has come `since` ms after its start (1 when done).
pub(super) fn progress(since: u64, ms: u32) -> f32 {
    (since as f32 / ms.max(1) as f32).min(1.0)
}

/// One step of `v` toward `target` after `dt` ms, at a steady speed: the whole way up takes `up` ms, down `down` ms.
pub(super) fn approach(v: f32, target: f32, dt: f32, up: f32, down: f32) -> f32 {
    if v < target { (v + dt / up.max(1.0)).min(target) } else { (v - dt / down.max(1.0)).max(target) }
}

/// One step of the shown scroll position toward the wanted one after `dt` ms: each `tau` ms closes about two thirds of the
/// gap, so a wheel notch lands softly; the last half pixel snaps.
pub(super) fn glide(v: f32, target: f32, dt: f32, tau: f32) -> f32 {
    let n = v + (target - v) * (1.0 - (-dt / tau.max(1.0)).exp());
    if (target - n).abs() < 0.5 { target } else { n }
}

/// The page's content on its way in at progress `k`: how far (px) it still sits below its place and how opaque it is.
pub(super) fn slide_in(dist: i32, k: f32) -> (i32, f32) {
    let e = ease_out(k);
    (((1.0 - e) * dist as f32).round() as i32, e)
}

/// Top and bottom edge (in items, 0 = top of the first item) of the navigation pill, `len` items long and centred in its
/// item, on its way from item `from` to item `to` at progress `k`. The leading edge runs ahead and the trailing one
/// follows, so the pill stretches while it travels and lands at its own length (the Windows 11 indicator).
pub(super) fn pill(from: f32, to: f32, len: f32, k: f32) -> (f32, f32) {
    let (lead, trail) = (ease_out(k / 0.6), ease(k));
    let (a0, b0, a1, b1) = (from + 0.5 - len / 2.0, from + 0.5 + len / 2.0, to + 0.5 - len / 2.0, to + 0.5 + len / 2.0);
    if to >= from { (lerp(a0, a1, trail), lerp(b0, b1, lead)) } else { (lerp(a0, a1, lead), lerp(b0, b1, trail)) }
}

/// How far (px) the rows under an adapter sit from their place while its details, `h` px high, unfold (`opening`: they
/// start up under the adapter, negative) or fold away (a gap that closes, positive); `e` is the eased progress.
pub(super) fn fold_shift(h: i32, e: f32, opening: bool) -> i32 {
    let rest = ((1.0 - e.clamp(0.0, 1.0)) * h as f32).round() as i32;
    if opening { -rest } else { rest }
}

/// The arc of the "working" ring `ms` after it started: (start angle, sweep) in degrees. The ring turns steadily while
/// its arc grows and shrinks, like the Windows progress ring.
pub(super) fn spinner(ms: u64) -> (f32, f32) {
    let turn = (ms % 1000) as f32 / 1000.0 * 360.0;
    let phase = (ms % 1600) as f32 / 1600.0;
    let wave = ease(if phase < 0.5 { phase * 2.0 } else { 2.0 - phase * 2.0 });
    (turn - 90.0 + 120.0 * wave, 40.0 + 220.0 * wave)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easings_start_at_0_end_at_1_and_never_leave_the_range() {
        for f in [ease, ease_out] {
            assert_eq!(f(0.0), 0.0);
            assert_eq!(f(1.0), 1.0);
            assert_eq!((f(-1.0), f(2.0)), (0.0, 1.0));
            let mut last = 0.0;
            for i in 0..=20 {
                let v = f(i as f32 / 20.0);
                assert!(v >= last && v <= 1.0);
                last = v;
            }
        }
        assert!(ease_out(0.3) > 0.3); // ease-out is ahead of linear
        assert_eq!(lerp(10.0, 20.0, 0.5), 15.0);
    }

    #[test]
    fn progress_and_steps_stop_at_their_goal() {
        assert_eq!(progress(0, 180), 0.0);
        assert_eq!(progress(90, 180), 0.5);
        assert_eq!(progress(500, 180), 1.0);
        assert_eq!(progress(5, 0), 1.0);
        assert_eq!(approach(0.0, 1.0, 50.0, 100.0, 200.0), 0.5);
        assert_eq!(approach(0.9, 1.0, 50.0, 100.0, 200.0), 1.0);
        assert_eq!(approach(1.0, 0.0, 50.0, 100.0, 200.0), 0.75);
        assert_eq!(approach(0.1, 0.0, 50.0, 100.0, 200.0), 0.0);
    }

    #[test]
    fn scrolling_glides_toward_the_target_and_lands_on_it() {
        let mut v = 0.0;
        let mut frames = 0;
        while v != 104.0 {
            let n = glide(v, 104.0, 15.0, 45.0);
            assert!(n > v && n <= 104.0);
            v = n;
            frames += 1;
            assert!(frames < 100);
        }
        assert_eq!(glide(30.0, 30.0, 15.0, 45.0), 30.0);
        assert!(glide(104.0, 0.0, 15.0, 45.0) < 104.0); // also upward
    }

    #[test]
    fn the_page_slides_in_and_becomes_opaque() {
        assert_eq!(slide_in(14, 0.0), (14, 0.0));
        assert_eq!(slide_in(14, 1.0), (0, 1.0));
        let (d, o) = slide_in(14, 0.5);
        assert!(d > 0 && d < 7 && o > 0.5); // ease-out: most of the way done at half time
    }

    #[test]
    fn the_pill_travels_stretched_and_lands_at_its_length() {
        let len = 0.4;
        let at = |i: f32| (i + 0.5 - len / 2.0, i + 0.5 + len / 2.0);
        for (from, to) in [(0.0, 3.0), (5.0, 1.0)] {
            assert_eq!(pill(from, to, len, 0.0), at(from));
            let (t, b) = pill(from, to, len, 1.0);
            assert!((t - at(to).0).abs() < 1e-5 && (b - at(to).1).abs() < 1e-5);
            for i in 1..10 {
                let (t, b) = pill(from, to, len, i as f32 / 10.0);
                assert!(b - t >= len - 1e-5); // never shorter than at rest
            }
        }
        assert_eq!(pill(2.0, 2.0, len, 0.5), at(2.0));
    }

    #[test]
    fn folding_rows_close_their_gap() {
        assert_eq!(fold_shift(156, 0.0, true), -156);
        assert_eq!(fold_shift(156, 0.0, false), 156);
        assert_eq!(fold_shift(156, 1.0, true), 0);
        assert_eq!(fold_shift(156, 0.5, false), 78);
    }

    #[test]
    fn the_spinner_arc_stays_visible_and_short_of_a_full_circle() {
        for ms in (0..4000).step_by(37) {
            let (_, sweep) = spinner(ms);
            assert!((40.0..=260.0).contains(&sweep));
        }
    }
}
