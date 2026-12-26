use i18n::locale::Locale;
use smol_str::SmolStr;

use crate::translation::{
    MAX_TRANSLATION_CACHE, TranslatedPost, TranslationEntryRef, XFeedTranslationController,
};

#[test]
fn translation_controller_batches_caches_toggles_and_gates_generations() {
    let mut ctrl = XFeedTranslationController::new();
    ctrl.enqueue_auto(10, true, Locale::ZhCn);
    ctrl.enqueue_manual(20, Locale::ZhCn);
    ctrl.enqueue_auto(30, false, Locale::ZhCn);
    assert_eq!(ctrl.manual_queue_len(), 1);
    assert_eq!(ctrl.auto_queue_len(), 1);

    let batch = ctrl
        .take_next_batch(Locale::ZhCn, |id| match id {
            20 => Some((
                SmolStr::new_static("BTC rallies"),
                Some(SmolStr::new_static("Quoted note")),
            )),
            10 => Some((SmolStr::new_static("ETH breaks out"), None)),
            _ => None,
        })
        .expect("batch");
    assert_eq!(batch.post_ids, vec![20, 10]);
    assert_eq!(
        ctrl.peek_state(20, Locale::ZhCn),
        TranslationEntryRef::Pending
    );

    assert!(!ctrl.apply_batch_result(
        batch.generation + 99,
        Locale::ZhCn,
        &batch.post_ids,
        Ok(vec![]),
    ));

    let applied = ctrl.apply_batch_result(
        batch.generation,
        Locale::ZhCn,
        &batch.post_ids,
        Ok(vec![
            (SmolStr::new_static("20:b"), "BTC 上涨".to_owned()),
            (SmolStr::new_static("20:q"), "引用内容".to_owned()),
            (SmolStr::new_static("10:b"), "ETH 突破".to_owned()),
        ]),
    );
    assert!(applied);
    assert_eq!(
        ctrl.peek_translated(20, Locale::ZhCn),
        Some(&TranslatedPost {
            body: SmolStr::new_static("BTC 上涨"),
            quote_body: Some(SmolStr::new_static("引用内容")),
        })
    );
    assert!(
        ctrl.peek_search_haystack(20, Locale::ZhCn)
            .is_some_and(|h| h.contains("btc 上涨") && h.contains("引用内容"))
    );

    assert!(!ctrl.is_showing_original(20));
    assert!(ctrl.toggle_show_original(20));
    assert!(ctrl.is_showing_original(20));
    assert!(!ctrl.toggle_show_original(20));

    let (warm_entries, warm_orig) = ctrl.export_warm();
    let mut restored = XFeedTranslationController::new();
    restored.restore_warm(warm_entries, warm_orig);
    assert_eq!(restored.cache_len(), 2);

    ctrl.invalidate_post(20);
    assert_eq!(ctrl.peek_state(20, Locale::ZhCn), TranslationEntryRef::Idle);
}

#[test]
fn translation_cache_enforces_lru_cap() {
    let mut ctrl = XFeedTranslationController::new();
    for i in 1..=(MAX_TRANSLATION_CACHE as u64 + 16) {
        ctrl.enqueue_manual(i, Locale::En);
        let batch = ctrl
            .take_next_batch(Locale::En, |_| Some((SmolStr::new_static("hello"), None)))
            .expect("batch");
        ctrl.apply_batch_result(
            batch.generation,
            Locale::En,
            &batch.post_ids,
            Ok(vec![(SmolStr::new(format!("{i}:b")), "hi".to_owned())]),
        );
    }
    assert_eq!(ctrl.cache_len(), MAX_TRANSLATION_CACHE);
}
