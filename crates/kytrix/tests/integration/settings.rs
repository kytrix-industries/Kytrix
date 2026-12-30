use std::{collections::BTreeMap, fs::File, sync::Arc, time::Duration};

use audio::catalog::{BUILTIN_PRESETS, DEFAULT_PRESET};
use config::{
    schema::{
        AppConfig, DataTimeZone, MarketColorScheme, NamedProxyConfig, ProxyProtocol, ProxyRoute,
    },
    secret::{SecretKey, SecretStore},
};
use data_core::{
    download::{BoxFuture, DownloadManager, ReleaseFormat, ReleaseManifest, ReleasePlatformAsset},
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use i18n::{locale::Locale, translate::Translate};
use jiff::Timestamp;
use kytrix::{
    app::{
        ai_catalog::{
            catalog_entries, find_catalog_entry, is_model_file_installed, model_file_path,
        },
        ai_runtime::{AiModelRuntimeState, SwappableLocalTranslator},
        avatar::AVATAR_RESOURCE_ID_BASE,
        services::build_proxy_table,
        shell::ShellHostCommand,
    },
    settings::{
        account::{generate_gaze_avatar_svg, rasterize_svg_rgba},
        search::{
            SETTINGS_NAV_ITEMS, SettingsPageId, SettingsSection, filter_nav_items, page_label,
        },
    },
    updater::controller::{UpdaterPhase, current_platform_key},
};
use kytrix_model::session::{
    AccountIdentity, AuthSessionState, LinkedIdentity, OAuthProvider, PlanCode, PlanFeatures,
    SessionEntitlements,
};
use platform_audio::api::RenderStatus;
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use transport::proxy::router::{ProxyRule, RouteKey};
use ui::{
    controls::icon::IconName,
    event::{KeyCode, Modifiers},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme as KitMarketColorScheme,
    tree::{FocusPolicy, NodeId},
};
use url::Url;
use zeroize::Zeroizing;

use crate::harness::{
    ControllableAuthService, TestHarness, assert_color_close, find_node_by_a11y_label,
    find_visible_button_by_text, is_descendant,
};

#[test]
fn settings_search_live_theme_proxy_venues_and_account() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&store), Locale::En);
    let tr_zh = Translate::new(store, Locale::ZhCn);

    let proxy_hits = filter_nav_items("proxy", &tr_en);
    assert!(proxy_hits.contains(&SettingsPageId::ProxyServers));
    assert!(proxy_hits.contains(&SettingsPageId::ProxyRoutes));

    assert!(filter_nav_items("动效", &tr_zh).contains(&SettingsPageId::Appearance));
    assert!(filter_nav_items("时区", &tr_zh).contains(&SettingsPageId::TimeZone));
    assert!(filter_nav_items("长桥", &tr_zh).contains(&SettingsPageId::MarketSources));
    let kalshi_hits = filter_nav_items("kalshi", &tr_en);
    assert!(kalshi_hits.contains(&SettingsPageId::ProxyRoutes));
    assert!(kalshi_hits.contains(&SettingsPageId::MarketSources));
    assert!(filter_nav_items("xyz_no_match", &tr_en).is_empty());

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.market_color_scheme = MarketColorScheme::Asia;
            cfg.reduce_motion = true;
            cfg.locale = Locale::ZhCn;
            cfg.data_time_zone = DataTimeZone::new(8).expect("utc+8");
            Ok(())
        })
        .expect("update config");
    h.sync_config();
    h.step_ms(16.0);

    let theme = h.shell.host().current_theme(h.headless.reactive());
    assert_eq!(theme.config.market_scheme, KitMarketColorScheme::Asia);
    assert!(theme.config.reduce_motion);
    assert_eq!(h.shell.host().language.translate().locale(), Locale::ZhCn);
    assert_eq!(
        h.shell
            .host()
            .current_time_zone(h.headless.reactive())
            .whole_hours(),
        8
    );

    h.rt.block_on(async {
        h.secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("corp")),
                Zeroizing::new("s3cr3t".to_owned()),
            )
            .await
            .expect("set proxy pw");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("app_key"),
                },
                Zeroizing::new("lb-key".to_owned()),
            )
            .await
            .expect("set lb key");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("app_secret"),
                },
                Zeroizing::new("lb-secret".to_owned()),
            )
            .await
            .expect("set lb secret");
        h.secrets
            .set(
                &SecretKey::VenueCredential {
                    venue: SmolStr::new_static("longbridge"),
                    slot: SmolStr::new_static("access_token"),
                },
                Zeroizing::new("lb-token".to_owned()),
            )
            .await
            .expect("set lb token");
    });

    let mut net = h.shell.services().config.current().network.clone();
    net.proxies.insert(
        SmolStr::new_static("corp"),
        NamedProxyConfig {
            protocol: ProxyProtocol::Socks5,
            host: SmolStr::new_static("127.0.0.1"),
            port: 1080,
            username: Some(SmolStr::new_static("alice")),
            has_password: true,
            resolve_dns_at_remote: true,
        },
    );
    net.default_route = ProxyRoute::System;
    net.route_overrides.insert(
        SmolStr::new_static("venue:binance"),
        ProxyRoute::Named {
            name: SmolStr::new_static("corp"),
        },
    );
    let table = h.rt.block_on(build_proxy_table(&net, h.secrets.as_ref()));
    assert!(matches!(table.default, ProxyRule::System));
    match table.overrides.get(&RouteKey::new_static("venue:binance")) {
        Some(ProxyRule::Socks5(ep)) => {
            assert_eq!(ep.host.as_str(), "127.0.0.1");
            assert_eq!(ep.port, 1080);
            assert!(ep.resolve_dns_at_remote);
            let auth = ep.auth.as_ref().expect("auth");
            assert_eq!(auth.username(), "alice");
            assert_eq!(auth.password(), "s3cr3t");
        }
        other => panic!("expected socks5 proxy rule, got {other:?}"),
    }

    h.shell.services().config.bump_longbridge_credentials();

    let svg = generate_gaze_avatar_svg("user-42");
    assert!(svg.contains("<svg"));
    let (rw, rh, rgba) = rasterize_svg_rgba(&svg, 64).expect("rasterize avatar");
    assert_eq!((rw, rh), (64, 64));
    assert_eq!(rgba.len(), 64 * 64 * 4);
    assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));

    let identity = AccountIdentity {
        user_id: SmolStr::new_static("user-42"),
        display_name: SmolStr::new_static("Alice Trader"),
        plan: PlanCode::Pro,
        identities: vec![
            LinkedIdentity {
                provider: OAuthProvider::Google,
                display_handle: Some(SmolStr::new_static("alice@example.com")),
                avatar_url: None,
            },
            LinkedIdentity {
                provider: OAuthProvider::X,
                display_handle: Some(SmolStr::new_static("@alice_trades")),
                avatar_url: None,
            },
        ],
    };
    h.kytrix.set_session(AuthSessionState::SignedIn(identity));
    h.kytrix.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            market_indices: 25,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 50,
        },
        next_change_at: None,
    }));
    h.shell.settings_modal_mut().open(SettingsPageId::Account);
    h.step_ms(16.0);
    assert_eq!(h.shell.host().account.current().as_deref(), Some("user-42"));
    {
        let cfg = h.shell.services().config.current();
        let meta = cfg.account.as_ref().expect("cached account meta");
        assert_eq!(meta.user_id.as_str(), "user-42");
        assert_eq!(meta.display_name.as_str(), "Alice Trader");
        assert_eq!(meta.plan.as_str(), "pro");
        assert_eq!(meta.identities.len(), 2);
    }

    let modal_id = h.shell.settings_modal().active_modal_node().expect("modal");
    let initial_texts: Vec<SmolStr> = h
        .collect_subtree_texts(modal_id)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(initial_texts.iter().any(|t| t == "Alice Trader"));
    assert!(initial_texts.iter().any(|t| t == "Pro"));
    assert!(
        initial_texts
            .iter()
            .any(|t| t == "Google: alice@example.com")
    );
    assert!(initial_texts.iter().any(|t| t == "X: @alice_trades"));
    assert!(
        initial_texts
            .iter()
            .any(|t| t == &tr_zh.text("shell.settings.linked_accounts"))
    );
    assert!(
        initial_texts
            .iter()
            .any(|t| t == &tr_zh.text("shell.settings.features.x_feed.name"))
    );
    assert!(initial_texts.iter().any(|t| t == "50"));
    {
        let win = h.headless.window(h.win_id).expect("win");
        let mut saw_28 = false;
        let mut saw_56 = false;
        let mut saw_google_brand = false;
        let mut saw_x_brand = false;
        for n in widget::headless::assertions::dom_nodes(win) {
            if !n.visible || !is_descendant(win, n.id, modal_id) {
                continue;
            }
            if let Some(img) = win.image_content(n.id) {
                if img.resource_id.0 >= AVATAR_RESOURCE_ID_BASE && img.resource_id.0 < 0xFE00_0000 {
                    let r = win.node_geometry(n.id).expect("avatar geom").world_rect;
                    if (r.size.width.0 - 28.0).abs() <= 0.5 && (r.size.height.0 - 28.0).abs() <= 0.5
                    {
                        saw_28 = true;
                    }
                    if (r.size.width.0 - 56.0).abs() <= 0.5 && (r.size.height.0 - 56.0).abs() <= 0.5
                    {
                        saw_56 = true;
                    }
                }
                if img.resource_id == IconName::BrandGoogle.resource_id() {
                    saw_google_brand = true;
                }
                if img.resource_id == IconName::BrandX.resource_id() {
                    saw_x_brand = true;
                }
            }
        }
        assert!(
            saw_28,
            "Settings sidebar card must render 28px shared avatar"
        );
        assert!(
            saw_56,
            "Settings account header must render 56px shared avatar"
        );
        assert!(
            saw_google_brand,
            "Linked badge must include BrandGoogle icon"
        );
        assert!(saw_x_brand, "Linked badge must include BrandX icon");
    }

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-42"),
            display_name: SmolStr::new_static("Alice Pro"),
            plan: PlanCode::Pro,
            identities: vec![
                LinkedIdentity {
                    provider: OAuthProvider::Google,
                    display_handle: Some(SmolStr::new_static("alice@example.com")),
                    avatar_url: None,
                },
                LinkedIdentity {
                    provider: OAuthProvider::GitHub,
                    display_handle: Some(SmolStr::new_static("alice-gh")),
                    avatar_url: None,
                },
            ],
        }));
    h.step_ms(16.0);
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal_id));
    {
        let cfg = h.shell.services().config.current();
        let meta = cfg.account.as_ref().expect("updated account meta");
        assert_eq!(meta.display_name.as_str(), "Alice Pro");
        assert_eq!(meta.identities.len(), 2);
        assert_eq!(meta.identities[1].provider.as_str(), "github");
        assert_eq!(
            meta.identities[1].display_handle.as_deref(),
            Some("alice-gh")
        );
    }
    let updated_texts: Vec<SmolStr> = h
        .collect_subtree_texts(modal_id)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(updated_texts.iter().any(|t| t == "Alice Pro"));
    assert!(updated_texts.iter().any(|t| t == "GitHub: alice-gh"));

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-42"),
            display_name: SmolStr::new_static("Alice Pro"),
            plan: PlanCode::Free,
            identities: Vec::new(),
        }));
    h.kytrix.set_entitlements(None);
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let free_label_node = h
            .collect_subtree_texts(modal_id)
            .into_iter()
            .find(|(_, t)| t == "Free")
            .map(|(n, _)| n)
            .expect("Free badge label");
        let free_badge = win.parent(free_label_node).expect("Free badge root");
        assert_color_close(
            win.visual_style(free_badge)
                .expect("Free badge vis")
                .background,
            theme.palette.success_soft,
        );
    }
    let empty_id_texts: Vec<SmolStr> = h
        .collect_subtree_texts(modal_id)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(
        empty_id_texts
            .iter()
            .any(|t| t == &tr_zh.text("shell.settings.no_linked_accounts"))
    );

    h.kytrix.set_session(AuthSessionState::SignedOut);
    h.step_ms(16.0);
    assert!(h.shell.host().account.current().is_none());
}

