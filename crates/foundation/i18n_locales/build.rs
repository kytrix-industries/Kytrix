use std::{
    collections::BTreeMap,
    env,
    fmt::{self, Write},
    fs,
    path::{Path, PathBuf},
};

use i18n::{
    catalog::{hash_key, mph_slot},
    template::{ParsedTemplate, ParsedTemplatePart},
};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};

enum YamlNode {
    Text(String),
    Map(BTreeMap<String, YamlNode>),
}

impl<'de> Deserialize<'de> for YamlNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;

        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = YamlNode;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or mapping")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(YamlNode::Text(value.to_owned()))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, YamlNode>()? {
                    entries.insert(key, value);
                }
                Ok(YamlNode::Map(entries))
            }
        }

        deserializer.deserialize_any(NodeVisitor)
    }
}

fn flatten_map(
    locale: &str,
    map: BTreeMap<String, YamlNode>,
    prefix: &mut String,
    out: &mut BTreeMap<String, ParsedTemplate>,
) {
    assert!(
        !map.is_empty(),
        "[{locale}] empty yaml mapping under `{prefix}`"
    );
    for (segment, node) in map {
        assert!(
            !segment.is_empty() && segment.trim() == segment,
            "[{locale}] invalid locale key segment `{segment}`"
        );
        let prev_len = prefix.len();
        if !prefix.is_empty() {
            prefix.push('.');
        }
        prefix.push_str(&segment);
        match node {
            YamlNode::Text(raw) => {
                assert!(
                    !raw.trim().is_empty(),
                    "[{locale}] empty translation text for key `{prefix}`"
                );
                let tpl = ParsedTemplate::parse(prefix.as_str(), &raw).unwrap_or_else(|err| {
                    panic!("[{locale}] invalid template for `{prefix}`: {err}")
                });
                let prev = out.insert(prefix.clone(), tpl);
                assert!(prev.is_none(), "[{locale}] duplicate key `{prefix}`");
            }
            YamlNode::Map(children) => {
                flatten_map(locale, children, prefix, out);
            }
        }
        prefix.truncate(prev_len);
    }
}

fn load_locale(locale: &str, path: &Path) -> BTreeMap<String, ParsedTemplate> {
    let source = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read `{}` for `{locale}`: {err}", path.display()));
    let root: YamlNode = serde_saphyr::from_str(&source)
        .unwrap_or_else(|err| panic!("invalid yaml in `{}` for `{locale}`: {err}", path.display()));
    let YamlNode::Map(entries) = root else {
        panic!("root yaml node in `{}` must be a mapping", path.display());
    };
    let mut out = BTreeMap::new();
    let mut prefix = String::new();
    flatten_map(locale, entries, &mut prefix, &mut out);
    out
}

struct MphLayout {
    seed: u64,
    displacements: Vec<u32>,
    slot_to_key_idx: Vec<usize>,
}

fn build_mph(keys: &[&str]) -> MphLayout {
    let n = keys.len();
    assert!(n > 0, "locale table must not be empty");
    let bucket_count = n.div_ceil(2).next_power_of_two().max(1);
    let mask = bucket_count - 1;

    for attempt in 0u64..32 {
        let seed =
            0x9e37_79b9_7f4a_7c15u64.wrapping_add(attempt.wrapping_mul(0xbf58_476d_1ce4_e5b9));
        let mut buckets: Vec<Vec<(usize, u64)>> = vec![Vec::new(); bucket_count];
        for (idx, &key) in keys.iter().enumerate() {
            let h = hash_key(key, seed);
            buckets[(h as usize) & mask].push((idx, h));
        }

        let mut order: Vec<usize> = (0..bucket_count).collect();
        order.sort_by_key(|&b| std::cmp::Reverse(buckets[b].len()));

        let mut displacements = vec![0u32; bucket_count];
        let mut occupied = vec![false; n];
        let mut slot_to_key_idx = vec![usize::MAX; n];
        let mut placed_all = true;

        for b in order {
            let bucket = &buckets[b];
            if bucket.is_empty() {
                continue;
            }
            let mut found = false;
            let mut local_slots = Vec::with_capacity(bucket.len());
            'search: for d in 0u32..500_000 {
                local_slots.clear();
                for &(key_idx, h) in bucket {
                    let s = mph_slot(h, d, n);
                    if occupied[s] || local_slots.iter().any(|&(prev, _)| prev == s) {
                        continue 'search;
                    }
                    local_slots.push((s, key_idx));
                }
                displacements[b] = d;
                for &(s, key_idx) in &local_slots {
                    occupied[s] = true;
                    slot_to_key_idx[s] = key_idx;
                }
                found = true;
                break;
            }
            if !found {
                placed_all = false;
                break;
            }
        }

        if placed_all {
            for (slot, &key_idx) in slot_to_key_idx.iter().enumerate() {
                assert!(key_idx < n, "unassigned mph slot {slot}");
                let key = keys[key_idx];
                let h = hash_key(key, seed);
                let actual = mph_slot(h, displacements[(h as usize) & mask], n);
                assert_eq!(actual, slot, "mph verification failed for key `{key}`");
            }
            return MphLayout {
                seed,
                displacements,
                slot_to_key_idx,
            };
        }
    }

    panic!("failed to construct minimal perfect hash for {n} locale keys");
}

