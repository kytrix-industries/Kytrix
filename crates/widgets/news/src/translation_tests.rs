use ahash::AHashSet;
use i18n::locale::Locale;
use smol_str::SmolStr;

use super::translation::*;

#[test]
fn manual_priority_precedes_auto_and_failed_items_do_not_auto_loop() {
    let mut ctrl = NewsTranslationController::new();
    let gen0 = ctrl.generation();

    ctrl.enqueue_auto(SmolStr::new_static("a1"), false, Locale::ZhCn);
    assert_eq!(ctrl.auto_queue_len(), 0);

    ctrl.enqueue_auto(SmolStr::new_static("a1"), true, Locale::ZhCn);
    ctrl.enqueue_auto(SmolStr::new_static("a2"), true, Locale::ZhCn);
    ctrl.enqueue_manual(SmolStr::new_static("m1"), Locale::ZhCn);

    let batch = ctrl
        .take_next_batch(Locale::ZhCn, |id| {
            Some((
                Some(SmolStr::new(format!("Title {id}"))),
                SmolStr::new(format!("Body {id}")),
            ))
        })
        .expect("batch");
    assert_eq!(batch.generation, gen0);
    assert_eq!(
        batch.wire_ids,
        vec![
            SmolStr::new_static("m1"),
            SmolStr::new_static("a1"),
            SmolStr::new_static("a2")
        ]
    );
    assert_eq!(ctrl.pending_len(), 3);
    assert_eq!(
        ctrl.state_for("m1", Locale::ZhCn),
        TranslationEntryState::Pending
    );

    assert!(ctrl.apply_batch_result(
        gen0,
        Locale::ZhCn,
        &[SmolStr::new_static("m1")],
        Ok(vec![
            (SmolStr::new_static("m1:t"), "标题 m1".to_owned()),
            (SmolStr::new_static("m1:c"), "正文 m1".to_owned()),
        ]),
    ));
    assert_eq!(
        ctrl.state_for("m1", Locale::ZhCn),
        TranslationEntryState::Ready(TranslatedNews {
            title: Some(SmolStr::new_static("标题 m1")),
            content: SmolStr::new_static("正文 m1"),
        })
    );

    assert!(ctrl.apply_batch_result(
        gen0,
        Locale::ZhCn,
        &[SmolStr::new_static("a1"), SmolStr::new_static("a2")],
        Err(SmolStr::new_static("model failed")),
    ));
    assert_eq!(
        ctrl.state_for("a1", Locale::ZhCn),
        TranslationEntryState::Failed(SmolStr::new_static("model failed"))
    );

    ctrl.enqueue_auto(SmolStr::new_static("a1"), true, Locale::ZhCn);
    assert_eq!(ctrl.auto_queue_len(), 0);

    ctrl.enqueue_manual(SmolStr::new_static("a1"), Locale::ZhCn);
    assert_eq!(ctrl.manual_queue_len(), 1);
    assert_eq!(
        ctrl.state_for("a1", Locale::ZhCn),
        TranslationEntryState::Idle
    );
}

#[test]
fn lru_cache_bounds_at_512_and_generation_drops_stale_results() {
    let mut ctrl = NewsTranslationController::new();
    for i in 0..(MAX_TRANSLATION_CACHE + 20) {
        let id = SmolStr::new(format!("w_{i}"));
        ctrl.enqueue_auto(id.clone(), true, Locale::ZhCn);
        let batch = ctrl
            .take_next_batch(Locale::ZhCn, |w| Some((None, SmolStr::new(w))))
            .expect("batch");
        assert!(ctrl.apply_batch_result(
            batch.generation,
            Locale::ZhCn,
            &batch.wire_ids,
            Ok(vec![(SmolStr::new(format!("{id}:c")), format!("译_{i}"))]),
        ));
    }
    assert_eq!(ctrl.cache_len(), MAX_TRANSLATION_CACHE);
    assert!(ctrl.peek_translated("w_0", Locale::ZhCn).is_none());
    assert!(ctrl.translated_for("w_531", Locale::ZhCn).is_some());

    ctrl.enqueue_manual(SmolStr::new_static("stale_item"), Locale::En);
    let batch = ctrl
        .take_next_batch(Locale::En, |w| Some((None, SmolStr::new(w))))
        .expect("batch");
    ctrl.invalidate_generation();
    assert!(!ctrl.apply_batch_result(
        batch.generation,
        Locale::En,
        &batch.wire_ids,
        Ok(vec![(
            SmolStr::new_static("stale_item:c"),
            "Should be ignored".to_owned(),
        )]),
    ));
    assert!(ctrl.peek_translated("stale_item", Locale::En).is_none());

    assert!(!ctrl.is_showing_original("w_531"));
    assert!(ctrl.toggle_show_original("w_531"));
    assert!(ctrl.is_showing_original("w_531"));
    ctrl.set_show_original("w_531", false);
    assert!(!ctrl.is_showing_original("w_531"));

    ctrl.clear();
    assert_eq!(ctrl.cache_len(), 0);
}

#[test]
fn batch_size_is_capped_at_four() {
    let mut ctrl = NewsTranslationController::new();
    for i in 0..7 {
        ctrl.enqueue_auto(SmolStr::new(format!("b_{i}")), true, Locale::En);
    }
    let batch = ctrl
        .take_next_batch(Locale::En, |w| Some((None, SmolStr::new(w))))
        .expect("batch");
    assert_eq!(batch.wire_ids.len(), TRANSLATION_BATCH_SIZE);
    assert_eq!(ctrl.auto_queue_len(), 3);
}

#[test]
fn retain_auto_queue_prunes_off_viewport_without_touching_manual_or_pending() {
    let mut ctrl = NewsTranslationController::new();
    ctrl.enqueue_manual(SmolStr::new_static("p1"), Locale::ZhCn);
    let _ = ctrl
        .take_next_batch(Locale::ZhCn, |w| Some((None, SmolStr::new(w))))
        .expect("pending batch");

    ctrl.enqueue_manual(SmolStr::new_static("m_keep"), Locale::ZhCn);
    ctrl.enqueue_auto(SmolStr::new_static("a_vis"), true, Locale::ZhCn);
    ctrl.enqueue_auto(SmolStr::new_static("a_off"), true, Locale::ZhCn);

    let mut keep = AHashSet::new();
    keep.insert(SmolStr::new_static("a_vis"));
    ctrl.retain_auto_queue(&keep);

    assert_eq!(ctrl.pending_len(), 1);
    assert_eq!(ctrl.manual_queue_len(), 1);
    assert_eq!(ctrl.auto_queue_len(), 1);

    let next = ctrl
        .take_next_batch(Locale::ZhCn, |w| Some((None, SmolStr::new(w))))
        .expect("next batch");
    assert_eq!(
        next.wire_ids,
        vec![SmolStr::new_static("m_keep"), SmolStr::new_static("a_vis")]
    );
}