#[test]
fn settings_modal_retained_shell_and_about_spinner() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.2.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
            sha256: None,
        },
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 2, 0),
        notes: BTreeMap::new(),
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest.clone()), fixed);
    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);

    let scrim0 = h.shell.settings_modal().active_scrim_node().expect("scrim");
    let modal0 = h.shell.settings_modal().active_modal_node().expect("modal");
    let search0 = h
        .shell
        .settings_modal()
        .search_input_node()
        .expect("search");

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.reduce_motion = true;
            Ok(())
        })
        .expect("toggle reduce motion");
    h.sync_config();
    h.step_ms(16.0);

    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.reduce_motion = false;
            Ok(())
        })
        .expect("restore motion");
    h.sync_config();
    h.step_ms(16.0);

    h.shell
        .settings_modal_mut()
        .set_search_query(SmolStr::new_static("about"));
    h.step_ms(16.0);
    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));
    assert_eq!(
        h.shell.settings_modal().active_page(),
        SettingsPageId::About
    );

    h.shell.services().updater.start_download(manifest);
    h.wait_until(Duration::from_secs(3), |h| !h.downloads.tasks().is_empty());
    let task_id = h.downloads.tasks()[0].id;
    h.downloads.set_progress(task_id, 200_000, 1_000_000, 10.0);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(20),
                ..
            }
        )
    });
    h.step_ms(100.0);
    let spin0 = h
        .shell
        .settings_modal()
        .about_spinner_node()
        .expect("about spinner");
    let ang0 = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_motion(spin0)
        .rotate_rad;

    h.downloads.set_progress(task_id, 600_000, 1_000_000, 15.0);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(60),
                ..
            }
        )
    });
    h.step_ms(50.0);

    assert_eq!(h.shell.settings_modal().active_scrim_node(), Some(scrim0));
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal0));
    assert_eq!(h.shell.settings_modal().search_input_node(), Some(search0));
    assert_eq!(h.shell.settings_modal().about_spinner_node(), Some(spin0));
    let ang1 = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_motion(spin0)
        .rotate_rad;
    assert_ne!(ang0, ang1);
}

fn settings_detail_pane(h: &TestHarness) -> NodeId {
    let win = h.headless.window(h.win_id).expect("win");
    let modal = h.shell.settings_modal().active_modal_node().expect("modal");
    let modal_children = win.children(modal);
    assert_eq!(modal_children.len(), 3);
    let body = modal_children[2];
    let body_children = win.children(body);
    assert_eq!(body_children.len(), 3);
    body_children[2]
}

fn settings_body_inner(h: &TestHarness, detail_pane: NodeId) -> NodeId {
    let win = h.headless.window(h.win_id).expect("win");
    let pane_children = win.children(detail_pane);
    assert_eq!(pane_children.len(), 1);
    let scroll_outer = pane_children[0];
    let body_scroll = win.first_child(scroll_outer).expect("body scroll");
    win.first_child(body_scroll).expect("body inner")
}

#[test]
fn settings_detail_shell_no_duplicate_top_bar_and_card_title_alignment() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.headless.resize_window(
        h.win_id,
        LogicalSize::new(px(1602.0 / 1.25), px(1077.0 / 1.25)),
        ScaleFactor::new(1.25),
    );
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert_eq!(
        h.headless.window(h.win_id).expect("win").viewport_px(),
        [1602, 1077]
    );

    let tr = h.shell.host().language.translate().clone();
    let pages = [
        (
            SettingsPageId::Appearance,
            Some(tr.text("settings_ui.appearance.title")),
            false,
        ),
        (
            SettingsPageId::Sound,
            Some(tr.text("settings_ui.sound.title")),
            true,
        ),
        (
            SettingsPageId::TimeZone,
            Some(tr.text("settings_ui.data_format.time_zone")),
            true,
        ),
        (
            SettingsPageId::AiTranslation,
            Some(tr.text("settings_ui.ai.translation.title")),
            false,
        ),
        (
            SettingsPageId::ProxyServers,
            Some(tr.text("settings_ui.proxies.server_management")),
            false,
        ),
        (
            SettingsPageId::ProxyRoutes,
            Some(tr.text("settings_ui.proxies.default_proxy")),
            true,
        ),
        (
            SettingsPageId::MarketSources,
            Some(tr.text("venue.binance")),
            true,
        ),
        (SettingsPageId::About, None, true),
    ];

    let mut baseline_card_y: Option<f32> = None;
    let mut baseline_title_y: Option<f32> = None;

    for (page, expected_card_title, page_label_absent_from_detail) in pages {
        h.shell.settings_modal_mut().open(page);
        h.step_ms(16.0);
        h.step_ms(16.0);

        let detail_pane = settings_detail_pane(&h);
        let body_inner = settings_body_inner(&h, detail_pane);
        let win = h.headless.window(h.win_id).expect("win");
        let first_card = win.first_child(body_inner).expect("first section card");
        let card_y = win
            .node_geometry(first_card)
            .expect("card geom")
            .physical_rect[1];
        if let Some(exp_y) = baseline_card_y {
            assert_eq!(
                (card_y - exp_y).abs(),
                0.0,
                "first SectionCard Y mismatch on {page:?}: card_y={card_y}, expected={exp_y}"
            );
        } else {
            baseline_card_y = Some(card_y);
        }

        if let Some(expected_title) = expected_card_title {
            let hdr = win.first_child(first_card).expect("card header");
            let title_node = win.first_child(hdr).expect("card title node");
            assert_eq!(
                win.text(title_node),
                Some(expected_title.as_str()),
                "unexpected first card title on {page:?}"
            );
            let title_y = win
                .node_geometry(title_node)
                .expect("title geom")
                .physical_rect[1];
            if let Some(exp_title_y) = baseline_title_y {
                assert_eq!(
                    (title_y - exp_title_y).abs(),
                    0.0,
                    "first SectionCard title physical Y delta != 0.0 on {page:?}: title_y={title_y}, expected={exp_title_y}"
                );
            } else {
                baseline_title_y = Some(title_y);
            }
        }

        if page_label_absent_from_detail {
            let dup = page_label(page, &tr);
            let detail_texts = h.collect_subtree_texts(detail_pane);
            assert!(
                !detail_texts.iter().any(|(_, t)| t == &dup),
                "unexpected duplicate top bar label '{dup}' in detail pane for {page:?}"
            );
        }
    }
}

