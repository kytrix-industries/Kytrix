use std::{
    collections::{BTreeSet, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use proptest::prelude::*;

use crate::{
    catalog::{I18n, StaticEntry, hash_key, mph_slot},
    error::I18nError,
    locale::Locale,
    t,
    template::{ParsedTemplate, ParsedTemplatePart, StaticTemplate, StaticTemplatePart},
    translate::Translate,
};

#[test]
fn locale_default_metadata_and_u8_mapping() {
    assert_eq!(Locale::default(), Locale::En);
    assert_eq!(Locale::ALL, [Locale::En, Locale::ZhCn]);
    assert_eq!(Locale::En.as_str(), "en");
    assert_eq!(Locale::ZhCn.as_str(), "zh-CN");
    assert_eq!(Locale::En.index(), 0);
    assert_eq!(Locale::ZhCn.index(), 1);
    assert_eq!(Locale::from_u8(0), Locale::En);
    assert_eq!(Locale::from_u8(1), Locale::ZhCn);
    assert_eq!(Locale::from_u8(99), Locale::En);
    assert_eq!(Locale::try_from(0), Ok(Locale::En));
    assert_eq!(Locale::try_from(1), Ok(Locale::ZhCn));
    assert_eq!(Locale::try_from(2), Err(2));
}

#[test]
fn locale_parse_hash_ord_and_serde_roundtrip() {
    assert_eq!(Locale::parse("en"), Some(Locale::En));
    assert_eq!(Locale::parse("EN"), Some(Locale::En));
    assert_eq!(Locale::parse("zh-CN"), Some(Locale::ZhCn));
    assert_eq!(Locale::parse("ZH-cn"), Some(Locale::ZhCn));
    assert_eq!(Locale::parse("fr"), None);
    assert_eq!(Locale::parse(""), None);

    let mut set = HashSet::new();
    set.insert(Locale::En);
    set.insert(Locale::ZhCn);
    assert_eq!(set.len(), 2);
    assert!(Locale::En < Locale::ZhCn);
    assert_eq!(Locale::En.cmp(&Locale::ZhCn), std::cmp::Ordering::Less);
    assert_eq!(
        Locale::En.partial_cmp(&Locale::ZhCn),
        Some(std::cmp::Ordering::Less)
    );

    let json_en = serde_json::to_string(&Locale::En).unwrap();
    let json_zh = serde_json::to_string(&Locale::ZhCn).unwrap();
    assert_eq!(json_en, "\"en\"");
    assert_eq!(json_zh, "\"zh-CN\"");
    assert_eq!(
        serde_json::from_str::<Locale>(&json_en).unwrap(),
        Locale::En
    );
    assert_eq!(
        serde_json::from_str::<Locale>(&json_zh).unwrap(),
        Locale::ZhCn
    );
    assert!(serde_json::from_str::<Locale>("\"jp\"").is_err());
}

#[test]
fn parsed_template_interpolation_escaping_errors_and_heap_spill() {
    let ok = ParsedTemplate::parse("common.ok", "OK").unwrap();
    assert_eq!(ok.render_static().as_str(), "OK");
    assert_eq!(ok.render(&[("x", &1)]).as_str(), "OK");
    assert!(ok.param_names().is_empty());

    let percent = ParsedTemplate::parse("common.percent", "100% literal").unwrap();
    assert_eq!(percent.render_static().as_str(), "100% literal");

    let trailing_percent = ParsedTemplate::parse("common.tp", "100%").unwrap();
    assert_eq!(trailing_percent.render_static().as_str(), "100%");

    let escaped = ParsedTemplate::parse("common.escaped", "Literal %%{name} and %{name}!").unwrap();
    assert_eq!(escaped.render_static().as_str(), "Literal %{name} and !");
    assert_eq!(
        escaped.render(&[("name", &"Kytrix")]).as_str(),
        "Literal %{name} and Kytrix!"
    );

    let pct_before_param = ParsedTemplate::parse("common.pct_param", "50%%%{unit}").unwrap();
    assert_eq!(
        pct_before_param.render(&[("unit", &"OFF")]).as_str(),
        "50%OFF"
    );

    let double_escaped_before_param =
        ParsedTemplate::parse("common.double_esc", "%%%%{name} %{name}").unwrap();
    assert_eq!(
        double_escaped_before_param
            .render(&[("name", &"X")])
            .as_str(),
        "%%{name} X"
    );

    let repeated = ParsedTemplate::parse("common.rep", "%{a}-%{b}-%{a}").unwrap();
    assert_eq!(
        repeated
            .param_names()
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert_eq!(
        repeated
            .render(&[("a", &"1"), ("b", &"2"), ("a", &"3")])
            .as_str(),
        "3-2-3"
    );

    let spill_tpl = ParsedTemplate::parse("common.spill", "prefix:%{big}:suffix").unwrap();
    let big_val = "X".repeat(320);
    let rendered_spill = spill_tpl.render(&[("big", &big_val)]);
    assert_eq!(rendered_spill.as_str(), format!("prefix:{big_val}:suffix"));

    let huge_lit = format!("{}:%{{v}}", "A".repeat(280));
    let huge_hint_tpl = ParsedTemplate::parse("common.huge_hint", &huge_lit).unwrap();
    let rendered_hint = huge_hint_tpl.render(&[("v", &"ok")]);
    assert!(rendered_hint.starts_with("AAAA"));
    assert!(rendered_hint.ends_with(":ok"));

    assert_eq!(
        ParsedTemplatePart::Literal("a".into()),
        ParsedTemplatePart::Literal("a".into())
    );
    assert_ne!(
        ParsedTemplatePart::Literal("a".into()),
        ParsedTemplatePart::Param("a".into())
    );

    let err = ParsedTemplate::parse("a", "hello %{name").unwrap_err();
    assert!(matches!(
        err,
        I18nError::UnclosedPlaceholder { ref key } if key.as_str() == "a"
    ));
    assert!(err.to_string().contains("unclosed placeholder"));
    assert!(err.to_string().contains("`a`"));

    let err = ParsedTemplate::parse("a", "hello %{}").unwrap_err();
    assert!(matches!(
        err,
        I18nError::EmptyPlaceholder { ref key } if key.as_str() == "a"
    ));
    assert!(err.to_string().contains("empty placeholder"));

    let err = ParsedTemplate::parse("outer.inner", "hello %{bad name}").unwrap_err();
    assert!(matches!(
        err,
        I18nError::InvalidPlaceholder {
            ref key,
            ref name,
        } if key.as_str() == "outer.inner" && name.as_str() == "bad name"
    ));
    assert!(err.to_string().contains("bad name"));
}

#[test]
fn static_catalog_covers_lookup_interpolation_and_introspection() {
    const EN_STATIC: &[StaticEntry] = &[
        StaticEntry {
            key: "common.greeting",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Literal("Hello "),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal(" ("),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal(", "),
                    StaticTemplatePart::Param("count"),
                    StaticTemplatePart::Literal(")"),
                ],
                min_len: 11,
            },
        },
        StaticEntry {
            key: "common.ok",
            template: StaticTemplate::Static("OK"),
        },
    ];
    const ZH_STATIC: &[StaticEntry] = &[
        StaticEntry {
            key: "common.greeting",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Literal("你好 "),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal(" ("),
                    StaticTemplatePart::Param("count"),
                    StaticTemplatePart::Literal(")"),
                ],
                min_len: 10,
            },
        },
        StaticEntry {
            key: "common.ok",
            template: StaticTemplate::Static("确定"),
        },
    ];

    let i18n = I18n::from_static(EN_STATIC, ZH_STATIC);
    assert_eq!(EN_STATIC[0].template, EN_STATIC[0].template);
    assert_ne!(EN_STATIC[0].template, EN_STATIC[1].template);
    assert_eq!(
        StaticTemplatePart::Literal("a"),
        StaticTemplatePart::Literal("a")
    );
    assert_ne!(
        StaticTemplatePart::Literal("a"),
        StaticTemplatePart::Param("a")
    );
    assert_eq!(i18n.text(Locale::En, "common.ok").as_str(), "OK");
    assert_eq!(i18n.text(Locale::ZhCn, "common.ok").as_str(), "确定");
    assert_eq!(i18n.try_text(Locale::En, "missing.key"), None);
    assert_eq!(i18n.text(Locale::En, "missing.key").as_str(), "missing.key");
    assert_eq!(
        i18n.text(Locale::En, "common.greeting").as_str(),
        "Hello  (, )"
    );
    assert_eq!(
        i18n.format(Locale::En, "common.ok", &[("x", &1)]).as_str(),
        "OK"
    );
    assert_eq!(
        i18n.format(
            Locale::En,
            "common.greeting",
            &[("name", &"Kytrix"), ("count", &7)]
        )
        .as_str(),
        "Hello Kytrix (Kytrix, 7)"
    );
    assert_eq!(
        i18n.format(
            Locale::ZhCn,
            "common.greeting",
            &[("name", &"终端"), ("count", &3)]
        )
        .as_str(),
        "你好 终端 (3)"
    );
    assert_eq!(i18n.try_format(Locale::En, "missing", &[]), None);
    assert_eq!(
        i18n.format(Locale::En, "missing", &[("x", &1)]).as_str(),
        "missing"
    );
    assert_eq!(
        i18n.keys(Locale::En)
            .iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>(),
        vec!["common.greeting", "common.ok"]
    );
    assert_eq!(i18n.placeholders(Locale::En, "common.ok"), Some(Vec::new()));
    assert_eq!(
        i18n.placeholders(Locale::En, "common.greeting")
            .unwrap()
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        vec!["count", "name"]
    );
    assert_eq!(i18n.placeholders(Locale::En, "missing"), None);
}

