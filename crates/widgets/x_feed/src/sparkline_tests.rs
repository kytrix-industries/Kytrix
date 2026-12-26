use market_model::{
    instrument::ListingKey,
    venue::{BINANCE_SPOT, VenueId, VenueRoute},
};
use ui::{
    chart::{ChartContent, ChartLayer},
    math::{LogicalPoint, LogicalSize, px},
    theme::{MarketColorScheme, Theme, ThemeConfig},
};

use crate::{
    market::{SparklinePoint, SparklineSeries, SpotQuote},
    sparkline::{SparklineCache, SparklineSlot},
};

fn sample_series(start_ms: i64, end_ms: i64) -> SparklineSeries {
    let step = (end_ms - start_ms) / 9;
    let prices = [
        100.0, 101.0, 100.5, 102.0, 103.5, 102.8, 104.0, 105.0, 104.5, 106.0,
    ];
    SparklineSeries {
        points: prices
            .iter()
            .enumerate()
            .map(|(i, &price)| SparklinePoint {
                timestamp_ms: start_ms + i as i64 * step,
                price,
            })
            .collect(),
        open_ref: 100.0,
        window_start_ms: start_ms,
        window_end_ms: end_ms,
        fetched_at_ms: end_ms,
        version: 1,
    }
}

#[test]
fn sparkline_batch_merges_mesh_bars_polylines_and_tweet_timestamp_marker() {
    let btc_key = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let eth_key = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "ETH/USDT",
    );

    let start_ms = 1_766_000_000_000;
    let end_ms = start_ms + 86_400_000;
    let btc_series = sample_series(start_ms, end_ms);
    let eth_series = sample_series(start_ms, end_ms);

    let btc_quote = SpotQuote {
        last: 106.0,
        open_or_prev_close: 100.0,
        change_pct: 6.0,
        timestamp_ms: end_ms,
        version: 1,
    };
    let eth_quote = SpotQuote {
        last: 96.0,
        open_or_prev_close: 100.0,
        change_pct: -4.0,
        timestamp_ms: end_ms,
        version: 1,
    };

    let slots = vec![
        SparklineSlot {
            listing_key: btc_key.clone(),
            post_timestamp_ms: start_ms + 43_200_000,
            chart_origin: LogicalPoint::new(px(10.0), px(10.0)),
            chart_size: LogicalSize::new(px(96.0), px(28.0)),
        },
        SparklineSlot {
            listing_key: eth_key,
            post_timestamp_ms: start_ms - 10_000,
            chart_origin: LogicalPoint::new(px(10.0), px(60.0)),
            chart_size: LogicalSize::new(px(96.0), px(28.0)),
        },
    ];

    let mut cache = SparklineCache::new();
    let mut content = ChartContent::default();
    let theme_intl = Theme::dark();

    cache.build_viewport_batch_into(
        &slots,
        |k| {
            if k == &btc_key {
                Some(&btc_series)
            } else {
                Some(&eth_series)
            }
        },
        |k| {
            if k == &btc_key {
                Some(&btc_quote)
            } else {
                Some(&eth_quote)
            }
        },
        &theme_intl.palette,
        MarketColorScheme::International,
        &mut content,
    );

    assert_eq!(cache.resamples_total(), 2);
    assert_eq!(cache.cache_hits_total(), 0);
    assert!(matches!(content.layers.first(), Some(ChartLayer::Mesh(_))));

    let polyline_count = content
        .layers
        .iter()
        .filter(|l| matches!(l, ChartLayer::Polyline(_)))
        .count();
    let bar_layers: Vec<_> = content
        .layers
        .iter()
        .filter_map(|l| match l {
            ChartLayer::Bars(b) => Some(b.len()),
            _ => None,
        })
        .collect();
    let disc_layers: Vec<_> = content
        .layers
        .iter()
        .filter_map(|l| match l {
            ChartLayer::Discs(d) => Some(d.len()),
            _ => None,
        })
        .collect();

    assert_eq!(polyline_count, 2);
    assert_eq!(bar_layers, vec![12]);
    assert_eq!(disc_layers, vec![3]);
    let bars_idx = content
        .layers
        .iter()
        .position(|l| matches!(l, ChartLayer::Bars(_)))
        .expect("bars");
    let first_poly_idx = content
        .layers
        .iter()
        .position(|l| matches!(l, ChartLayer::Polyline(_)))
        .expect("polyline");
    assert!(bars_idx < first_poly_idx);

    let intl_first_line_color = content
        .layers
        .iter()
        .find_map(|l| match l {
            ChartLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .expect("polyline");
    assert_eq!(intl_first_line_color, theme_intl.palette.market_up);

    cache.build_viewport_batch_into(
        &slots,
        |k| {
            if k == &btc_key {
                Some(&btc_series)
            } else {
                Some(&eth_series)
            }
        },
        |k| {
            if k == &btc_key {
                Some(&btc_quote)
            } else {
                Some(&eth_quote)
            }
        },
        &theme_intl.palette,
        MarketColorScheme::International,
        &mut content,
    );
    assert_eq!(cache.cache_hits_total(), 2);

    let theme_asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        ..ThemeConfig::default()
    });
    cache.build_viewport_batch_into(
        &slots,
        |k| {
            if k == &btc_key {
                Some(&btc_series)
            } else {
                Some(&eth_series)
            }
        },
        |k| {
            if k == &btc_key {
                Some(&btc_quote)
            } else {
                Some(&eth_quote)
            }
        },
        &theme_asia.palette,
        MarketColorScheme::Asia,
        &mut content,
    );
    let asia_first_line_color = content
        .layers
        .iter()
        .find_map(|l| match l {
            ChartLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .expect("polyline");
    assert_eq!(asia_first_line_color, theme_asia.palette.market_up);
    assert_ne!(asia_first_line_color, intl_first_line_color);

    cache.set_baked_scroll_y(123.5);
    assert!((cache.baked_scroll_y() - 123.5).abs() < 1e-6);
}