#[test]
fn proxy_servers_add_button_placement_empty_and_nonempty() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.headless.resize_window(
        h.win_id,
        LogicalSize::new(px(1602.0 / 1.25), px(1077.0 / 1.25)),
        ScaleFactor::new(1.25),
    );
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::ProxyServers);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let tr = h.shell.host().language.translate().clone();
    let add_label = tr.text("settings_ui.proxies.add");
    let empty_label = tr.text("settings_ui.proxies.empty");

    let detail_pane = settings_detail_pane(&h);
    let body_inner = settings_body_inner(&h, detail_pane);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let add_btn =
            find_visible_button_by_text(win, detail_pane, add_label.as_str()).expect("add btn");
        let empty_text_node = h
            .collect_subtree_texts(detail_pane)
            .into_iter()
            .find(|(_, t)| t == &empty_label)
            .map(|(n, _)| n)
            .expect("empty label");
        let add_parent = win.parent(add_btn).expect("add parent");
        let empty_parent = win.parent(empty_text_node).expect("empty parent");
        assert_eq!(add_parent, empty_parent);
        let card = win.first_child(body_inner).expect("card");
        assert_eq!(win.parent(empty_parent), Some(card));
        let empty_r = win
            .node_geometry(empty_text_node)
            .expect("empty rect")
            .physical_rect;
        let add_r = win.node_geometry(add_btn).expect("add rect").physical_rect;
        assert!(add_r[1] > empty_r[1] + empty_r[3]);
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.upsert_proxy(
                SmolStr::new_static("corp"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Socks5,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 1080,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            )?;
            Ok(())
        })
        .expect("insert proxy");
    h.sync_config();
    h.step_ms(16.0);
    h.step_ms(16.0);

    let add_btn_nonempty = {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            !h.collect_subtree_texts(detail_pane)
                .iter()
                .any(|(_, t)| t == &empty_label)
        );
        let add_btn =
            find_visible_button_by_text(win, detail_pane, add_label.as_str()).expect("add btn");
        let card = win.first_child(body_inner).expect("card");
        let card_children = win.children(card);
        assert!(card_children.len() >= 6);
        let footer = *card_children.last().expect("footer");
        let sep = card_children[card_children.len() - 2];
        let proxy_row = card_children[card_children.len() - 3];
        assert_eq!(win.parent(add_btn), Some(footer));
        let row_r = win
            .node_geometry(proxy_row)
            .expect("row rect")
            .physical_rect;
        let sep_r = win.node_geometry(sep).expect("sep rect").physical_rect;
        let add_r = win.node_geometry(add_btn).expect("add rect").physical_rect;
        assert!(sep_r[1] >= row_r[1] + row_r[3] - 0.5);
        assert!(add_r[1] > sep_r[1]);
        add_btn
    };

    h.click_node(add_btn_nonempty);
    h.step_ms(16.0);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count()
            >= 2
    );
}

fn find_visible_interactive_by_label(
    win: &ui::app::Window,
    root: NodeId,
    label: &str,
) -> Option<NodeId> {
    for n in widget::headless::assertions::dom_nodes(win) {
        if !n.visible
            || !matches!(
                n.a11y_role,
                Some(
                    accesskit::Role::Button
                        | accesskit::Role::ComboBox
                        | accesskit::Role::ListBoxOption
                )
            )
            || !is_descendant(win, n.id, root)
        {
            continue;
        }
        if n.a11y_label.as_deref() == Some(label) {
            return Some(n.id);
        }
        let mut stack = vec![n.id];
        while let Some(cur) = stack.pop() {
            if win
                .text_content(cur)
                .is_some_and(|c| c.text.as_str() == label)
            {
                return Some(n.id);
            }
            stack.extend(win.children(cur));
        }
    }
    None
}

#[test]
fn window_locale_synchronizes_on_startup_and_hot_switch() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let initial_locale = h.shell.services().config.current().locale;
    assert_eq!(
        h.headless.window(h.win_id).expect("win").locale(),
        Some(initial_locale.as_str())
    );

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&store), Locale::En);
    let tr_zh = Translate::new(store, Locale::ZhCn);

    let lang_btn_en = {
        let win = h.headless.window(h.win_id).expect("win");
        let modal = h.shell.settings_modal().active_modal_node().expect("modal");
        find_visible_interactive_by_label(
            win,
            modal,
            tr_en.text("settings_ui.appearance.language_en").as_str(),
        )
        .expect("en lang select")
    };
    h.click_node(lang_btn_en);
    h.step_ms(16.0);

    let zh_opt = {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("lang popup");
        find_visible_interactive_by_label(
            win,
            popup,
            tr_en.text("settings_ui.appearance.language_zh_cn").as_str(),
        )
        .expect("zh option")
    };
    h.click_node(zh_opt);
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert_eq!(h.shell.services().config.current().locale, Locale::ZhCn);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").locale(),
        Some("zh-CN")
    );

    let lang_btn_zh = {
        let win = h.headless.window(h.win_id).expect("win");
        let modal = h.shell.settings_modal().active_modal_node().expect("modal");
        find_visible_interactive_by_label(
            win,
            modal,
            tr_zh.text("settings_ui.appearance.language_zh_cn").as_str(),
        )
        .expect("zh lang select")
    };
    h.click_node(lang_btn_zh);
    h.step_ms(16.0);

    let en_opt = {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("lang popup");
        find_visible_interactive_by_label(
            win,
            popup,
            tr_zh.text("settings_ui.appearance.language_en").as_str(),
        )
        .expect("en option")
    };
    h.click_node(en_opt);
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert_eq!(h.shell.services().config.current().locale, Locale::En);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").locale(),
        Some("en")
    );
}

