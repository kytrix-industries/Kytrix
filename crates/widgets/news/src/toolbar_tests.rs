use data_core::translation::LocalTranslationStatus;
use smol_str::SmolStr;
use ui::controls::icon::IconName;

use crate::{
    config::{CategoryMask, NewsAlertConfig, NewsViewMode},
    toolbar::{
        ai_status_hint_key, alerts_icon_for, disabled_category_count, filter_inline_label,
        segment_index_to_view_mode, view_mode_segment_index,
    },
};

#[test]
fn view_mode_segment_roundtrip_and_out_of_bounds() {
    assert_eq!(view_mode_segment_index(NewsViewMode::Feed), 0);
    assert_eq!(view_mode_segment_index(NewsViewMode::Headlines), 1);

    assert_eq!(segment_index_to_view_mode(0), NewsViewMode::Feed);
    assert_eq!(segment_index_to_view_mode(1), NewsViewMode::Headlines);
    assert_eq!(segment_index_to_view_mode(2), NewsViewMode::Headlines);
    assert_eq!(
        segment_index_to_view_mode(usize::MAX),
        NewsViewMode::Headlines
    );
}

#[test]
fn disabled_category_count_and_inline_label_all_eight_masks() {
    let cases = [
        (0b111, 0u8, None),
        (0b110, 1u8, Some(SmolStr::new_static("1"))),
        (0b101, 1u8, Some(SmolStr::new_static("1"))),
        (0b011, 1u8, Some(SmolStr::new_static("1"))),
        (0b100, 2u8, Some(SmolStr::new_static("2"))),
        (0b010, 2u8, Some(SmolStr::new_static("2"))),
        (0b001, 2u8, Some(SmolStr::new_static("2"))),
        (0b000, 3u8, Some(SmolStr::new_static("3"))),
    ];
    for (bits, expected_count, expected_label) in cases {
        let mask = CategoryMask::from_bits(bits);
        let count = disabled_category_count(mask);
        assert_eq!(count, expected_count);
        assert_eq!(filter_inline_label(count), expected_label);
    }
    assert_eq!(disabled_category_count(CategoryMask(0xFF)), 0);
    assert_eq!(filter_inline_label(4), Some(SmolStr::new_static("3")));
}

#[test]
fn alerts_icon_switches_only_when_both_channels_disabled() {
    assert_eq!(
        alerts_icon_for(NewsAlertConfig {
            sound_enabled: true,
            toast_enabled: true,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(NewsAlertConfig {
            sound_enabled: true,
            toast_enabled: false,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(NewsAlertConfig {
            sound_enabled: false,
            toast_enabled: true,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(NewsAlertConfig {
            sound_enabled: false,
            toast_enabled: false,
        }),
        IconName::BellSlash
    );
}

#[test]
fn ai_status_hint_key_covers_all_seven_states() {
    assert_eq!(ai_status_hint_key(LocalTranslationStatus::Ready), None);
    assert_eq!(ai_status_hint_key(LocalTranslationStatus::Standby), None);
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::Loading),
        Some("widget.news.translate_model_loading_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::ModelUnset),
        Some("widget.news.translate_model_missing_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::ModelFileMissing),
        Some("widget.news.translate_model_file_missing_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::Failed),
        Some("widget.news.translate_model_load_failed_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::Unavailable),
        Some("widget.news.translate_unavailable")
    );
}
