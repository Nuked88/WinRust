//! How app buttons come and go on the bar: the zone where letting go of a dragged pin unpins it (#6), how long a button
//! takes to fade in or out, and fading a drawn pixel back toward the bar's background. Kept apart from the Win32 code so
//! it also compiles and tests on the host (`rustc --test plugins/topbar/src/motion.rs`).

/// How long a button seen for the first time takes to fade in (ms).
pub(crate) const APPEAR_MS: u64 = 220;
/// How long a pin let go off the bar takes to fade out where it was dropped (ms).
pub(crate) const VANISH_MS: u64 = 200;
/// How far past the bar's edge (logical px, before scaling) a dragged pin must be for letting go to unpin it. With the
/// pointer about in the middle of a 48 px bar that is some 60 px of pull.
pub(crate) const UNPIN_MARGIN: i32 = 36;

/// A dragged pin let go here is unpinned. `across` is the pointer across the bar, from the client's edge (y on a bar at
/// the bottom or the top, x on a side bar), `thick` the bar's thickness, `margin` how far past either edge the pointer
/// must be. Closer than that the drag only reorders, and coming back cancels.
pub(crate) fn unpin_zone(across: i32, thick: i32, margin: i32) -> bool {
    across < -margin || across >= thick + margin
}

/// 0..1: how far an animation of `ms` started at `t0` is at `now`.
pub(crate) fn progress(t0: u64, now: u64, ms: u64) -> f32 {
    if ms == 0 {
        return 1.0;
    }
    (now.saturating_sub(t0) as f32 / ms as f32).min(1.0)
}

/// Entries of keys gone since the last frame go to keys new in this one, in order; whatever is left over is dropped. A
/// button whose key changed (its group's first window closed, a pin with open windows unpinned) keeps its place and
/// look instead of vanishing and popping in again.
pub(crate) fn carry_over<K: PartialEq + Clone, V>(entries: &mut Vec<(K, V)>, keys: &[K]) {
    let fresh: Vec<K> = keys.iter().filter(|k| !entries.iter().any(|(e, _)| e == *k)).cloned().collect();
    let mut fresh = fresh.into_iter();
    entries.retain_mut(|(e, _)| keys.contains(e) || fresh.next().map(|k| *e = k).is_some());
}

/// When each key was first seen: entries carried over (see `carry_over`), new keys stamped with `now`.
pub(crate) fn sync_births<K: PartialEq + Clone>(births: &mut Vec<(K, u64)>, keys: &[K], now: u64) {
    carry_over(births, keys);
    for k in keys {
        if !births.iter().any(|(b, _)| b == k) {
            births.push((k.clone(), now));
        }
    }
}

/// One pixel of the per-pixel-alpha back buffer faded to `keep` (0 = only the background, 1 = as drawn); `bg` is the
/// background's colour there. A pixel GDI drew solid (alpha 0, a colour unlike the background) counts as alpha 255.
/// The result has the form `paint::composite_pixel` reads: colour = drawn * alpha + background * (1 - alpha).
pub(crate) fn fade_px(bg: u32, px: u32, keep: f32) -> u32 {
    let (rgb, a, bg) = (px & 0x00FF_FFFF, px >> 24, bg & 0x00FF_FFFF);
    if a == 0 && rgb == bg {
        return px;
    }
    let keep = keep.clamp(0.0, 1.0);
    let drawn = if a == 0 { 255.0 } else { a as f32 };
    let a = (drawn * keep).round() as u32;
    if a == 0 {
        return bg;
    }
    let ch = |s: u32| {
        let (b, p) = (((bg >> s) & 255) as f32, ((rgb >> s) & 255) as f32);
        ((b + (p - b) * keep).round() as u32).min(255) << s
    };
    (a.min(255) << 24) | ch(16) | ch(8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_pull_off_the_bar_unpins() {
        // a 48 px bar, 36 px of margin: up to 36 px past either edge is still a reorder
        assert!(!unpin_zone(24, 48, 36));
        assert!(!unpin_zone(-36, 48, 36));
        assert!(!unpin_zone(83, 48, 36));
        assert!(unpin_zone(-37, 48, 36));
        assert!(unpin_zone(84, 48, 36));
        assert!(unpin_zone(-500, 48, 36));
    }

    #[test]
    fn progress_runs_from_zero_to_one_and_stops() {
        assert_eq!(progress(1000, 1000, 200), 0.0);
        assert_eq!(progress(1000, 1100, 200), 0.5);
        assert_eq!(progress(1000, 5000, 200), 1.0);
        assert_eq!(progress(1000, 900, 200), 0.0); // a clock read before the start
        assert_eq!(progress(1000, 1000, 0), 1.0);
    }

    #[test]
    fn a_changed_key_keeps_its_entry_and_a_new_one_is_born_now() {
        let mut b = vec![("a", 10), ("b", 20)];
        // "b" became "c" (its first window closed): it keeps its birth, nothing fades in
        sync_births(&mut b, &["a", "c"], 99);
        assert_eq!(b, vec![("a", 10), ("c", 20)]);
        // "d" is new and nothing went away: it is born now
        sync_births(&mut b, &["a", "c", "d"], 100);
        assert_eq!(b, vec![("a", 10), ("c", 20), ("d", 100)]);
        // gone with nothing new: dropped
        sync_births(&mut b, &["d"], 101);
        assert_eq!(b, vec![("d", 100)]);
    }

    #[test]
    fn carry_over_leaves_kept_keys_alone() {
        let mut v = vec![(1, 1.0), (2, 2.0), (3, 3.0)];
        carry_over(&mut v, &[3, 1]);
        assert_eq!(v, vec![(1, 1.0), (3, 3.0)]);
    }

    #[test]
    fn fading_goes_toward_the_background() {
        let bg = 0x0020_2020;
        // the background itself is never touched
        assert_eq!(fade_px(bg, bg, 0.3), bg);
        // a solid GDI pixel becomes a half-alpha one, its colour half way
        assert_eq!(fade_px(bg, 0x00A0_A0A0, 0.5), 0x8060_6060);
        // fully kept: a solid pixel stays its colour, now with alpha 255
        assert_eq!(fade_px(bg, 0x00A0_A0A0, 1.0), 0xFFA0_A0A0);
        // fully gone: only the background is left
        assert_eq!(fade_px(bg, 0x00A0_A0A0, 0.0), bg);
        // an icon pixel drawn with alpha keeps its form: alpha and colour scale together
        assert_eq!(fade_px(bg, 0x8060_6060, 0.5), 0x4040_4040);
    }
}