#[test]
fn password_only_proxy_save_bumps_network_secrets_and_propagates_to_router() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    h.rt.block_on(async {
        h.secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("corp")),
                Zeroizing::new("old-pw".to_owned()),
            )
            .await
            .expect("set initial proxy pw");
    });

    let mut net_rx = h.shell.services().config.subscribe_network();

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.upsert_proxy(
                SmolStr::new_static("corp"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: Some(SmolStr::new_static("alice")),
                    has_password: true,
                    resolve_dns_at_remote: false,
                },
            )?;
            cfg.network.route_overrides.insert(
                SmolStr::new_static("venue:binance"),
                ProxyRoute::Named {
                    name: SmolStr::new_static("corp"),
                },
            );
            Ok(())
        })
        .expect("seed proxy config");
    h.sync_config();

    let initial_snap = net_rx.borrow_and_update().clone();
    let initial_table = h.rt.block_on(build_proxy_table(
        &initial_snap.settings,
        h.secrets.as_ref(),
    ));
    let router = transport::proxy::router::ProxyRouter::new(
        initial_table,
        Arc::new(transport::proxy::router::DefaultSystemProxy::default()),
    );
    let binance_key = RouteKey::new_static("venue:binance");
    let okx_key = RouteKey::new_static("venue:okx");
    let target_url = Url::parse("https://api.binance.com/api/v3/ping").expect("url");
    let okx_url = Url::parse("https://www.okx.com/api/v5/public/time").expect("url");
    let bn_before = router
        .resolve(&binance_key, &target_url)
        .expect("bn before");
    let okx_before = router.resolve(&okx_key, &okx_url).expect("okx before");
    match &bn_before.proxy {
        transport::proxy::router::ResolvedProxy::Http(ep) => {
            assert_eq!(ep.auth.as_ref().map(|a| a.password()), Some("old-pw"));
        }
        other => panic!("expected http proxy, got {other:?}"),
    }

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::ProxyServers);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let tr = h.shell.host().language.translate().clone();
    let edit_label = tr.text("settings_ui.market_participants.edit_credentials");
    let confirm_label = tr.text("common.confirm");
    let detail_pane = settings_detail_pane(&h);
    let edit_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, detail_pane, edit_label.as_str()).expect("edit btn")
    };
    h.click_node(edit_btn);
    h.step_ms(16.0);

    let pw_node = {
        h.wait_until(Duration::from_secs(3), |h| {
            let win = h.headless.window(h.win_id).expect("win");
            widget::headless::assertions::dom_nodes(win)
                .into_iter()
                .any(|n| {
                    n.visible
                        && n.a11y_role == Some(accesskit::Role::TextInput)
                        && win.editor_text(n.id).as_deref() == Some("old-pw")
                })
        });
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .rfind(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::TextInput)
                    && win.editor_text(n.id).as_deref() == Some("old-pw")
            })
            .expect("password input")
            .id
    };
    h.click_node(pw_node);
    h.step_ms(16.0);
    h.type_text("-v2");
    h.step_ms(16.0);

    let confirm_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .rfind(|n| {
                if !n.visible || n.a11y_role != Some(accesskit::Role::Button) {
                    return false;
                }
                if n.a11y_label.as_deref() == Some(confirm_label.as_str()) {
                    return true;
                }
                let mut stack = vec![n.id];
                while let Some(cur) = stack.pop() {
                    if win
                        .text_content(cur)
                        .is_some_and(|c| c.text.as_str() == confirm_label.as_str())
                    {
                        return true;
                    }
                    stack.extend(win.children(cur));
                }
                false
            })
            .expect("confirm button")
            .id
    };
    h.click_node(confirm_btn);

    h.wait_until(Duration::from_secs(3), |_| {
        net_rx.has_changed().unwrap_or(false)
    });
    let next_snap = net_rx.borrow_and_update().clone();
    assert!(next_snap.generation > initial_snap.generation);
    assert_eq!(next_snap.settings, initial_snap.settings);

    let next_table =
        h.rt.block_on(build_proxy_table(&next_snap.settings, h.secrets.as_ref()));
    let outcome = router.update_table(next_table);
    assert!(outcome.changed);
    assert!(!outcome.default_changed);
    assert_eq!(
        outcome.changed_routes.as_ref(),
        std::slice::from_ref(&binance_key)
    );

    let bn_after = router.resolve(&binance_key, &target_url).expect("bn after");
    let okx_after = router.resolve(&okx_key, &okx_url).expect("okx after");
    assert_eq!(okx_after.route_generation, okx_before.route_generation);
    match &bn_after.proxy {
        transport::proxy::router::ResolvedProxy::Http(ep) => {
            assert_eq!(ep.auth.as_ref().map(|a| a.password()), Some("old-pw-v2"));
        }
        other => panic!("expected http proxy, got {other:?}"),
    }
}

fn scroll_detail_node_into_view(h: &mut TestHarness, target: NodeId) {
    let detail_pane = settings_detail_pane(h);
    let scroll_vp = {
        let win = h.headless.window(h.win_id).expect("win");
        let scroll_outer = win.children(detail_pane)[0];
        win.first_child(scroll_outer).expect("body scroll")
    };
    let (vp_top, vp_bot, tgt_top, tgt_bot, cur_y) = {
        let win = h.headless.window(h.win_id).expect("win");
        let vp_rect = win.node_screen_rect(scroll_vp);
        let tgt_rect = win.node_screen_rect(target);
        (
            vp_rect.origin.y.0,
            vp_rect.origin.y.0 + vp_rect.size.height.0,
            tgt_rect.origin.y.0,
            tgt_rect.origin.y.0 + tgt_rect.size.height.0,
            win.scroll_offset(scroll_vp).y.0,
        )
    };
    let next_y = if tgt_bot > vp_bot - 8.0 {
        (cur_y + (tgt_bot - vp_bot) + 24.0).max(0.0)
    } else if tgt_top < vp_top + 8.0 {
        (cur_y - (vp_top - tgt_top) - 24.0).max(0.0)
    } else {
        cur_y
    };
    if (next_y - cur_y).abs() > 0.5 {
        let win = h.headless.window_mut(h.win_id).expect("win");
        let _ = win.set_scroll_offset(scroll_vp, LogicalPoint::new(px(0.0), px(next_y)));
        h.step_ms(16.0);
    }
}

fn click_screen_node(h: &mut TestHarness, node: NodeId) {
    let r = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_screen_rect(node);
    h.click_point(LogicalPoint::new(
        px(r.origin.x.0 + r.size.width.0 * 0.5),
        px(r.origin.y.0 + r.size.height.0 * 0.5),
    ));
}

fn find_visible_node_by_role_and_label(
    win: &ui::app::Window,
    root: NodeId,
    role: accesskit::Role,
    label: &str,
) -> Option<NodeId> {
    widget::headless::assertions::dom_nodes(win)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(role)
                && n.a11y_label.as_deref() == Some(label)
                && is_descendant(win, n.id, root)
        })
        .map(|n| n.id)
}

fn find_cue_combobox_by_label(
    win: &ui::app::Window,
    root: NodeId,
    cue_label: &str,
) -> Option<NodeId> {
    let mut stack = vec![root];
    let mut label_node = None;
    while let Some(node) = stack.pop() {
        if win
            .text_content(node)
            .is_some_and(|c| c.text.as_str() == cue_label)
        {
            label_node = Some(node);
            break;
        }
        stack.extend(win.children(node));
    }
    let left = win.parent(label_node?)?;
    let row = win.parent(left)?;
    widget::headless::assertions::dom_nodes(win)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ComboBox)
                && is_descendant(win, n.id, row)
        })
        .map(|n| n.id)
}

fn select_cue_preset_via_ui(
    h: &mut TestHarness,
    modal_id: NodeId,
    cue_label: &str,
    target_display_name: &str,
) -> NodeId {
    let combo_node = {
        let win = h.headless.window(h.win_id).expect("win");
        find_cue_combobox_by_label(win, modal_id, cue_label).expect("cue combobox")
    };
    scroll_detail_node_into_view(h, combo_node);
    click_screen_node(h, combo_node);
    h.step_ms(16.0);

    h.type_text(target_display_name);
    h.step_ms(16.0);

    let opt_node = {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("combobox popup");
        find_visible_interactive_by_label(win, popup, target_display_name)
            .expect("filtered preset option")
    };
    click_screen_node(h, opt_node);
    h.step_ms(16.0);
    h.step_ms(16.0);
    combo_node
}

