use super::*;

#[test]
pub(crate) fn zoom_labels_match_the_offered_values() {
    assert_eq!(ZOOM_LABELS.len(), config::ZOOM_CHOICES.len());
    assert!(config::ZOOM_CHOICES.contains(&config::DEFAULT_MAX_ZOOM));
}

#[test]
pub(crate) fn every_row_has_at_least_two_options() {
    for page in [Page::Preview, Page::General] {
        for row in rows(page) {
            assert!(row.options.len() >= 2, "{} has too few options", row.label);
        }
    }
}

#[test]
pub(crate) fn every_setting_choice_appears_once() {
    let all: Vec<Choice> = [Page::Preview, Page::General]
        .into_iter()
        .flat_map(rows)
        .flat_map(|row| row.options)
        .map(|(_, choice)| choice)
        .collect();
    for theme in [Theme::System, Theme::Dark, Theme::Light] {
        assert_eq!(
            all.iter()
                .filter(|item| **item == Choice::Theme(theme))
                .count(),
            1
        );
    }
    for key in TriggerKey::ALL {
        assert_eq!(
            all.iter()
                .filter(|item| **item == Choice::Trigger(key))
                .count(),
            1
        );
    }
    assert_eq!(
        all.iter()
            .filter(|item| matches!(item, Choice::Arrow(_)))
            .count(),
        2
    );
    for zoom in config::ZOOM_CHOICES {
        assert_eq!(
            all.iter()
                .filter(|item| **item == Choice::Zoom(zoom))
                .count(),
            1
        );
    }
    for enabled in [true, false] {
        assert_eq!(
            all.iter()
                .filter(|item| **item == Choice::Autostart(enabled))
                .count(),
            1
        );
    }
}

#[test]
pub(crate) fn pages_are_listed_in_order() {
    assert_eq!(Page::ALL.len(), 5);
    assert_eq!(Page::ALL[0], Page::Preview);
    assert_eq!(Page::ALL[1], Page::General);
    assert_eq!(Page::ALL[2], Page::Plugins);
    assert_eq!(Page::ALL[3], Page::Help);
    assert_eq!(Page::ALL[4], Page::About);
    assert!(rows(Page::Plugins).is_empty());
    assert!(rows(Page::Help).is_empty());
}

#[test]
pub(crate) fn settings_window_fits_common_screens_and_dpi() {
    let cases = [
        (96, (0, 0, 1024, 728)),
        (120, (0, 0, 1366, 728)),
        (144, (0, 0, 1366, 728)),
        (144, (0, 0, 1920, 1032)),
        (192, (0, 0, 2560, 1400)),
        (192, (0, 0, 3840, 2120)),
        (288, (0, 0, 3840, 2120)),
        (96, (0, 0, 800, 560)),
    ];
    for (actual_dpi, work) in cases {
        let layout = settings_layout(actual_dpi, work);
        assert!(
            layout.width <= work.2,
            "{actual_dpi} DPI {work:?} too wide: {}x{}",
            layout.width,
            layout.height
        );
        assert!(
            layout.height <= work.3,
            "{actual_dpi} DPI {work:?} too tall: {}x{}",
            layout.width,
            layout.height
        );
        assert!(layout.x >= work.0);
        assert!(layout.y >= work.1);
        assert!(layout.x + layout.width <= work.0 + work.2);
        assert!(layout.y + layout.height <= work.1 + work.3);
        assert!(layout.dpi >= MIN_UI_DPI);
        assert!(layout.dpi <= actual_dpi.max(96));
    }
}