#[test]
#[should_panic(expected = "en static catalog must be sorted")]
fn from_static_panics_on_unsorted_en_entries() {
    const UNSORTED: &[StaticEntry] = &[
        StaticEntry {
            key: "b",
            template: StaticTemplate::Static("B"),
        },
        StaticEntry {
            key: "a",
            template: StaticTemplate::Static("A"),
        },
    ];
    let _ = I18n::from_static(UNSORTED, &[]);
}

#[test]
#[should_panic(expected = "en static catalog must be sorted")]
fn from_static_panics_on_duplicate_prefix_order() {
    const DUP: &[StaticEntry] = &[
        StaticEntry {
            key: "ab",
            template: StaticTemplate::Static("AB"),
        },
        StaticEntry {
            key: "a",
            template: StaticTemplate::Static("A"),
        },
    ];
    let _ = I18n::from_static(DUP, &[]);
}

#[test]
fn mph_catalog_lookup_empty_and_populated() {
    let empty = I18n::from_mph(0, &[], &[], &[], &[]);
    assert_eq!(empty.try_text(Locale::En, "a"), None);
    assert!(empty.keys(Locale::En).is_empty());

    let seed = 0x1234_5678_9abc_def0u64;
    let raw_keys = [
        "a",
        "abcd",
        "abcdefgh",
        "abcdefghijkl",
        "common.longer_key_name",
    ];
    let n = raw_keys.len();
    let bucket_count = 4usize;
    let mut buckets: Vec<Vec<(usize, u64)>> = vec![Vec::new(); bucket_count];
    for (idx, &k) in raw_keys.iter().enumerate() {
        let h = hash_key(k, seed);
        buckets[(h as usize) & (bucket_count - 1)].push((idx, h));
    }
    let mut order: Vec<usize> = (0..bucket_count).collect();
    order.sort_by_key(|&b| std::cmp::Reverse(buckets[b].len()));
    let mut displacements = vec![0u32; bucket_count];
    let mut occupied = vec![false; n];
    let mut slot_to_key = vec![usize::MAX; n];
    for b in order {
        if buckets[b].is_empty() {
            continue;
        }
        'search: for d in 0u32..100_000 {
            let mut local_slots = Vec::with_capacity(buckets[b].len());
            for &(k_idx, h) in &buckets[b] {
                let s = mph_slot(h, d, n);
                if occupied[s] || local_slots.iter().any(|&(prev, _)| prev == s) {
                    continue 'search;
                }
                local_slots.push((s, k_idx));
            }
            displacements[b] = d;
            for (s, k_idx) in local_slots {
                occupied[s] = true;
                slot_to_key[s] = k_idx;
            }
            break;
        }
    }

    let ordered_keys: Vec<&'static str> = slot_to_key.iter().map(|&k| raw_keys[k]).collect();
    let en_templates: Vec<StaticTemplate> = ordered_keys
        .iter()
        .map(|&k| StaticTemplate::Static(k))
        .collect();
    let zh_templates: Vec<StaticTemplate> = ordered_keys
        .iter()
        .map(|_| StaticTemplate::Static("ZH"))
        .collect();

    let displacements_static: &'static [u32] = Box::leak(displacements.into_boxed_slice());
    let keys_static: &'static [&'static str] = Box::leak(ordered_keys.into_boxed_slice());
    let en_static: &'static [StaticTemplate] = Box::leak(en_templates.into_boxed_slice());
    let zh_static: &'static [StaticTemplate] = Box::leak(zh_templates.into_boxed_slice());

    let mph = I18n::from_mph(
        seed,
        displacements_static,
        keys_static,
        en_static,
        zh_static,
    );
    for &k in &raw_keys {
        assert_eq!(mph.try_text(Locale::En, k).as_deref(), Some(k));
        assert_eq!(mph.try_text(Locale::ZhCn, k).as_deref(), Some("ZH"));
    }
    assert_eq!(mph.try_text(Locale::En, "missing.key"), None);
    let mut expected_sorted: Vec<&str> = raw_keys.to_vec();
    expected_sorted.sort();
    assert_eq!(
        mph.keys(Locale::En)
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>(),
        expected_sorted
    );
}