#[test]
fn settings_general_nav_order_and_appearance_sound_separation() {
    let general_pages: Vec<SettingsPageId> = SETTINGS_NAV_ITEMS
        .iter()
        .filter(|item| item.section == SettingsSection::General)
        .map(|item| item.id)
        .collect();
    assert_eq!(
        general_pages,
        vec![
            SettingsPageId::Appearance,
            SettingsPageId::Sound,
            SettingsPageId::TimeZone,
        ]
    );
    assert_eq!(SETTINGS_NAV_ITEMS[0].id, SettingsPageId::Appearance);
    assert_eq!(SETTINGS_NAV_ITEMS[1].id, SettingsPageId::Sound);
    assert_eq!(
        SETTINGS_NAV_ITEMS[1].title_key,
        "settings_ui.sound.nav_title"
    );
    assert_eq!(SETTINGS_NAV_ITEMS[2].id, SettingsPageId::TimeZone);

    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&store), Locale::En);
    let tr_zh = Translate::new(store, Locale::ZhCn);
    assert_eq!(
        &filter_nav_items("", &tr_en)[..3],
        &[
            SettingsPageId::Appearance,
            SettingsPageId::Sound,
            SettingsPageId::TimeZone,
        ]
    );
    assert_eq!(
        &filter_nav_items("", &tr_zh)[..3],
        &[
            SettingsPageId::Appearance,
            SettingsPageId::Sound,
            SettingsPageId::TimeZone,
        ]
    );

    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    for (locale, tr) in [(Locale::En, &tr_en), (Locale::ZhCn, &tr_zh)] {
        h.shell
            .services()
            .config
            .update(|cfg: &mut AppConfig| {
                cfg.locale = locale;
                Ok(())
            })
            .expect("set locale");
        h.sync_config();
        h.shell
            .settings_modal_mut()
            .open(SettingsPageId::Appearance);
        h.step_ms(16.0);
        h.step_ms(16.0);

        let modal_id = h.shell.settings_modal().active_modal_node().expect("modal");
        {
            let win = h.headless.window(h.win_id).expect("win");
            let app_tab = find_visible_node_by_role_and_label(
                win,
                modal_id,
                accesskit::Role::Tab,
                page_label(SettingsPageId::Appearance, tr).as_str(),
            )
            .expect("appearance tab");
            let sound_tab = find_visible_node_by_role_and_label(
                win,
                modal_id,
                accesskit::Role::Tab,
                page_label(SettingsPageId::Sound, tr).as_str(),
            )
            .expect("sound tab");
            let tz_tab = find_visible_node_by_role_and_label(
                win,
                modal_id,
                accesskit::Role::Tab,
                page_label(SettingsPageId::TimeZone, tr).as_str(),
            )
            .expect("timezone tab");
            let y_app = win.node_screen_rect(app_tab).origin.y.0;
            let y_sound = win.node_screen_rect(sound_tab).origin.y.0;
            let y_tz = win.node_screen_rect(tz_tab).origin.y.0;
            assert!(y_app < y_sound && y_sound < y_tz);

            let appearance_sliders = widget::headless::assertions::dom_nodes(win)
                .into_iter()
                .filter(|n| {
                    n.visible
                        && n.a11y_role == Some(accesskit::Role::Slider)
                        && is_descendant(win, n.id, modal_id)
                })
                .count();
            assert_eq!(appearance_sliders, 0);
        }

        let detail_pane = settings_detail_pane(&h);
        let appearance_texts: Vec<SmolStr> = h
            .collect_subtree_texts(detail_pane)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        for forbidden_key in [
            "settings_ui.sound.title",
            "settings_ui.sound.description",
            "settings_ui.sound.mute",
            "settings_ui.sound.mute_description",
            "settings_ui.sound.master_volume",
            "settings_ui.sound.alerts_volume",
            "settings_ui.sound.widget_sounds_title",
            "settings_ui.sound.widget_sounds_description",
            "settings_ui.sound.reset_all",
            "audio.cue.news_alert",
            "audio.cue.liq_short",
            "audio.cue.liq_long",
            "audio.cue.liq_short_whale",
            "audio.cue.liq_long_whale",
            "audio.cue.calendar_pre_release",
            "audio.cue.calendar_live_release",
            "audio.cue.wallet_in",
            "audio.cue.wallet_out",
            "audio.cue.wallet_in_whale",
            "audio.cue.wallet_out_whale",
        ] {
            let forbidden = tr.text(forbidden_key);
            assert!(
                !appearance_texts.iter().any(|t| t == &forbidden),
                "unexpected audio text `{forbidden}` ({forbidden_key}) on Appearance"
            );
        }
        assert!(
            !appearance_texts
                .iter()
                .any(|t| t == "Interface sounds" || t == "界面音效")
        );

        h.shell.settings_modal_mut().open(SettingsPageId::Sound);
        h.step_ms(16.0);
        h.step_ms(16.0);

        let modal_id = h.shell.settings_modal().active_modal_node().expect("modal");
        let modal_texts: Vec<SmolStr> = h
            .collect_subtree_texts(modal_id)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        for expected_key in [
            "settings_ui.sound.nav_title",
            "settings_ui.sound.title",
            "settings_ui.sound.description",
            "settings_ui.sound.mute",
            "settings_ui.sound.mute_description",
            "settings_ui.sound.master_volume",
            "settings_ui.sound.alerts_volume",
            "settings_ui.sound.widget_sounds_title",
            "settings_ui.sound.widget_sounds_description",
            "settings_ui.sound.reset_all",
            "widget.names.news",
            "widget.names.liquidations",
            "widget.names.economic_calendar",
            "widget.names.crypto_wallets",
            "audio.cue.news_alert",
            "audio.cue.liq_short",
            "audio.cue.liq_long",
            "audio.cue.liq_short_whale",
            "audio.cue.liq_long_whale",
            "audio.cue.calendar_pre_release",
            "audio.cue.calendar_live_release",
            "audio.cue.wallet_in",
            "audio.cue.wallet_out",
            "audio.cue.wallet_in_whale",
            "audio.cue.wallet_out_whale",
        ] {
            let expected = tr.text(expected_key);
            assert!(
                modal_texts.iter().any(|t| t == &expected),
                "missing sound text `{expected}` ({expected_key})"
            );
        }
        assert!(
            !modal_texts
                .iter()
                .any(|t| t == "Interface sounds" || t == "界面音效")
        );

        let sound_sliders = {
            let win = h.headless.window(h.win_id).expect("win");
            widget::headless::assertions::dom_nodes(win)
                .into_iter()
                .filter(|n| {
                    n.visible
                        && n.a11y_role == Some(accesskit::Role::Slider)
                        && is_descendant(win, n.id, modal_id)
                })
                .count()
        };
        assert_eq!(sound_sliders, 2);
    }
}

#[test]
fn audio_settings_search_en_and_zh() {
    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&store), Locale::En);
    let tr_zh = Translate::new(store, Locale::ZhCn);

    for kw in [
        "sound", "audio", "volume", "mute", "alert", "chime", "preset",
    ] {
        let hits = filter_nav_items(kw, &tr_en);
        assert!(
            hits.contains(&SettingsPageId::Sound),
            "EN keyword `{kw}` must match Sound"
        );
        assert!(
            !hits.contains(&SettingsPageId::Appearance),
            "EN keyword `{kw}` must NOT match Appearance"
        );
    }

    for kw in ["声音", "音效", "音量", "静音", "提示音", "恢复默认"] {
        let hits = filter_nav_items(kw, &tr_zh);
        assert!(
            hits.contains(&SettingsPageId::Sound),
            "ZH keyword `{kw}` must match Sound"
        );
        assert!(
            !hits.contains(&SettingsPageId::Appearance),
            "ZH keyword `{kw}` must NOT match Appearance"
        );
    }
}