fn emit_template(out: &mut String, tpl: &ParsedTemplate) {
    match tpl {
        ParsedTemplate::Static(text) => {
            let raw = text.as_str();
            let _ = writeln!(out, "    i18n::template::StaticTemplate::Static({raw:?}),");
        }
        ParsedTemplate::Interpolated { parts, min_len } => {
            let _ = write!(
                out,
                "    i18n::template::StaticTemplate::Interpolated {{ parts: &["
            );
            for part in parts {
                match part {
                    ParsedTemplatePart::Literal(lit) => {
                        let raw = lit.as_str();
                        let _ = write!(
                            out,
                            "i18n::template::StaticTemplatePart::Literal({raw:?}), "
                        );
                    }
                    ParsedTemplatePart::Param(param) => {
                        let raw = param.as_str();
                        let _ = write!(out, "i18n::template::StaticTemplatePart::Param({raw:?}), ");
                    }
                }
            }
            let _ = writeln!(out, "], min_len: {min_len} }},");
        }
    }
}

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set"));
    let en_path = manifest_dir.join("locales").join("en.yaml");
    let zh_path = manifest_dir.join("locales").join("zh-CN.yaml");
    println!("cargo::rerun-if-changed=locales/en.yaml");
    println!("cargo::rerun-if-changed=locales/zh-CN.yaml");

    let en = load_locale("en", &en_path);
    let zh = load_locale("zh-CN", &zh_path);

    let en_keys: Vec<&str> = en.keys().map(String::as_str).collect();
    let zh_keys: Vec<&str> = zh.keys().map(String::as_str).collect();
    assert_eq!(
        en_keys, zh_keys,
        "en.yaml and zh-CN.yaml must contain identical key sets"
    );

    for (key, en_tpl) in &en {
        if key.as_str() == "widget.prediction_market.date.clock" {
            continue;
        }
        let zh_tpl = zh.get(key).expect("parity key exists");
        assert_eq!(
            en_tpl.param_names(),
            zh_tpl.param_names(),
            "placeholder mismatch between en.yaml and zh-CN.yaml for key `{key}`"
        );
    }

    let layout = build_mph(&en_keys);

    let mut generated = String::with_capacity(256 * 1024);
    let _ = writeln!(generated, "const MPH_SEED: u64 = {:#018x};", layout.seed);
    generated.push_str("const MPH_DISPLACEMENTS: &[u32] = &[\n");
    for chunk in layout.displacements.chunks(16) {
        generated.push_str("    ");
        for &d in chunk {
            let _ = write!(generated, "{d}, ");
        }
        generated.push('\n');
    }
    generated.push_str("];\n");

    generated.push_str("const KEYS: &[&str] = &[\n");
    for &key_idx in &layout.slot_to_key_idx {
        let key = en_keys[key_idx];
        let _ = writeln!(generated, "    {key:?},");
    }
    generated.push_str("];\n");

    generated.push_str("const EN_TEMPLATES: &[i18n::template::StaticTemplate] = &[\n");
    for &key_idx in &layout.slot_to_key_idx {
        let key = en_keys[key_idx];
        emit_template(&mut generated, en.get(key).expect("en key exists"));
    }
    generated.push_str("];\n");

    generated.push_str("const ZH_CN_TEMPLATES: &[i18n::template::StaticTemplate] = &[\n");
    for &key_idx in &layout.slot_to_key_idx {
        let key = en_keys[key_idx];
        emit_template(&mut generated, zh.get(key).expect("zh key exists"));
    }
    generated.push_str("];\n");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR set"));
    fs::write(out_dir.join("embedded_locales.rs"), generated).expect("write embedded_locales.rs");
}
