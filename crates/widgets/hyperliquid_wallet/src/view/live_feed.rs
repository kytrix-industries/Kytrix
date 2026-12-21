use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use data_core::address::EvmAddress;
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::Window,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, IconButton, IconButtonHandle, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        feedback::{Badge, BadgeHandle, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        select::{Select, SelectHandle, SelectOption},
    },
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::VisualStyle,
    text::shaper::TextAlign,
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{ExplorerProvider, HyperliquidWalletConfig, SortDirection},
    engine::{LiveFeedCategory, LiveFeedEntry, LiveFeedFilter, TableKind, TableSortColumn},
    format::{DisplayPrecision, PrivacyMask},
    view::{
        table_pool::{TablePool, TableSyncContext},
        types::{
            LayoutMode, ViewAction, bump_toolbar_rebuild, ls, mount_divider_h, row_c, row_w,
            single_line_ts,
        },
    },
};

const MIN_NOTIONALS: [u64; 5] = [0, 1_000, 10_000, 50_000, 100_000];

pub struct LiveFeedSyncParams<'a> {
    pub config: &'a HyperliquidWalletConfig,
    pub filter: &'a LiveFeedFilter,
    pub search_coin: &'a str,
    pub entries: &'a VecDeque<LiveFeedEntry>,
    pub indices: &'a [usize],
    pub sort_col: TableSortColumn,
    pub sort_dir: SortDirection,
    pub scroll_y: f32,
    pub mode: LayoutMode,
    pub lang: &'a LanguageState,
    pub time_zone: UtcOffset,
    pub now_ms: i64,
    pub precision: &'a DisplayPrecision,
    pub explorer: ExplorerProvider,
}

pub struct LiveFeedView {
    root: NodeId,
    overview_btn: ButtonHandle,
    title_node: NodeId,
    count_badge: BadgeHandle,
    privacy_btn: IconButtonHandle,
    alerts_btn: ButtonHandle,
    manage_btn: ButtonHandle,

    wallet_select: SelectHandle,
    wallets_cb_state: Rc<RefCell<Vec<EvmAddress>>>,
    tag_select: SelectHandle,
    tags_cb_state: Rc<RefCell<Vec<SmolStr>>>,
    cat_seg: SegmentedControlHandle,
    cat_select: SelectHandle,
    notional_select: SelectHandle,
    coin_search: SearchInputHandle,

    table: TablePool,
    visible: bool,
    last_count: Option<usize>,
    last_locale: Option<i18n::locale::Locale>,
    last_mode: Option<LayoutMode>,
    last_privacy: Option<bool>,
    last_wallet_sig: Vec<(EvmAddress, SmolStr)>,
    last_tags_sig: Vec<SmolStr>,
    last_filter_sig: Option<(
        Option<EvmAddress>,
        Option<SmolStr>,
        LiveFeedCategory,
        u64,
        SmolStr,
    )>,
}

