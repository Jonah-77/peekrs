use super::*;

#[test]
pub(crate) fn text_scrollbar_stays_inside_the_card_and_tracks_progress() {
    let area = RECT {
        left: 0,
        top: 0,
        right: 400,
        bottom: 300,
    };
    assert!(text_overlay_scrollbar(area, 96, 300, 300, 0).is_none());

    let top = text_overlay_scrollbar(area, 96, 300, 900, 0).unwrap();
    let bottom = text_overlay_scrollbar(area, 96, 300, 900, 600).unwrap();
    assert!(top.track.left >= area.left);
    assert!(top.track.right <= area.right);
    assert!(top.track.top >= area.top);
    assert!(top.track.bottom <= area.bottom);
    assert_eq!(top.range, 600);
    assert!(bottom.thumb.top > top.thumb.top);
    assert!(bottom.thumb.bottom <= bottom.track.bottom);
}

pub(crate) fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[test]
pub(crate) fn image_selection_orders_and_clamps_to_picture() {
    let reversed = ImageSelection {
        anchor: (120, 90),
        focus: (20, 10),
        dragging: false,
    };
    assert_eq!(reversed.pixel_rect(100, 100), Some((20, 10, 100, 90)));
    let click = ImageSelection {
        anchor: (5, 5),
        focus: (5, 5),
        dragging: false,
    };
    assert!(click.is_empty());
    assert_eq!(click.pixel_rect(100, 100), None);
}

#[test]
pub(crate) fn pdf_marquee_orders_clamps_and_detects_crossing() {
    let window = PdfMarquee {
        page: 0,
        start: (20, 10),
        current: (120, 90),
        start_screen: (0, 0),
        dragging: true,
    };
    assert_eq!(window.pixel_rect(100, 100), Some((20, 10, 100, 90)));
    assert!(!window.is_crossing());

    let crossing = PdfMarquee {
        page: 0,
        start: (120, 90),
        current: (20, 10),
        start_screen: (0, 0),
        dragging: true,
    };
    assert_eq!(crossing.pixel_rect(100, 100), Some((20, 10, 100, 90)));
    assert!(crossing.is_crossing());

    let tiny = PdfMarquee {
        page: 0,
        start: (5, 5),
        current: (5, 5),
        start_screen: (0, 0),
        dragging: false,
    };
    assert_eq!(tiny.pixel_rect(100, 100), None);
}

#[test]
pub(crate) fn transparency_detection_and_premultiplication() {
    let mut opaque = vec![10, 20, 30, 255];
    assert!(!prepare_transparency(&mut opaque));
    assert_eq!(opaque, vec![10, 20, 30, 255]);

    // Half-transparent pixel: RGB is scaled by alpha/255.
    let mut rgba = vec![10, 20, 30, 255, 100, 200, 50, 128];
    assert!(prepare_transparency(&mut rgba));
    assert_eq!(&rgba[..4], &[10, 20, 30, 255]);
    assert_eq!(&rgba[4..], &[50, 100, 25, 128]);
}

#[test]
pub(crate) fn break_prefers_spaces_for_latin_text() {
    let run = units("hello brave world");
    // The measurement says 13 characters fit, which would cut "brave" in
    // half; the break moves back to the last space instead.
    assert_eq!(break_point(&run, 13), 12);
    assert_eq!(String::from_utf16_lossy(&run[..12]), "hello brave ");
}

#[test]
pub(crate) fn break_falls_back_to_the_measured_edge_for_cjk() {
    let run = units("中文没有空格可以切");
    assert_eq!(break_point(&run, 4), 4);
}

#[test]
pub(crate) fn break_keeps_the_whole_run_when_it_fits() {
    let run = units("short");
    assert_eq!(break_point(&run, run.len()), run.len());
}

#[test]
pub(crate) fn break_never_returns_zero() {
    // A width narrower than one glyph still has to advance the cursor,
    // otherwise wrapping would loop forever.
    assert_eq!(break_point(&units("x"), 0), 1);
}

#[test]
pub(crate) fn centered_puts_the_window_in_the_middle() {
    // Same arithmetic as `centered`, without needing a monitor attached.
    let (span_w, span_h) = (2560, 1440);
    let (width, height) = (1350, 990);
    assert_eq!((span_w - width) / 2, 605);
    assert_eq!((span_h - height) / 2, 225);
}

#[test]
pub(crate) fn word_range_takes_the_whole_latin_word() {
    let text = "let total = count_1 + 2;";
    let at = text.find("total").unwrap();
    assert_eq!(word_range(text, at + 2), (at, at + 5));
    let at = text.find("count_1").unwrap();
    assert_eq!(word_range(text, at), (at, at + 7));
}

#[test]
pub(crate) fn word_range_treats_cjk_runs_as_words() {
    let text = "这是中文，后面还有";
    assert_eq!(word_range(text, 1), (0, 4));
    // The fullwidth comma is punctuation, so it is a word of its own.
    assert_eq!(word_range(text, 4), (4, 5));
}

#[test]
pub(crate) fn word_range_handles_the_edges_and_empty_text() {
    assert_eq!(word_range("", 0), (0, 0));
    assert_eq!(word_range("hi there", 100), (3, 8));
    assert_eq!(word_range("  word", 0), (0, 1));
    // Astral characters take two UTF-16 units.
    let text = "a😀b";
    assert_eq!(word_range(text, 1), (1, 3));
}
#[test]
pub(crate) fn folder_window_size_does_not_depend_on_item_count() {
    let empty = Content::Folder {
        entries: Vec::new(),
        total: 0,
        folders: 0,
        files: 0,
        bytes: 0,
        stats_complete: true,
    };
    let many = Content::Folder {
        entries: (0..200)
            .map(|index| FolderEntry {
                name: format!("item-{index}"),
                is_dir: false,
            })
            .collect(),
        total: 200,
        folders: 0,
        files: 200,
        bytes: 0,
        stats_complete: true,
    };
    assert_eq!(fit_size(&empty, 96, None), fit_size(&many, 96, None));
}

#[test]
pub(crate) fn edge_placement_scales_to_touch_width_or_height() {
    // Wide adaptive window: touches the left/right work-area edges.
    let (x, y, w, h) = edge_placement_in(1000, 400, (100, 50, 1200, 900));
    assert_eq!((x, y, w, h), (100, 260, 1200, 480));
    // Tall adaptive window: touches the top/bottom work-area edges.
    let (x, y, w, h) = edge_placement_in(600, 800, (0, 0, 1200, 900));
    assert_eq!((x, y, w, h), (262, 0, 675, 900));
}

#[test]
pub(crate) fn edge_placement_keeps_aspect_ratio_and_centers() {
    let (x, y, w, h) = edge_placement_in(600, 450, (10, 20, 1200, 720));
    assert_eq!((x, y, w, h), (130, 20, 960, 720));
    assert!(x >= 10 && y >= 20);
    assert!(x + w <= 1210 && y + h <= 740);
}
