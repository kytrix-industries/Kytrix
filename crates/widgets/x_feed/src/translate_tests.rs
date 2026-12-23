use i18n::locale::Locale;
use smol_str::SmolStr;

use super::translate::*;

#[test]
fn target_language_maps_supported_locales() {
    assert_eq!(target_language_for_locale(Locale::En), "en");
    assert_eq!(target_language_for_locale(Locale::ZhCn), "zh");
}

#[test]
fn needs_translation_skips_target_script_urls_handles_and_numbers() {
    assert!(!needs_translation(
        "https://t.co/xyz @elonmusk #BTC $SOL 12345!!!",
        "en"
    ));
    assert!(!needs_translation(
        "https://t.co/xyz @elonmusk #BTC $SOL 12345!!!",
        "zh"
    ));

    assert!(!needs_translation(
        "Breaking: Federal Reserve holds rates steady https://x.com/1",
        "en"
    ));
    assert!(needs_translation(
        "Breaking: Federal Reserve holds rates steady https://x.com/1",
        "zh"
    ));

    assert!(!needs_translation(
        "比特币突破十万美元大关 @btc #Crypto",
        "zh"
    ));
    assert!(needs_translation(
        "比特币突破十万美元大关 @btc #Crypto",
        "en"
    ));

    assert!(needs_translation("東京市場で日経平均が上昇", "zh"));
    assert!(needs_translation("東京市場で日経平均が上昇", "en"));

    assert_eq!(needs_translation_en_zh(""), (false, false));
    assert_eq!(needs_translation_en_zh("!!! ... ---"), (false, false));
    assert_eq!(
        needs_translation_en_zh("https://x.com/1 @user #BTC $ETH 99.5%"),
        (false, false)
    );
    assert_eq!(
        needs_translation_en_zh("(@user) Macro CPI print"),
        (false, true)
    );
    assert_eq!(needs_translation_en_zh("Café résumé"), (false, true));
    assert_eq!(needs_translation_en_zh("比特币突破十万美元"), (true, false));
    assert_eq!(needs_translation_en_zh("한국어 뉴스"), (true, true));
}

#[test]
fn cache_enforces_lru_capacity_and_guards_stale_target_language_responses() {
    let mut cache = TranslationCache::new(3, "zh");

    assert!(cache.mark_loading(1, "zh"));
    assert!(!cache.mark_loading(1, "zh"));
    assert!(cache.finish_ready(
        1,
        "zh",
        SmolStr::new_static("你好"),
        Some(SmolStr::new_static("引用")),
    ));
    let entry = cache.peek_current(1).expect("entry");
    assert_eq!(
        entry.status,
        TranslationStatus::Ready {
            main: SmolStr::new_static("你好"),
            quote: Some(SmolStr::new_static("引用")),
        }
    );
    assert!(!entry.collapsed);
    assert_eq!(entry.revision, 2);

    assert!(cache.toggle_collapsed(1));
    assert!(cache.peek_current(1).expect("entry").collapsed);
    assert_eq!(cache.peek_current(1).expect("entry").revision, 3);

    assert!(cache.set_current_target_lang("en"));
    assert!(cache.peek_current(1).is_none());

    let applies_to_ui = cache.finish_ready(2, "zh", SmolStr::new_static("旧目标语言译文"), None);
    assert!(!applies_to_ui);
    assert!(cache.peek(2, "zh").is_some());
    assert!(cache.peek_current(2).is_none());

    assert!(cache.finish_failed(3, "en", SmolStr::new_static("timeout")));
    assert!(!cache.toggle_collapsed(3));

    let _ = cache.get(1, "zh");
    assert!(cache.finish_ready(4, "en", SmolStr::new_static("hello"), None));
    assert_eq!(cache.len(), 3);
    assert!(cache.peek(1, "zh").is_some());
    assert!(cache.peek(2, "zh").is_none());

    cache.clear();
    assert!(cache.is_empty());
}

#[test]
fn revision_remains_monotonic_across_lru_eviction_and_clear() {
    let mut cache = TranslationCache::new(2, "zh");
    assert!(cache.mark_loading(1, "zh"));
    let rev_loading = cache.peek_current(1).expect("loading").revision;

    assert!(cache.finish_ready(2, "zh", SmolStr::new_static("二"), None));
    assert!(cache.finish_ready(3, "zh", SmolStr::new_static("三"), None));
    assert!(cache.peek_current(1).is_none());

    assert!(cache.finish_ready(1, "zh", SmolStr::new_static("一"), None));
    let rev_reloaded = cache.peek_current(1).expect("reloaded").revision;
    assert!(rev_reloaded > rev_loading);

    cache.clear();
    assert!(cache.mark_loading(1, "zh"));
    let rev_after_clear = cache.peek_current(1).expect("after clear").revision;
    assert!(rev_after_clear > rev_reloaded);
}

#[test]
fn clear_loading_removes_only_loading_entries_for_matching_language() {
    let mut cache = TranslationCache::new(8, "zh");
    assert!(cache.mark_loading(10, "zh"));
    assert!(!cache.mark_loading(11, "en"));
    assert!(cache.finish_ready(12, "zh", SmolStr::new_static("就绪"), None));
    assert!(cache.finish_failed(13, "zh", SmolStr::new_static("err")));

    assert!(cache.clear_loading(10, "zh"));
    assert!(cache.peek(10, "zh").is_none());
    assert!(!cache.clear_loading(10, "zh"));

    assert!(!cache.clear_loading(11, "en"));
    assert!(cache.peek(11, "en").is_none());

    assert!(!cache.clear_loading(12, "zh"));
    assert!(cache.peek_current(12).is_some());
    assert!(!cache.clear_loading(13, "zh"));
    assert!(cache.peek_current(13).is_some());
}
