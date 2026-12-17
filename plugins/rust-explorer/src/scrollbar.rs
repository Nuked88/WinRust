//! The left pane's own thin scrollbar (#75): where its thumb goes for a scroll offset, and the offset back from a dragged
//! thumb or a click in its track. Pure arithmetic in pixels, so it is tested without Windows.

/// The thumb in a track `track` px long: (top inside the track, length). None when everything fits: no bar at all.
/// `content` and `view` are the heights of the whole list and of the pane, `offset` how far the list is scrolled down.
/// The thumb is never shorter than `min_len`, so it stays grabbable in a very long list.
pub fn thumb(content: i32, view: i32, offset: i32, track: i32, min_len: i32) -> Option<(i32, i32)> {
    if content <= view || view <= 0 || track <= 0 { return None; }
    let len = ((i64::from(track) * i64::from(view)) / i64::from(content)) as i32;
    let len = len.max(min_len).min(track);
    let (range, room) = (content - view, track - len);
    let top = (i64::from(room) * i64::from(offset.clamp(0, range)) / i64::from(range)) as i32;
    Some((top, len))
}

/// The scroll offset that puts the thumb's top at `top` inside the track (a drag), rounded and kept inside the list.
pub fn offset_at(content: i32, view: i32, track: i32, len: i32, top: i32) -> i32 {
    let (range, room) = (content - view, track - len);
    if range <= 0 || room <= 0 { return 0; }
    ((i64::from(range) * i64::from(top.clamp(0, room)) + i64::from(room) / 2) / i64::from(room)) as i32
}

/// A click in the track at `y`: -1 above the thumb (a page up), 1 below it (a page down), 0 on it (a drag starts).
pub fn page(y: i32, top: i32, len: i32) -> i32 {
    if y < top { -1 } else if y >= top + len { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_bar_when_everything_fits() {
        assert_eq!(thumb(400, 400, 0, 380, 20), None);
        assert_eq!(thumb(300, 400, 0, 380, 20), None);
        assert_eq!(thumb(900, 0, 0, 380, 20), None); // a pane folded to nothing
    }

    #[test]
    fn thumb_shows_how_much_is_visible_and_where() {
        // half the list visible: half the track
        assert_eq!(thumb(800, 400, 0, 400, 20), Some((0, 200)));
        assert_eq!(thumb(800, 400, 400, 400, 20), Some((200, 200))); // at the end: thumb at the bottom
        assert_eq!(thumb(800, 400, 200, 400, 20), Some((100, 200)));
        assert_eq!(thumb(800, 400, 9999, 400, 20), Some((200, 200))); // past the end counts as the end
        assert_eq!(thumb(800, 400, -50, 400, 20), Some((0, 200)));
    }

    #[test]
    fn a_long_list_keeps_a_grabbable_thumb() {
        let (top, len) = thumb(100_000, 400, 100_000 - 400, 400, 24).unwrap();
        assert_eq!(len, 24);
        assert_eq!(top + len, 400);
    }

    #[test]
    fn dragging_maps_back_to_the_offset() {
        assert_eq!(offset_at(800, 400, 400, 200, 0), 0);
        assert_eq!(offset_at(800, 400, 400, 200, 200), 400);
        assert_eq!(offset_at(800, 400, 400, 200, 100), 200);
        assert_eq!(offset_at(800, 400, 400, 200, -30), 0); // dragged above the track
        assert_eq!(offset_at(800, 400, 400, 200, 999), 400); // and below it
        assert_eq!(offset_at(300, 400, 400, 400, 50), 0); // nothing to scroll
        // there and back: the thumb lands where it was dragged
        for off in [0, 37, 150, 333, 400] {
            let (top, len) = thumb(800, 400, off, 400, 20).unwrap();
            let back = offset_at(800, 400, 400, len, top);
            assert!((back - off).abs() <= 1, "{off} -> {top} -> {back}");
        }
    }

    #[test]
    fn track_clicks_page_towards_the_click() {
        assert_eq!(page(10, 50, 100), -1);
        assert_eq!(page(50, 50, 100), 0);
        assert_eq!(page(149, 50, 100), 0);
        assert_eq!(page(150, 50, 100), 1);
    }
}