impl LiveFeedView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: &HyperliquidWalletConfig,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
        lang: &LanguageState,
    ) -> Self {
        bump_toolbar_rebuild();
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ctx.mount_box(
            parent,
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header_bar = ctx.mount_surface(
            root,
            SurfaceRole::FlatRow,
            row_w(sp.sm.0)
                .height(px(36.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .align_center()
                .overflow_hidden(),
        );

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let overview_btn = Button::new(lang.text("widget.hyperliquid_wallet.nav_overview"))
            .leading_icon(IconName::ArrowLeft)
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, header_bar, move || {
                q.borrow_mut().push(ViewAction::OpenOverview);
                d.wake();
            });

        let title_node = ctx.mount_text_styled(
            header_bar,
            lang.text("widget.hyperliquid_wallet.feed_title"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(0.0),
        );

        let tr = lang.translate();
        let count_badge = Badge::new(t!(tr, "widget.hyperliquid_wallet.feed_count", count = 0))
            .tone(BadgeTone::Accent)
            .tabular(true)
            .mount(ctx, header_bar);

        ctx.mount_box(
            header_bar,
            ls().flex_grow(1.0).min_width(px(4.0)),
            VisualStyle::default(),
        );

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let privacy_btn = IconButton::new(
            IconName::Eye,
            lang.text("widget.hyperliquid_wallet.privacy_hide"),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .mount_with(ctx, header_bar, move || {
            q.borrow_mut().push(ViewAction::TogglePrivacy);
            d.wake();
        });

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let alerts_btn_slot = ctx.mount_box(header_bar, row_c(0.0), VisualStyle::default());
        let alerts_btn = Button::new(lang.text("widget.hyperliquid_wallet.alerts_button"))
            .leading_icon(IconName::Bell)
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, alerts_btn_slot, move || {
                q.borrow_mut()
                    .push(ViewAction::ToggleAlertsPopover(alerts_btn_slot));
                d.wake();
            });

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let manage_btn = Button::new(lang.text("widget.hyperliquid_wallet.manage_wallets"))
            .leading_icon(IconName::Wallet)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, header_bar, move || {
                q.borrow_mut().push(ViewAction::OpenManageWallets);
                d.wake();
            });

        mount_divider_h(ctx, root, p.divider);

        let filter_bar = ctx.mount_surface(
            root,
            SurfaceRole::FlatRow,
            row_w(sp.xs.0)
                .flex_shrink(0.0)
                .wrap()
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .align_center(),
        );

        let initial_wallets: Vec<EvmAddress> = config.wallets.iter().map(|w| w.address).collect();
        let wallets_cb_state = Rc::new(RefCell::new(initial_wallets));
        let wallets_cb = Rc::clone(&wallets_cb_state);
        let wallet_opts = build_wallet_options(config, lang);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let wallet_select = Select::new(wallet_opts, Some(0))
            .size(ControlSize::Xs)
            .width(px(124.0))
            .mount_with(ctx, filter_bar, move |idx| {
                let target = if idx == 0 {
                    None
                } else {
                    wallets_cb.borrow().get(idx - 1).copied()
                };
                q.borrow_mut().push(ViewAction::SetFeedWallet(target));
                d.wake();
            });

        let initial_tags = config.all_tags();
        let tags_cb_state = Rc::new(RefCell::new(initial_tags.clone()));
        let tags_cb = Rc::clone(&tags_cb_state);
        let tag_opts = build_tag_options(&initial_tags, lang);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let tag_select = Select::new(tag_opts, Some(0))
            .size(ControlSize::Xs)
            .width(px(104.0))
            .mount_with(ctx, filter_bar, move |idx| {
                let tag = if idx == 0 {
                    None
                } else {
                    tags_cb.borrow().get(idx - 1).cloned()
                };
                q.borrow_mut().push(ViewAction::SetFeedTag(tag));
                d.wake();
            });

        let cat_seg_opts = build_cat_seg_options(lang);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let cat_seg = SegmentedControl::new(cat_seg_opts, 0)
            .size(ControlSize::Xs)
            .mount_with(ctx, filter_bar, move |idx| {
                let cat = cat_from_index(idx);
                q.borrow_mut().push(ViewAction::SetFeedCategory(cat));
                d.wake();
            });

        let cat_sel_opts = build_cat_select_options(lang);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let cat_select = Select::new(cat_sel_opts, Some(0))
            .size(ControlSize::Xs)
            .width(px(110.0))
            .mount_with(ctx, filter_bar, move |idx| {
                let cat = cat_from_index(idx);
                q.borrow_mut().push(ViewAction::SetFeedCategory(cat));
                d.wake();
            });

        let notional_opts = build_notional_options(lang);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let notional_select = Select::new(notional_opts, Some(0))
            .size(ControlSize::Xs)
            .width(px(92.0))
            .mount_with(ctx, filter_bar, move |idx| {
                let val = MIN_NOTIONALS.get(idx).copied().unwrap_or(0);
                q.borrow_mut().push(ViewAction::SetFeedMinNotional(val));
                d.wake();
            });

        let q_chg = Rc::clone(&actions);
        let d_chg = dispatcher.clone();
        let q_sub = Rc::clone(&actions);
        let d_sub = dispatcher.clone();
        let coin_search = SearchInput::new("")
            .placeholder(lang.text("widget.hyperliquid_wallet.search_coin"))
            .size(ControlSize::Xs)
            .width(px(120.0))
            .mount_with(
                ctx,
                filter_bar,
                move |text| {
                    q_chg.borrow_mut().push(ViewAction::SetSearchCoin(text));
                    d_chg.wake();
                },
                move |text| {
                    q_sub.borrow_mut().push(ViewAction::SetSearchCoin(text));
                    d_sub.wake();
                },
            );

        mount_divider_h(ctx, root, p.divider);

        let table = TablePool::mount(ctx, root, actions, dispatcher);

        Self {
            root,
            overview_btn,
            title_node,
            count_badge,
            privacy_btn,
            alerts_btn,
            manage_btn,
            wallet_select,
            wallets_cb_state,
            tag_select,
            tags_cb_state,
            cat_seg,
            cat_select,
            notional_select,
            coin_search,
            table,
            visible: true,
            last_count: None,
            last_locale: None,
            last_mode: None,
            last_privacy: None,
            last_wallet_sig: Vec::new(),
            last_tags_sig: Vec::new(),
            last_filter_sig: None,
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let style = if visible {
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.root, style);
        self.table.set_visible(window, visible);
        if !visible {
            self.table.close_context_menu(window);
        }
    }

    pub fn table(&self) -> &TablePool {
        &self.table
    }

    pub fn table_mut(&mut self) -> &mut TablePool {
        &mut self.table
    }

    pub fn sync(&mut self, ctx: &mut UiContext<'_>, params: LiveFeedSyncParams<'_>) {
        let theme = ctx.theme.clone();
        let locale = params.lang.current();
        let locale_changed = self.last_locale != Some(locale);
        let mode_changed = self.last_mode != Some(params.mode);

        let wallets_changed = self.last_wallet_sig.len() != params.config.wallets.len()
            || self
                .last_wallet_sig
                .iter()
                .zip(params.config.wallets.iter())
                .any(|((pa, pl), w)| {
                    *pa != w.address
                        || *pl
                            != PrivacyMask::wallet_label(
                                w.alias.as_str(),
                                w.address,
                                params.config.privacy_mode,
                            )
                });
        let filter_sig = (
            params.filter.wallet,
            params.filter.tag.clone(),
            params.filter.category,
            params.filter.min_notional_usd,
            SmolStr::new(params.search_coin),
        );
        let filter_changed = self.last_filter_sig.as_ref() != Some(&filter_sig);

        let cat_idx = cat_index(params.filter.category);
        let notional_idx = MIN_NOTIONALS
            .iter()
            .position(|&v| v == params.filter.min_notional_usd)
            .unwrap_or(0);

        if locale_changed || mode_changed {
            self.last_locale = Some(locale);
            self.last_mode = Some(params.mode);
            bump_toolbar_rebuild();

            let narrow = matches!(params.mode, LayoutMode::CompactNarrow);
            let _ = ctx.window.set_layout_style(
                self.overview_btn.root(),
                if narrow {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = ctx.window.set_layout_style(
                self.cat_seg.root(),
                if narrow {
                    ls().display_none()
                } else {
                    ls().flex_shrink(0.0)
                },
            );
            let _ = ctx.window.set_layout_style(
                self.cat_select.root(),
                if narrow {
                    ls().flex_shrink(0.0).width(px(110.0))
                } else {
                    ls().display_none()
                },
            );
            let _ = ctx.window.set_layout_style(
                self.alerts_btn.root(),
                if narrow {
                    ls().display_none()
                } else {
                    ls().flex_shrink(0.0)
                },
            );

            self.overview_btn.set_label(
                ctx.window,
                params.lang.text("widget.hyperliquid_wallet.nav_overview"),
            );
            ctx.window.set_text_paint_only(
                self.title_node,
                params.lang.text("widget.hyperliquid_wallet.feed_title"),
            );
            self.alerts_btn.set_label(
                ctx.window,
                params.lang.text("widget.hyperliquid_wallet.alerts_button"),
            );
            self.manage_btn.set_label(
                ctx.window,
                if narrow {
                    SmolStr::new_static("")
                } else {
                    params.lang.text("widget.hyperliquid_wallet.manage_wallets")
                },
            );
            self.cat_select.set_options(
                ctx.window,
                build_cat_select_options(params.lang),
                Some(cat_idx),
                &theme,
            );
            self.notional_select.set_options(
                ctx.window,
                build_notional_options(params.lang),
                Some(notional_idx),
                &theme,
            );
        }

        if locale_changed || wallets_changed || filter_changed {
            let wallet_sig: Vec<(EvmAddress, SmolStr)> = params
                .config
                .wallets
                .iter()
                .map(|w| {
                    (
                        w.address,
                        PrivacyMask::wallet_label(
                            w.alias.as_str(),
                            w.address,
                            params.config.privacy_mode,
                        ),
                    )
                })
                .collect();
            let wallet_sel_idx = params
                .filter
                .wallet
                .and_then(|target| wallet_sig.iter().position(|(a, _)| *a == target))
                .map_or(0, |i| i + 1);
            if locale_changed || wallets_changed {
                *self.wallets_cb_state.borrow_mut() = wallet_sig.iter().map(|(a, _)| *a).collect();
                self.last_wallet_sig = wallet_sig;
                self.wallet_select.set_options(
                    ctx.window,
                    build_wallet_options(params.config, params.lang),
                    Some(wallet_sel_idx),
                    &theme,
                );
            } else {
                self.wallet_select
                    .set_selected(ctx.window, Some(wallet_sel_idx), &theme);
            }

            let tags_sig = params.config.all_tags();
            let tags_changed = self.last_tags_sig != tags_sig;
            let tag_sel_idx = params
                .filter
                .tag
                .as_ref()
                .and_then(|tf| {
                    tags_sig
                        .iter()
                        .position(|t| t.eq_ignore_ascii_case(tf.as_str()))
                })
                .map_or(0, |i| i + 1);
            if locale_changed || tags_changed {
                *self.tags_cb_state.borrow_mut() = tags_sig.clone();
                self.last_tags_sig = tags_sig.clone();
                self.tag_select.set_options(
                    ctx.window,
                    build_tag_options(&tags_sig, params.lang),
                    Some(tag_sel_idx),
                    &theme,
                );
            } else {
                self.tag_select
                    .set_selected(ctx.window, Some(tag_sel_idx), &theme);
            }
        }

        if locale_changed || self.last_privacy != Some(params.config.privacy_mode) {
            self.last_privacy = Some(params.config.privacy_mode);
            self.privacy_btn.set_icon(
                ctx.window,
                if params.config.privacy_mode {
                    IconName::EyeOff
                } else {
                    IconName::Eye
                },
                &theme,
            );
            self.privacy_btn
                .set_active(ctx.window, params.config.privacy_mode, &theme);
            ctx.window.set_a11y_label(
                self.privacy_btn.root(),
                params.lang.text(if params.config.privacy_mode {
                    "widget.hyperliquid_wallet.privacy_show"
                } else {
                    "widget.hyperliquid_wallet.privacy_hide"
                }),
            );
        }

        if locale_changed || mode_changed || filter_changed {
            self.last_filter_sig = Some(filter_sig);
            self.cat_seg.set_selected(ctx.window, cat_idx, &theme);
            self.cat_select
                .set_selected(ctx.window, Some(cat_idx), &theme);
            self.notional_select
                .set_selected(ctx.window, Some(notional_idx), &theme);
            if self.coin_search.value(ctx.window).as_str() != params.search_coin {
                self.coin_search
                    .set_value(ctx.window, params.search_coin, false);
            }
        }

        let count = params.indices.len();
        if locale_changed || self.last_count != Some(count) {
            self.last_count = Some(count);
            let tr = params.lang.translate();
            self.count_badge.set_content(
                ctx.window,
                t!(tr, "widget.hyperliquid_wallet.feed_count", count = count),
                BadgeTone::Accent,
                &theme,
            );
        }

        let sync = TableSyncContext {
            theme: &theme,
            lang: params.lang,
            time_zone: params.time_zone,
            now_ms: params.now_ms,
            precision: params.precision,
            privacy_mode: params.config.privacy_mode,
            explorer: params.explorer,
            kind: TableKind::LiveFeed,
            mode: params.mode,
            sort_col: params.sort_col,
            sort_dir: params.sort_dir,
            scroll_y: params.scroll_y,
        };
        self.table
            .sync_live_feed_table(ctx, &sync, params.entries, params.config, params.indices);
    }
}

fn build_wallet_options(
    config: &HyperliquidWalletConfig,
    lang: &LanguageState,
) -> Vec<SelectOption> {
    let mut opts = Vec::with_capacity(config.wallets.len() + 1);
    let all_lbl = lang.text("widget.hyperliquid_wallet.feed_filter_all_wallets");
    opts.push(SelectOption::new(all_lbl.clone(), all_lbl));
    for w in &config.wallets {
        let lbl = PrivacyMask::wallet_label(w.alias.as_str(), w.address, config.privacy_mode);
        opts.push(SelectOption::new(w.address.to_hex(), lbl));
    }
    opts
}

fn build_tag_options(tags: &[SmolStr], lang: &LanguageState) -> Vec<SelectOption> {
    let mut opts = Vec::with_capacity(tags.len() + 1);
    let all_lbl = lang.text("widget.hyperliquid_wallet.filter_all_tags");
    opts.push(SelectOption::new(all_lbl.clone(), all_lbl));
    for tag in tags {
        opts.push(SelectOption::new(tag.clone(), tag.clone()));
    }
    opts
}

fn build_cat_seg_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    [
        "widget.hyperliquid_wallet.feed_cat_all",
        "widget.hyperliquid_wallet.feed_cat_fills",
        "widget.hyperliquid_wallet.feed_cat_liq_flips",
        "widget.hyperliquid_wallet.feed_cat_transfers",
    ]
    .into_iter()
    .map(|k| {
        let lbl = lang.text(k);
        SegmentedOption::new(lbl.clone(), lbl)
    })
    .collect()
}

fn build_cat_select_options(lang: &LanguageState) -> Vec<SelectOption> {
    vec![
        SelectOption::new("all", lang.text("widget.hyperliquid_wallet.feed_cat_all")),
        SelectOption::new(
            "fills",
            lang.text("widget.hyperliquid_wallet.feed_cat_fills"),
        ),
        SelectOption::new(
            "liq_flips",
            lang.text("widget.hyperliquid_wallet.feed_cat_liq_flips"),
        ),
        SelectOption::new(
            "transfers",
            lang.text("widget.hyperliquid_wallet.feed_cat_transfers"),
        ),
    ]
}

fn build_notional_options(lang: &LanguageState) -> Vec<SelectOption> {
    MIN_NOTIONALS
        .iter()
        .map(|&v| {
            let lbl = if v == 0 {
                lang.text("widget.hyperliquid_wallet.feed_min_notional")
            } else if v >= 1_000 {
                format_smolstr!("${}K+", v / 1_000)
            } else {
                format_smolstr!("${v}+")
            };
            SelectOption::new(format_smolstr!("{v}"), lbl)
        })
        .collect()
}

fn cat_from_index(idx: usize) -> LiveFeedCategory {
    match idx {
        1 => LiveFeedCategory::FillsAndPositions,
        2 => LiveFeedCategory::LiqAndFlips,
        3 => LiveFeedCategory::Transfers,
        _ => LiveFeedCategory::All,
    }
}

fn cat_index(cat: LiveFeedCategory) -> usize {
    match cat {
        LiveFeedCategory::All => 0,
        LiveFeedCategory::FillsAndPositions => 1,
        LiveFeedCategory::LiqAndFlips => 2,
        LiveFeedCategory::Transfers => 3,
    }
}