#[test]
fn translate_atomic_locale_switching_and_macro_ergonomics() {
    const EN: &[StaticEntry] = &[
        StaticEntry {
            key: "common.escaped",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Literal("Literal %{name} and "),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal("!"),
                ],
                min_len: 19,
            },
        },
        StaticEntry {
            key: "common.ok",
            template: StaticTemplate::Static("OK"),
        },
        StaticEntry {
            key: "common.only_param",
            template: StaticTemplate::Interpolated {
                parts: &[StaticTemplatePart::Param("only")],
                min_len: 0,
            },
        },
        StaticEntry {
            key: "common.repeated",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Param("a"),
                    StaticTemplatePart::Literal("-"),
                    StaticTemplatePart::Param("b"),
                    StaticTemplatePart::Literal("-"),
                    StaticTemplatePart::Param("a"),
                ],
                min_len: 2,
            },
        },
        StaticEntry {
            key: "common.trailing",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Param("head"),
                    StaticTemplatePart::Literal(" tail"),
                ],
                min_len: 5,
            },
        },
    ];
    const ZH: &[StaticEntry] = &[
        StaticEntry {
            key: "common.escaped",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Literal("原样 %{name} 与 "),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal("！"),
                ],
                min_len: 20,
            },
        },
        StaticEntry {
            key: "common.ok",
            template: StaticTemplate::Static("确定"),
        },
        StaticEntry {
            key: "common.only_param",
            template: StaticTemplate::Interpolated {
                parts: &[StaticTemplatePart::Param("only")],
                min_len: 0,
            },
        },
        StaticEntry {
            key: "common.repeated",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Param("a"),
                    StaticTemplatePart::Literal("-"),
                    StaticTemplatePart::Param("b"),
                    StaticTemplatePart::Literal("-"),
                    StaticTemplatePart::Param("a"),
                ],
                min_len: 2,
            },
        },
        StaticEntry {
            key: "common.trailing",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Param("head"),
                    StaticTemplatePart::Literal(" 结尾"),
                ],
                min_len: 7,
            },
        },
    ];

    let i18n = Arc::new(I18n::from_static(EN, ZH));
    let tr = Translate::new(Arc::clone(&i18n), Locale::En);
    let tr2 = tr.clone();

    assert!(Arc::ptr_eq(tr.catalog(), &i18n));
    assert_eq!(tr.locale(), Locale::En);
    assert!(!tr.set_locale(Locale::En));
    assert_eq!(t!(tr, "common.ok").as_str(), "OK");
    assert_eq!(t!(tr, "common.ok",).as_str(), "OK");
    assert_eq!(tr.try_text("common.ok").unwrap().as_str(), "OK");

    let name = "Kytrix";
    assert_eq!(
        t!(tr, "common.escaped", name).as_str(),
        "Literal %{name} and Kytrix!"
    );
    assert_eq!(
        t!(tr, "common.repeated", a = "X", b = 42, a = "Y").as_str(),
        "Y-42-Y"
    );
    assert_eq!(
        tr.try_format("common.trailing", &[("head", &"start")])
            .unwrap()
            .as_str(),
        "start tail"
    );
    assert_eq!(t!(tr, "common.only_param", only = "val").as_str(), "val");

    assert!(tr.set_locale(Locale::ZhCn));
    assert!(!tr.set_locale(Locale::ZhCn));
    assert_eq!(tr2.locale(), Locale::ZhCn);
    assert_eq!(t!(tr2, "common.ok").as_str(), "确定");
    assert_eq!(
        t!(tr2, "common.escaped", name = "终端").as_str(),
        "原样 %{name} 与 终端！"
    );
}