#[test]
fn audio_settings_controls_volume_preview_commit_and_mute() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    assert!(h.shell.host().audio().is_some());
    assert!(h.shell.services().audio.play_cue("news.alert"));
    assert!(h.shell.services().audio.play_cue("audio.cue.liq_short"));
    assert!(
        h.shell
            .services()
            .audio
            .play_cue("economic_calendar.pre_release")
    );
    h.shell.services().audio.clear_recorded_cues();
    let _ = h.audio.pump_frames(2048);

    h.shell.settings_modal_mut().open(SettingsPageId::Sound);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(store, Locale::En);
    let modal_id = h.shell.settings_modal().active_modal_node().expect("modal");
    let modal_texts: Vec<SmolStr> = h
        .collect_subtree_texts(modal_id)
        .into_iter()
        .map(|(_, t)| t)
        .collect();

    for expected_key in [
        "settings_ui.sound.title",
        "settings_ui.sound.description",
        "settings_ui.sound.mute",
        "settings_ui.sound.mute_description",
        "settings_ui.sound.master_volume",
        "settings_ui.sound.alerts_volume",
        "settings_ui.sound.widget_sounds_title",
        "settings_ui.sound.widget_sounds_description",
        "settings_ui.sound.reset_all",
        "widget.names.news",
        "widget.names.liquidations",
        "widget.names.economic_calendar",
        "widget.names.crypto_wallets",
        "widget.names.x_feed",
        "audio.cue.news_alert",
        "audio.cue.liq_short",
        "audio.cue.liq_long",
        "audio.cue.liq_short_whale",
        "audio.cue.liq_long_whale",
        "audio.cue.calendar_pre_release",
        "audio.cue.calendar_live_release",
        "audio.cue.wallet_in",
        "audio.cue.wallet_out",
        "audio.cue.wallet_in_whale",
        "audio.cue.wallet_out_whale",
        "audio.cue.x_feed_post",
        "audio.cue.x_feed_starred",
        "audio.cue.x_feed_keyword",
    ] {
        let expected = tr_en.text(expected_key);
        assert!(
            modal_texts.iter().any(|t| t == &expected),
            "missing sound text `{expected}` ({expected_key})"
        );
    }
    assert!(
        !modal_texts
            .iter()
            .any(|t| t == "Interface sounds" || t == "界面音效")
    );

    let reset_all_label = tr_en.text("settings_ui.sound.reset_all");
    let reset_all_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, modal_id, reset_all_label.as_str()).expect("reset all")
    };
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(reset_all_btn),
        FocusPolicy::None
    );

    let mute_label = tr_en.text("settings_ui.sound.mute");
    let master_label = tr_en.text("settings_ui.sound.master_volume");
    let alerts_label = tr_en.text("settings_ui.sound.alerts_volume");

    let (mute_switch, master_slider, alerts_slider) = {
        let win = h.headless.window(h.win_id).expect("win");
        let slider_count = widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Slider)
                    && is_descendant(win, n.id, modal_id)
            })
            .count();
        assert_eq!(slider_count, 2);
        let ms = find_node_by_a11y_label(win, modal_id, mute_label.as_str()).expect("mute switch");
        let m_sl = find_visible_node_by_role_and_label(
            win,
            modal_id,
            accesskit::Role::Slider,
            master_label.as_str(),
        )
        .expect("master slider");
        let a_sl = find_visible_node_by_role_and_label(
            win,
            modal_id,
            accesskit::Role::Slider,
            alerts_label.as_str(),
        )
        .expect("alerts slider");
        (ms, m_sl, a_sl)
    };

    for sl in [master_slider, alerts_slider] {
        assert_eq!(
            h.headless.window(h.win_id).expect("win").focus_policy(sl),
            FocusPolicy::TabStop
        );
    }

    scroll_detail_node_into_view(&mut h, master_slider);
    let master_rect = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_screen_rect(master_slider);
    let cy = master_rect.origin.y.0 + master_rect.size.height.0 * 0.5;
    let drag_x_quarter = master_rect.origin.x.0 + master_rect.size.width.0 * 0.25;
    let drag_x_zero = master_rect.origin.x.0 + 1.0;
    let drag_x_half = master_rect.origin.x.0 + master_rect.size.width.0 * 0.50;

    h.move_pointer(LogicalPoint::new(px(drag_x_quarter), px(cy)));
    h.pointer_down(LogicalPoint::new(px(drag_x_quarter), px(cy)));
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert_eq!(
        h.shell.services().config.current().audio.master_volume,
        100,
        "preview drag must not commit to ConfigHub before PointerUp"
    );
    let preview_val = h
        .headless
        .window(h.win_id)
        .expect("win")
        .a11y_value(master_slider)
        .map(str::to_owned);
    assert_ne!(
        preview_val.as_deref(),
        Some("100%"),
        "slider must not snap back to ConfigHub value during active drag"
    );

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.audio.alerts_volume = 55;
            Ok(())
        })
        .expect("update unrelated alerts_volume mid-drag");
    h.sync_config();
    h.step_ms(16.0);
    let preview_val_after_sync = h
        .headless
        .window(h.win_id)
        .expect("win")
        .a11y_value(master_slider)
        .map(str::to_owned);
    assert_eq!(
        preview_val_after_sync, preview_val,
        "SoundView::sync must not snap dragging master_volume back during external alerts_volume sync"
    );
    let alerts_val_after_sync = h
        .headless
        .window(h.win_id)
        .expect("win")
        .a11y_value(alerts_slider)
        .map(str::to_owned);
    assert_eq!(alerts_val_after_sync.as_deref(), Some("55%"));
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.audio.alerts_volume = 100;
            Ok(())
        })
        .expect("restore alerts_volume");
    h.sync_config();
    h.step_ms(16.0);
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .a11y_value(master_slider),
        preview_val.as_deref()
    );

    h.move_pointer(LogicalPoint::new(px(drag_x_zero), px(cy)));
    h.step_ms(16.0);
    assert_eq!(
        h.shell.services().config.current().audio.master_volume,
        100,
        "dragging to 0% must still stay in preview mode until PointerUp"
    );
    assert!(h.shell.services().audio.play_cue("news.alert"));
    let mut last_samples = Vec::new();
    for _ in 0..24 {
        let (samples, _) = h.audio.pump_frames(128);
        last_samples = samples;
    }
    let zero_peak = last_samples
        .iter()
        .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
    assert!(
        zero_peak < 1e-4,
        "expected live preview at 0% volume to silence rendered output, peak={zero_peak}"
    );

    h.move_pointer(LogicalPoint::new(px(drag_x_half), px(cy)));
    h.pointer_up(LogicalPoint::new(px(drag_x_half), px(cy)));
    h.step_ms(16.0);
    h.step_ms(16.0);

    let committed_master = h.shell.services().config.current().audio.master_volume;
    assert!(
        (40..=60).contains(&committed_master),
        "expected committed master_volume near 50, got {committed_master}"
    );
    assert_eq!(h.shell.services().config.current().audio.alerts_volume, 100);

    {
        let win = h.headless.window_mut(h.win_id).expect("win");
        assert!(win.focus_node(alerts_slider, true));
    }
    h.key_down(KeyCode::PageDown, Default::default());
    h.step_ms(16.0);
    assert_eq!(h.shell.services().config.current().audio.alerts_volume, 90);
    assert_eq!(
        h.shell.services().config.current().audio.master_volume,
        committed_master
    );

    scroll_detail_node_into_view(&mut h, mute_switch);
    let stops_before = h.audio.stop_count();
    click_screen_node(&mut h, mute_switch);
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert!(h.shell.services().config.current().audio.muted);
    assert!(h.shell.services().audio.telemetry().suspended_muted);
    assert!(!h.shell.services().audio.play_cue("news.alert"));
    h.wait_until(Duration::from_secs(2), |h| {
        h.audio.stop_count() > stops_before
    });
    for sl in [master_slider, alerts_slider] {
        assert_eq!(
            h.headless.window(h.win_id).expect("win").focus_policy(sl),
            FocusPolicy::None,
            "volume sliders must be disabled while muted"
        );
    }

    let starts_before = h.audio.start_count();
    click_screen_node(&mut h, mute_switch);
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert!(!h.shell.services().config.current().audio.muted);
    assert!(!h.shell.services().audio.telemetry().suspended_muted);
    assert!(h.shell.services().audio.play_cue("news.alert"));
    h.wait_until(Duration::from_secs(2), |h| {
        h.audio.start_count() > starts_before
    });
    for sl in [master_slider, alerts_slider] {
        assert_eq!(
            h.headless.window(h.win_id).expect("win").focus_policy(sl),
            FocusPolicy::TabStop,
            "volume sliders must re-enable on unmute"
        );
    }
}

