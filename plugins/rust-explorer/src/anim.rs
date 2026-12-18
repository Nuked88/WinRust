//! Motion in the file manager, Windows 11 style: easing curves, a hover / selection value that glides on and off, a
//! position that follows its goal (the left pane's scroll, its accent indicator), the mouse wheel split into frames that
//! slow down at the end, rows that cascade in when a folder opens and the busy ring. Pure, so it is tested without Windows;
//! the painters keep a timer only while one of these still moves.

/// Smoothstep: slow start, slow end (hover, selection).
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Cubic ease-out: fast start, soft landing (things arriving: rows, the empty folder's badge).
pub fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// A 0..1 value `dt` ms later, moving towards 1 while `on` (the whole way in `up` ms) and towards 0 otherwise (`down` ms).
/// A long pause counts as one frame at most (50 ms), so the first frame after it does not jump.
pub fn approach(v: f32, on: bool, dt: u64, up: f32, down: f32) -> f32 {
    let dt = dt.min(50) as f32;
    if on { (v + dt / up).min(1.0) } else { (v - dt / down).max(0.0) }
}

/// Where something that follows `goal` is `dt` ms later: it covers most of the way in about 3 × `tau` ms, quickly at
/// first and slowly at the end, never past the goal, and lands exactly on it once it is closer than half a pixel.
pub fn follow(cur: f32, goal: f32, dt: u64, tau: f32) -> f32 {
    if dt == 0 { return cur; }
    let k = 1.0 - (-(dt.min(50) as f32) / tau.max(1.0)).exp();
    let next = cur + (goal - cur) * k;
    if (goal - next).abs() < 0.5 { goal } else { next }
}

/// The wheel turned by `delta` (120 a notch, less on a touchpad): whole units to scroll (rows, or pixels; down is
/// positive) and what is left over for the next turn. `per_notch` is the units one notch moves. A turn the other way
/// forgets the rest of the last one, so a reversal answers at once.
pub fn wheel(rest: i32, delta: i32, per_notch: i32) -> (i32, i32) {
    let rest = if rest != 0 && delta != 0 && rest.signum() != delta.signum() { 0 } else { rest };
    let total = rest + delta * per_notch;
    (-(total / 120), total % 120)
}

/// One frame of a wheel scroll with `left` units to go: about a `div`-th of the rest, at least one unit, so a long spin
/// starts fast and lands softly. The sign follows `left`.
pub fn glide_step(left: i32, div: i32) -> i32 {
    let d = div.max(1);
    (left.abs() + d - 1) / d * left.signum()
}

/// How long one row takes to come in after a folder opens, and how much later each row starts than the one above it.
pub const ENTER_MS: u64 = 150;
pub const STAGGER_MS: u64 = 14;
const STAGGER_ROWS: usize = 10; // rows below the tenth start with it: a tall window does not wait for its last rows

/// How far row `k` of the ones in sight (0 = the top one) has come in, `ms` after the folder opened: 0 .. 1 (in place).
pub fn enter(ms: u64, k: usize) -> f32 {
    let start = STAGGER_MS * k.min(STAGGER_ROWS) as u64;
    ease_out(ms.saturating_sub(start) as f32 / ENTER_MS as f32)
}

/// Every row is in place.
pub fn entered(ms: u64) -> bool { ms >= ENTER_MS + STAGGER_MS * STAGGER_ROWS as u64 }

/// The busy ring `ms` after it started, like Windows 11's: (where the arc starts, how long it is), in degrees. The arc
/// turns all the time and grows and shrinks once a turn of 1.4 s.
pub fn ring(ms: u64) -> (f32, f32) {
    const TURN: f32 = 1400.0;
    let (turns, p) = (ms / TURN as u64, (ms as f32 % TURN) / TURN); // whole breaths so far, 0..1 through this one
    let grow = ease(if p < 0.5 { p * 2.0 } else { 2.0 - p * 2.0 }); // 0 -> 1 -> 0
    let sweep = 30.0 + 240.0 * grow;
    // the tail catches up while the arc shrinks: the start runs ahead of the steady turn by what the arc lost, and keeps
    // what every earlier breath gained
    let ahead = 240.0 * turns as f32 + if p < 0.5 { 0.0 } else { 240.0 * (1.0 - grow) };
    let start = ((ms as f32 / TURN * 360.0 + ahead) % 360.0 + 360.0) % 360.0;
    (start, sweep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_at_0_end_at_1_and_never_leave_the_range() {
        for f in [ease, ease_out] {
            assert_eq!(f(0.0), 0.0);
            assert_eq!(f(1.0), 1.0);
            assert_eq!(f(-3.0), 0.0);
            assert_eq!(f(7.0), 1.0);
            let mut last = 0.0;
            for i in 0..=100 {
                let v = f(i as f32 / 100.0);
                assert!(v >= last && (0.0..=1.0).contains(&v), "{i}: {v}");
                last = v;
            }
        }
        assert!(ease_out(0.5) > 0.8); // arrives early, lands slowly
    }

    #[test]
    fn hover_glides_in_and_out_and_rests_exactly_on_its_ends() {
        let mut v = 0.0;
        let mut frames = 0;
        while v < 1.0 { v = approach(v, true, 16, 100.0, 200.0); frames += 1; }
        assert_eq!(frames, 7); // 100 ms in 16 ms frames
        assert_eq!(v, 1.0);
        let mut frames = 0;
        while v > 0.0 { v = approach(v, false, 16, 100.0, 200.0); frames += 1; }
        assert_eq!(frames, 13); // fading out is slower
        assert_eq!(v, 0.0);
        assert_eq!(approach(0.0, true, 10_000, 100.0, 200.0), 0.5); // a long pause is one frame of 50 ms
        assert_eq!(approach(1.0, true, 16, 100.0, 200.0), 1.0);
    }

    #[test]
    fn follow_reaches_its_goal_without_overshooting() {
        for (from, to) in [(0.0, 300.0), (300.0, 0.0), (10.0, 11.0), (-40.0, 25.0)] {
            let mut cur: f32 = from;
            let mut frames = 0;
            while cur != to {
                let next = follow(cur, to, 16, 60.0);
                assert!((next - to).abs() <= (cur - to).abs(), "{from}->{to}: moved away at {cur}");
                assert!((to - from) * (to - next) >= 0.0, "{from}->{to}: overshot to {next}");
                cur = next;
                frames += 1;
                assert!(frames < 100, "{from}->{to} never lands");
            }
        }
        assert_eq!(follow(5.0, 100.0, 0, 60.0), 5.0); // no time, no motion
        assert_eq!(follow(0.0, 1000.0, 60_000, 60.0), follow(0.0, 1000.0, 50, 60.0)); // a long pause is one frame
        assert_eq!(follow(99.7, 100.0, 16, 60.0), 100.0);
    }

    #[test]
    fn wheel_notches_become_rows_and_touchpad_slivers_add_up() {
        assert_eq!(wheel(0, 120, 3), (-3, 0)); // a notch up: three rows up
        assert_eq!(wheel(0, -120, 3), (3, 0));
        assert_eq!(wheel(0, -240, 3), (6, 0));
        // a touchpad sends small deltas: they collect until a row is due
        let (rows, rest) = wheel(0, -30, 3);
        assert_eq!((rows, rest), (0, -90));
        let (rows, rest) = wheel(rest, -30, 3);
        assert_eq!((rows, rest), (1, -60)); // a row and a half: one now, half kept
        assert_eq!(wheel(rest, -20, 3), (1, 0)); // the other half arrives
        // turning back forgets the rest of the other way
        assert_eq!(wheel(-90, 30, 3), (0, 90));
        // pixels in the thumbnail view
        assert_eq!(wheel(0, -120, 120), (120, 0));
    }

    #[test]
    fn a_wheel_glide_slows_down_and_lands_exactly() {
        let mut left = 15;
        let mut steps = vec![];
        while left != 0 {
            let s = glide_step(left, 3);
            assert!((1..=left).contains(&s));
            steps.push(s);
            left -= s;
        }
        assert_eq!(steps.iter().sum::<i32>(), 15);
        assert!(steps.windows(2).all(|w| w[0] >= w[1]), "{steps:?}");
        assert_eq!(glide_step(-3, 3), -1);
        assert_eq!(glide_step(-200, 4), -50);
        assert_eq!(glide_step(0, 3), 0);
        assert_eq!(glide_step(5, 0), 5); // no divisor: all at once
    }

    #[test]
    fn rows_cascade_in_one_after_another() {
        assert_eq!(enter(0, 0), 0.0);
        assert_eq!(enter(ENTER_MS, 0), 1.0);
        assert!(enter(ENTER_MS / 2, 0) > enter(ENTER_MS / 2, 1)); // the row above is further along
        assert_eq!(enter(STAGGER_MS * 3, 3), 0.0); // the fourth row just starts
        assert_eq!(enter(ENTER_MS + STAGGER_MS * 10, 10), 1.0);
        assert_eq!(enter(ENTER_MS + STAGGER_MS * 10, 500), 1.0); // far rows wait no longer than the tenth
        assert!(!entered(ENTER_MS));
        assert!(entered(ENTER_MS + STAGGER_MS * 10));
        for k in 0..40 { assert_eq!(enter(ENTER_MS + STAGGER_MS * 10, k), 1.0); }
    }

    #[test]
    fn the_busy_ring_keeps_turning_and_breathing() {
        let mut last: Option<(f32, f32)> = None;
        for ms in (0..5000).step_by(16) {
            let (start, sweep) = ring(ms);
            assert!((0.0..360.0).contains(&start), "{ms}: start {start}");
            assert!((30.0..=270.0).contains(&sweep), "{ms}: sweep {sweep}");
            if let Some((s0, w0)) = last {
                // no jumps between frames, the turn wrapping past 360 aside
                let ds = (start - s0 + 360.0) % 360.0;
                assert!(ds < 30.0, "{ms}: start jumped {ds}");
                assert!((sweep - w0).abs() < 12.0, "{ms}: sweep jumped");
            }
            last = Some((start, sweep));
        }
    }
}