#[test]
fn translate_concurrent_readers_observe_consistent_locales() {
    const EN_STATIC: &[StaticEntry] = &[StaticEntry {
        key: "msg.status",
        template: StaticTemplate::Interpolated {
            parts: &[
                StaticTemplatePart::Literal("EN:"),
                StaticTemplatePart::Param("code"),
            ],
            min_len: 3,
        },
    }];
    const ZH_STATIC: &[StaticEntry] = &[StaticEntry {
        key: "msg.status",
        template: StaticTemplate::Interpolated {
            parts: &[
                StaticTemplatePart::Literal("ZH:"),
                StaticTemplatePart::Param("code"),
            ],
            min_len: 3,
        },
    }];

    let catalog = Arc::new(I18n::from_static(EN_STATIC, ZH_STATIC));
    let writer = Translate::new(catalog, Locale::En);
    let stop = Arc::new(AtomicBool::new(false));

    let handles: Vec<_> = (0..4)
        .map(|tid| {
            let reader = writer.clone();
            let stop_flag = Arc::clone(&stop);
            thread::spawn(move || {
                let mut iterations = 0usize;
                while !stop_flag.load(Ordering::Acquire) || iterations < 200 {
                    let rendered = t!(reader, "msg.status", code = tid);
                    let expected_en = format!("EN:{tid}");
                    let expected_zh = format!("ZH:{tid}");
                    assert!(
                        rendered.as_str() == expected_en || rendered.as_str() == expected_zh,
                        "unexpected torn translation: {rendered}"
                    );
                    iterations += 1;
                }
            })
        })
        .collect();

    for step in 0..500 {
        let next = if step % 2 == 0 {
            Locale::ZhCn
        } else {
            Locale::En
        };
        writer.set_locale(next);
    }
    writer.set_locale(Locale::ZhCn);
    stop.store(true, Ordering::Release);

    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(writer.locale(), Locale::ZhCn);
    assert_eq!(t!(writer, "msg.status", code = 9).as_str(), "ZH:9");
}