#[test]
fn audio_settings_cue_presets_preview_reset_and_reset_all() {
    assert!(BUILTIN_PRESETS.len() >= 12);
    let default_meta = &BUILTIN_PRESETS[0];
    assert_eq!(default_meta.id, DEFAULT_PRESET);
    let target_a = BUILTIN_PRESETS.last().expect("last preset");
    let target_b = &BUILTIN_PRESETS[BUILTIN_PRESETS.len() - 2];
    assert_ne!(target_a.id, default_meta.id);
    assert_ne!(target_b.id, default_meta.id);
    assert_ne!(target_a.id, target_b.id);

    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    h.shell.settings_modal_mut().open(SettingsPageId::Sound);
    h.step_ms(16.0);
    h.step_ms(16.0);

    let store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(store, Locale::En);
    let modal_id = h.shell.settings_modal().active_modal_node().expect("modal");

    let preview_tip = tr_en.text("settings_ui.sound.preview_tooltip");
    let reset_tip = tr_en.text("settings_ui.sound.reset_default_tooltip");
    let reset_all_label = tr_en.text("settings_ui.sound.reset_all");
    let no_match_label = tr_en.text("settings_ui.sound.no_matching_preset");
    let news_cue_label = tr_en.text("audio.cue.news_alert");
    let cal_pre_label = tr_en.text("audio.cue.calendar_pre_release");

    let news_preview_a11y = format_smolstr!("{preview_tip}: {news_cue_label}");
    let news_reset_a11y = format_smolstr!("{reset_tip}: {news_cue_label}");
    let cal_pre_reset_a11y = format_smolstr!("{reset_tip}: {cal_pre_label}");

    let (news_cb, cal_pre_cb, news_preview_btn, news_reset_btn, cal_pre_reset_btn, reset_all_btn) = {
        let win = h.headless.window(h.win_id).expect("win");
        let n_cb = find_cue_combobox_by_label(win, modal_id, news_cue_label.as_str())
            .expect("news combobox");
        let c_cb = find_cue_combobox_by_label(win, modal_id, cal_pre_label.as_str())
            .expect("cal pre combobox");
        assert_eq!(win.a11y_value(n_cb), Some(default_meta.display_name));
        assert_eq!(win.a11y_value(c_cb), Some(default_meta.display_name));
        (
            n_cb,
            c_cb,
            find_node_by_a11y_label(win, modal_id, news_preview_a11y.as_str())
                .expect("news preview btn"),
            find_node_by_a11y_label(win, modal_id, news_reset_a11y.as_str())
                .expect("news reset btn"),
            find_node_by_a11y_label(win, modal_id, cal_pre_reset_a11y.as_str())
                .expect("cal pre reset btn"),
            find_visible_button_by_text(win, modal_id, reset_all_label.as_str())
                .expect("reset all btn"),
        )
    };

    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(news_reset_btn),
        FocusPolicy::None
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(reset_all_btn),
        FocusPolicy::None
    );

    h.shell.services().audio.clear_recorded_cues();
    let _ = h.audio.pump_frames(2048);

    scroll_detail_node_into_view(&mut h, news_preview_btn);
    click_screen_node(&mut h, news_preview_btn);
    h.step_ms(16.0);

    assert_eq!(h.shell.services().audio.count_cue("news.alert"), 1);
    let (samples, status) = h.audio.pump_frames(256);
    assert_eq!(status, RenderStatus::Active);
    assert!(samples.iter().any(|s| s.abs() > 1e-4));
    let _ = h.audio.pump_frames(2048);

    scroll_detail_node_into_view(&mut h, news_cb);
    click_screen_node(&mut h, news_cb);
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("combobox popup");
        assert!(
            find_visible_interactive_by_label(win, popup, target_a.display_name).is_none(),
            "last preset must be beyond initial virtualized viewport before search filtering"
        );
    }
    h.type_text("zzz_no_matching_preset_xyz");
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("combobox popup");
        assert!(
            h.collect_subtree_texts(popup)
                .iter()
                .any(|(_, t)| t == &no_match_label),
            "unmatched Combobox query must display no_matching_preset"
        );
    }
    h.key_down(KeyCode::Escape, Default::default());
    h.step_ms(16.0);
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal_id));

    let picked_news_cb = select_cue_preset_via_ui(
        &mut h,
        modal_id,
        news_cue_label.as_str(),
        target_a.display_name,
    );
    assert_eq!(picked_news_cb, news_cb);
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal_id));
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .a11y_value(news_cb),
        Some(target_a.display_name)
    );
    assert_eq!(
        h.shell
            .services()
            .config
            .current()
            .audio
            .cue_overrides
            .get("news.alert")
            .map(SmolStr::as_str),
        Some(target_a.id.as_str())
    );
    assert_eq!(h.shell.services().audio.count_cue("news.alert"), 2);
    let (override_samples, override_status) = h.audio.pump_frames(256);
    assert_eq!(override_status, RenderStatus::Active);
    assert!(override_samples.iter().any(|s| s.abs() > 1e-4));
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(news_reset_btn),
        FocusPolicy::TabStop
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(reset_all_btn),
        FocusPolicy::TabStop
    );

    scroll_detail_node_into_view(&mut h, news_cb);
    click_screen_node(&mut h, news_cb);
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let popup = win.top_popup_root().expect("reopened combobox popup");
        assert!(
            find_visible_interactive_by_label(win, popup, target_a.display_name).is_some(),
            "reopening Combobox with beyond-viewport selection must scroll OptionListPool to show it"
        );
    }
    h.key_down(KeyCode::Escape, Default::default());
    h.step_ms(16.0);
    assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal_id));

    let picked_default_cb = select_cue_preset_via_ui(
        &mut h,
        modal_id,
        news_cue_label.as_str(),
        default_meta.display_name,
    );
    assert_eq!(picked_default_cb, news_cb);
    assert!(
        h.shell
            .services()
            .config
            .current()
            .audio
            .cue_overrides
            .is_empty(),
        "selecting cue's default preset must remove override"
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(news_reset_btn),
        FocusPolicy::None
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(reset_all_btn),
        FocusPolicy::None
    );

    assert_eq!(
        select_cue_preset_via_ui(
            &mut h,
            modal_id,
            news_cue_label.as_str(),
            target_a.display_name,
        ),
        news_cb
    );
    assert_eq!(
        select_cue_preset_via_ui(
            &mut h,
            modal_id,
            cal_pre_label.as_str(),
            target_b.display_name,
        ),
        cal_pre_cb
    );
    assert_eq!(
        h.shell
            .services()
            .config
            .current()
            .audio
            .cue_overrides
            .len(),
        2
    );

    scroll_detail_node_into_view(&mut h, news_reset_btn);
    click_screen_node(&mut h, news_reset_btn);
    h.step_ms(16.0);
    h.step_ms(16.0);

    {
        let cfg = h.shell.services().config.current();
        assert!(!cfg.audio.cue_overrides.contains_key("news.alert"));
        assert_eq!(
            cfg.audio
                .cue_overrides
                .get("economic_calendar.pre_release")
                .map(SmolStr::as_str),
            Some(target_b.id.as_str())
        );
    }
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(news_reset_btn),
        FocusPolicy::None
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(cal_pre_reset_btn),
        FocusPolicy::TabStop
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(reset_all_btn),
        FocusPolicy::TabStop
    );

    scroll_detail_node_into_view(&mut h, reset_all_btn);
    click_screen_node(&mut h, reset_all_btn);
    h.step_ms(16.0);
    h.step_ms(16.0);

    assert!(
        h.shell
            .services()
            .config
            .current()
            .audio
            .cue_overrides
            .is_empty()
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(cal_pre_reset_btn),
        FocusPolicy::None
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .focus_policy(reset_all_btn),
        FocusPolicy::None
    );

    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(h.shell.settings_modal().active_modal_node(), Some(modal_id));
        for preserved in [
            news_cb,
            cal_pre_cb,
            news_preview_btn,
            news_reset_btn,
            cal_pre_reset_btn,
            reset_all_btn,
        ] {
            assert!(win.is_alive(preserved));
        }
        assert_eq!(win.a11y_value(news_cb), Some(default_meta.display_name));
        assert_eq!(win.a11y_value(cal_pre_cb), Some(default_meta.display_name));
    }

    select_cue_preset_via_ui(
        &mut h,
        modal_id,
        cal_pre_label.as_str(),
        target_b.display_name,
    );
    assert_eq!(
        h.shell
            .services()
            .config
            .current()
            .audio
            .cue_overrides
            .get("economic_calendar.pre_release")
            .map(SmolStr::as_str),
        Some(target_b.id.as_str())
    );

    h = h.restart_with(|_| {});
    assert_eq!(
        h.shell
            .services()
            .config
            .current()
            .audio
            .cue_overrides
            .get("economic_calendar.pre_release")
            .map(SmolStr::as_str),
        Some(target_b.id.as_str())
    );
}

struct StubLocalTranslator;

impl LocalTranslator for StubLocalTranslator {
    fn translate_batch<'a>(
        &'a self,
        _target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        Box::pin(async move { Ok(items) })
    }
}

#[test]
fn local_translation_service_is_mounted_and_tracks_runtime_status() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let h = TestHarness::build(false, None, fixed);

    let svc = h
        .shell
        .host()
        .service::<dyn LocalTranslationService>()
        .expect("LocalTranslationService mounted on host");
    let expected_unloaded = if SwappableLocalTranslator::is_build_supported() {
        LocalTranslationStatus::ModelUnset
    } else {
        LocalTranslationStatus::Unavailable
    };
    let expected_failed = if SwappableLocalTranslator::is_build_supported() {
        LocalTranslationStatus::Failed
    } else {
        LocalTranslationStatus::Unavailable
    };
    assert_eq!(svc.status(), expected_unloaded);

    let mut status_rx = svc.subscribe_status();
    assert_eq!(*status_rx.borrow_and_update(), expected_unloaded);

    h.shell.services().ai_translator.set_custom_backend(
        SmolStr::new_static("stub-model"),
        Arc::new(StubLocalTranslator),
    );
    assert_eq!(svc.status(), LocalTranslationStatus::Ready);
    assert!(status_rx.has_changed().unwrap_or(false));
    assert_eq!(
        *status_rx.borrow_and_update(),
        LocalTranslationStatus::Ready
    );

    h.rt.block_on(async {
        h.shell
            .services()
            .ai_translator
            .unload_with_timeout()
            .await
            .expect("unload");
    });
    assert_eq!(svc.status(), expected_unloaded);
    assert!(status_rx.has_changed().unwrap_or(false));
    assert_eq!(*status_rx.borrow_and_update(), expected_unloaded);

    let missing_path = std::env::temp_dir().join("kytrix-nonexistent-model-m4.gguf");
    let load_res = h.rt.block_on(
        h.shell
            .services()
            .ai_translator
            .load_model(SmolStr::new_static("missing-model"), missing_path.clone()),
    );
    assert!(load_res.is_err());
    assert!(matches!(
        h.shell.services().ai_translator.state(),
        AiModelRuntimeState::Failed { .. }
    ));
    assert_eq!(svc.status(), expected_failed);

    if SwappableLocalTranslator::is_build_supported() {
        h.shell.services().ai_translator.set_custom_backend(
            SmolStr::new_static("stub-model"),
            Arc::new(StubLocalTranslator),
        );
        let err_with_loaded = h.rt.block_on(
            h.shell
                .services()
                .ai_translator
                .load_model(SmolStr::new_static("missing-model"), missing_path),
        );
        assert!(err_with_loaded.is_err());
        assert_eq!(svc.status(), LocalTranslationStatus::Failed);
    }
}

