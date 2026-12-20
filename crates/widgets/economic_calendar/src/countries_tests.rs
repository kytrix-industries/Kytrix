use i18n::locale::Locale;
use i18n_locales::catalog::embedded;
use smol_str::SmolStr;

use super::countries::*;

#[test]
fn static_country_table_is_sorted_unique_and_localized() {
    let i18n = embedded();
    for window in COUNTRIES.windows(2) {
        assert!(
            window[0].code < window[1].code,
            "countries not strictly sorted: {} vs {}",
            window[0].code,
            window[1].code
        );
    }
    for (idx, meta) in COUNTRIES.iter().enumerate() {
        assert_eq!(lookup_country_index(meta.code), Some(idx as u16));
        assert_eq!(
            lookup_country_index(&meta.code.to_ascii_lowercase()),
            Some(idx as u16)
        );
        assert!(!meta.currency.is_empty());
        assert!(!meta.aliases_lower.is_empty());
        for locale in Locale::ALL {
            assert!(
                i18n.try_text(locale, meta.i18n_key).is_some(),
                "missing translation for {} in {:?}",
                meta.i18n_key,
                locale
            );
        }
    }
}

#[test]
fn region_presets_reference_valid_countries_and_search_matches_aliases() {
    for preset in RegionPreset::ALL {
        assert!(!preset.codes().is_empty());
        for code in preset.codes() {
            assert!(
                lookup_country(code).is_some(),
                "missing country {code} in preset {:?}",
                preset
            );
        }
    }

    let us = lookup_country(" us ").expect("US");
    assert_eq!(us.currency, "USD");
    assert!(country_matches_query_lower(us, "usd"));
    assert!(country_matches_query_lower(us, "fed"));
    assert!(country_matches_query_lower(us, ""));
    assert!(!country_matches_query_lower(us, "boj"));

    assert_eq!(default_currency_for_country("uk"), Some("GBP"));
    assert_eq!(default_currency_for_country("gb"), Some("GBP"));
    assert_eq!(normalize_country_code("  eu "), "EU");
}

#[test]
fn country_bitset_tracks_256_slots() {
    let mut bitset = CountryBitset::EMPTY;
    assert!(bitset.is_empty());
    let us_idx = lookup_country_index("US").expect("US");
    bitset.set(us_idx);
    bitset.set(255);
    assert!(!bitset.is_empty());
    assert!(bitset.contains(us_idx));
    assert!(bitset.contains(255));
    assert!(!bitset.contains(lookup_country_index("JP").expect("JP")));

    let from_codes =
        CountryBitset::from_static_codes(&[SmolStr::new_static("US"), SmolStr::new_static("JP")]);
    assert!(from_codes.contains(us_idx));
    assert!(from_codes.contains(lookup_country_index("JP").expect("JP")));
}