fn placeholder_name_strategy() -> impl Strategy<Value = String> {
    "[A-Za-z0-9_-]{1,12}"
}

fn safe_literal_strategy() -> impl Strategy<Value = String> {
    "[A-Za-z0-9 .,!?:;_/+-]{0,20}"
}

proptest! {
    #[test]
    fn proptest_locale_from_u8_and_parse(raw in any::<u8>(), code in ".*") {
        let expected = if raw == 1 { Locale::ZhCn } else { Locale::En };
        prop_assert_eq!(Locale::from_u8(raw), expected);

        let parsed = Locale::parse(&code);
        if code.eq_ignore_ascii_case("en") {
            prop_assert_eq!(parsed, Some(Locale::En));
        } else if code.eq_ignore_ascii_case("zh-cn") {
            prop_assert_eq!(parsed, Some(Locale::ZhCn));
        } else {
            prop_assert_eq!(parsed, None);
        }
    }

    #[test]
    fn proptest_template_interpolation_and_escaping(
        segments in prop::collection::vec(
            (safe_literal_strategy(), prop::option::of(placeholder_name_strategy()), 0u8..4u8),
            1..6
        ),
        arg_values in prop::collection::vec("[A-Za-z0-9 _-]{0,16}", 1..6),
    ) {
        let mut raw = String::new();
        let mut expected_params = BTreeSet::new();

        for (lit, maybe_param, escape_mode) in &segments {
            raw.push_str(lit);
            match escape_mode {
                1 => raw.push_str("%%{esc}"),
                2 => raw.push_str("%%"),
                _ => {}
            }
            if let Some(param) = maybe_param {
                raw.push_str("%{");
                raw.push_str(param);
                raw.push('}');
                expected_params.insert(param.clone());
            }
        }

        let tpl = ParsedTemplate::parse("prop.key", &raw).unwrap();
        let parsed_params: Vec<String> = tpl
            .param_names()
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let expected_sorted: Vec<String> = expected_params.iter().cloned().collect();
        prop_assert_eq!(parsed_params, expected_sorted);

        let mut arg_pairs: Vec<(String, String)> = Vec::new();
        for (idx, name) in expected_params.iter().enumerate() {
            let val = &arg_values[idx % arg_values.len()];
            arg_pairs.push((name.clone(), val.clone()));
        }
        let arg_refs: Vec<(&str, &dyn std::fmt::Display)> = arg_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v as &dyn std::fmt::Display))
            .collect();

        let rendered = tpl.render(&arg_refs);

        let mut expected_rendered = String::new();
        for (lit, maybe_param, escape_mode) in &segments {
            expected_rendered.push_str(lit);
            match escape_mode {
                1 => expected_rendered.push_str("%{esc}"),
                2 => expected_rendered.push('%'),
                _ => {}
            }
            if let Some(param) = maybe_param
                && let Some((_, val)) = arg_pairs.iter().find(|(k, _)| k == param)
            {
                expected_rendered.push_str(val);
            }
        }

        prop_assert_eq!(rendered.as_str(), expected_rendered.as_str());
    }

    #[test]
    fn proptest_template_arg_override_and_missing_omission(
        first_a in "[A-Za-z0-9]{1,8}",
        last_a in "[A-Za-z0-9]{1,8}",
        val_b in any::<i32>(),
        extra_key in "[A-Za-z0-9]{1,8}",
    ) {
        let tpl = ParsedTemplate::parse("k", "%{a}:%{b}:%{missing}:%{a}").unwrap();
        let args: &[(&str, &dyn std::fmt::Display)] = &[
            ("a", &first_a),
            ("b", &val_b),
            ("extra", &extra_key),
            ("a", &last_a),
        ];
        let rendered = tpl.render(args);
        let expected = format!("{last_a}:{val_b}::{last_a}");
        prop_assert_eq!(rendered.as_str(), expected.as_str());
    }

    #[test]
    fn proptest_arbitrary_inputs_never_panic(raw_tpl in ".*") {
        let _ = ParsedTemplate::parse("fuzz.key", &raw_tpl);
    }
}