fn has_visible_text_in_subtree(win: &ui::app::Window, root: NodeId, expected: &str) -> bool {
    widget::headless::assertions::dom_nodes(win)
        .into_iter()
        .any(|n| n.visible && is_descendant(win, n.id, root) && n.text.as_deref() == Some(expected))
}

fn has_visible_text_containing(win: &ui::app::Window, root: NodeId, needle: &str) -> bool {
    widget::headless::assertions::dom_nodes(win)
        .into_iter()
        .any(|n| {
            n.visible
                && is_descendant(win, n.id, root)
                && n.text.as_deref().is_some_and(|t| t.contains(needle))
        })
}

#[test]
fn settings_ai_runtime_badges_standby_missing_failed_and_reload_cta() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    let entry = find_catalog_entry("hy_mt2_1_8b_1_25bit").expect("catalog entry");
    let installed_dir = tempfile::tempdir().expect("installed dir");
    let installed_path = model_file_path(installed_dir.path(), &entry);
    let f = File::create(&installed_path).expect("create model file");
    f.set_len(entry.size_bytes).expect("set model length");
    drop(f);

    let missing_dir = tempfile::tempdir().expect("missing dir");

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.translation.model_directory = Some(installed_dir.path().to_path_buf());
            cfg.translation.selected_model_id = Some(SmolStr::new_static(entry.id));
            Ok(())
        })
        .expect("configure installed model");
    h.sync_config();

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::AiTranslation);
    h.step_ms(16.0);
    h.step_ms(160.0);

    let detail_pane = settings_detail_pane(&h);
    h.wait_until(Duration::from_secs(5), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        has_visible_text_in_subtree(win, detail_pane, "Standby")
            && !has_visible_text_in_subtree(win, detail_pane, "No downloaded models")
    });
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(find_visible_button_by_text(win, detail_pane, "Reload").is_none());
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.translation.model_directory = Some(missing_dir.path().to_path_buf());
            Ok(())
        })
        .expect("switch to empty dir");
    h.sync_config();
    h.wait_until(Duration::from_secs(5), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        has_visible_text_in_subtree(win, detail_pane, "File missing")
    });
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(find_visible_button_by_text(win, detail_pane, "Reload").is_none());
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.translation.model_directory = Some(installed_dir.path().to_path_buf());
            Ok(())
        })
        .expect("switch back to installed dir");
    h.sync_config();
    h.wait_until(Duration::from_secs(5), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        has_visible_text_in_subtree(win, detail_pane, "Standby")
            && !has_visible_text_in_subtree(win, detail_pane, "No downloaded models")
    });

    if SwappableLocalTranslator::is_build_supported() {
        let bogus_path = missing_dir.path().join("does-not-exist.gguf");
        let err = h.rt.block_on(
            h.shell
                .services()
                .ai_translator
                .load_model(SmolStr::new_static(entry.id), bogus_path),
        );
        assert!(err.is_err());

        h.wait_until(Duration::from_secs(5), |h| {
            let win = h.headless.window(h.win_id).expect("win");
            has_visible_text_in_subtree(win, detail_pane, "Load failed")
                && find_visible_button_by_text(win, detail_pane, "Reload").is_some()
        });

        let reload_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            assert!(!has_visible_text_containing(
                win,
                detail_pane,
                "local AI load error"
            ));
            find_visible_button_by_text(win, detail_pane, "Reload").expect("reload btn")
        };
        h.click_node(reload_btn);
        h.wait_until(Duration::from_secs(5), |h| {
            let win = h.headless.window(h.win_id).expect("win");
            has_visible_text_containing(win, detail_pane, "local AI load error")
        });
    }
}

#[test]
fn settings_ai_reset_model_dir_clears_missing_selected_model_and_unloads() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    let default_dir = config::paths::default_models_dir();
    let entries = catalog_entries();
    let entry = entries
        .iter()
        .copied()
        .find(|e| !is_model_file_installed(&default_dir, e))
        .expect("at least one catalog model absent from default dir");

    let custom_dir = tempfile::tempdir().expect("custom dir");
    let custom_path = model_file_path(custom_dir.path(), &entry);
    let f = File::create(&custom_path).expect("create model file");
    f.set_len(entry.size_bytes).expect("set model length");
    drop(f);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.translation.model_directory = Some(custom_dir.path().to_path_buf());
            cfg.translation.selected_model_id = Some(SmolStr::new_static(entry.id));
            Ok(())
        })
        .expect("set custom dir and model");
    h.shell
        .services()
        .ai_translator
        .set_custom_backend(SmolStr::new_static(entry.id), Arc::new(StubLocalTranslator));
    h.sync_config();

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::AiTranslation);
    h.step_ms(16.0);
    h.step_ms(160.0);

    let detail_pane = settings_detail_pane(&h);
    let reset_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, detail_pane, "Default").expect("Default reset btn")
    };
    h.click_node(reset_btn);

    let expected_unloaded = if SwappableLocalTranslator::is_build_supported() {
        LocalTranslationStatus::ModelUnset
    } else {
        LocalTranslationStatus::Unavailable
    };
    h.wait_until(Duration::from_secs(5), |h| {
        let cfg = h.shell.services().config.current();
        cfg.translation.model_directory.is_none()
            && cfg.translation.selected_model_id.is_none()
            && h.shell.services().ai_translator.loaded_model_id().is_none()
            && h.shell.services().ai_translator.state() == AiModelRuntimeState::Unloaded
            && h.shell.services().ai_translator.status() == expected_unloaded
    });
}

#[test]
fn settings_account_sign_in_reuses_shared_browser_login_flow() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let auth_svc = Arc::new(ControllableAuthService::new(AuthSessionState::SignedOut));
    let mut h = TestHarness::build_with_auth(
        fixed,
        Arc::clone(&auth_svc) as Arc<dyn kytrix_model::ports::KytrixAuthService>,
    );
    h.resize(1280.0, 900.0);

    h.shell.settings_modal_mut().open(SettingsPageId::Account);
    h.step_ms(16.0);
    h.step_ms(160.0);
    let modal_id = h.shell.settings_modal().active_modal_node().expect("modal");
    let sign_in_label = h
        .shell
        .host()
        .language
        .translate()
        .text("shell.settings.sign_in_browser");
    let sign_in_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, modal_id, sign_in_label.as_str()).expect("sign in btn")
    };

    h.click_node(sign_in_btn);
    h.step_ms(16.0);
    assert!(h.shell.auth_login().is_active());
    assert!(h.shell.auth_login().waiting_modal_node().is_some());
    assert!(h.shell.has_blocking_overlay());
    assert_eq!(auth_svc.start_calls(), 1);
    h.wait_until(Duration::from_secs(2), |h| {
        h.shell
            .drain_host_commands()
            .iter()
            .any(|cmd| matches!(cmd, ShellHostCommand::OpenUrl(_)))
    });

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(!h.shell.auth_login().is_active());
    assert!(h.shell.settings_modal().is_open());
    assert_eq!(auth_svc.cancel_calls(), 1);

    let sign_in_btn2 = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, modal_id, sign_in_label.as_str()).expect("sign in btn 2")
    };
    h.click_node(sign_in_btn2);
    h.step_ms(16.0);
    assert!(h.shell.auth_login().is_active());
    auth_svc.complete_login(Ok(AccountIdentity {
        user_id: SmolStr::new_static("user-settings-login"),
        display_name: SmolStr::new_static("Settings Login User"),
        plan: PlanCode::Free,
        identities: vec![LinkedIdentity {
            provider: OAuthProvider::Discord,
            display_handle: Some(SmolStr::new_static("settings-disc")),
            avatar_url: None,
        }],
    }));
    h.wait_until(Duration::from_secs(2), |h| {
        !h.shell.auth_login().is_active()
    });
    assert_eq!(
        h.shell.host().account.current().as_deref(),
        Some("user-settings-login")
    );
    let cfg = h.shell.services().config.current();
    let cfg_json = serde_json::to_string(&*cfg).expect("serialize config");
    assert!(!cfg_json.contains("\"avatar\""));
}
