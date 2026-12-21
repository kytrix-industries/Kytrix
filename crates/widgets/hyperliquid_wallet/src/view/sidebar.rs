use std::{cell::RefCell, rc::Rc};

use data_core::address::EvmAddress;
use smol_str::SmolStr;
use ui::{
    app::Window,
    chart::ChartContent,
    color::Color,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, VisualStyle},
    text::shaper::TextAlign,
    theme::{IconSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    analytics::PortfolioPointF64,
    charts::{SceneScratch, build_sparkline},
    config::{HyperliquidWalletConfig, MAX_WALLET_ADDRESSES, clamp_color_index},
    engine::WalletEngine,
    format::PrivacyMask,
    view::types::{
        LayoutMode, SIDEBAR_WIDTH_PX, ViewAction, WorkspaceStage, bg_vis, bump_sidebar_rebuild,
        bump_slot_update, col_g, col_w, ls, mount_divider_h, row_w, single_line_ts,
        update_text_diff,
    },
};

const NAV_HEIGHT_PX: f32 = 32.0;
const SLOT_HEIGHT_PX: f32 = 56.0;
const SPARK_W_PX: f32 = 52.0;
const SPARK_H_PX: f32 = 22.0;

struct SidebarSlotDom {
    root: NodeId,
    spark_box: NodeId,
    color_dot: NodeId,
    name_node: NodeId,
    status_dot: NodeId,
    equity_node: NodeId,
    upnl_node: NodeId,
    spark_node: NodeId,
    bound_addr: Rc<RefCell<Option<EvmAddress>>>,
    visible: bool,
    selected: bool,
    last_dot_color: Color,
    last_status_color: Color,
    last_name: (SmolStr, Color),
    last_equity: (SmolStr, Color),
    last_upnl: (SmolStr, Color),
    last_spark_sig: Option<(u64, u8, u8, bool)>,
    last_pa_sig: Option<(u64, u8, u8)>,
    last_pa_pos: bool,
}

pub struct SidebarPool {
    root: NodeId,
    nav_overview: NodeId,
    nav_overview_lbl: NodeId,
    nav_feed: NodeId,
    nav_feed_lbl: NodeId,
    section_lbl: NodeId,
    slots: [SidebarSlotDom; MAX_WALLET_ADDRESSES],
    visible: bool,
    last_stage: Option<WorkspaceStage>,
    last_locale: Option<i18n::locale::Locale>,
    scratch: SceneScratch,
}

impl SidebarPool {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
        lang: &LanguageState,
    ) -> Self {
        bump_sidebar_rebuild();
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ctx.mount_surface(
            parent,
            SurfaceRole::FlatRow,
            ls().column()
                .width(px(SIDEBAR_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.xs))
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Navigation,
            lang.text("widget.hyperliquid_wallet.sidebar_wallets"),
            None,
        );

        let nav_overview = mount_nav_item(
            ctx,
            root,
            IconName::Grid,
            lang.text("widget.hyperliquid_wallet.nav_overview"),
            &theme,
            {
                let q = Rc::clone(&actions);
                let w = dispatcher.clone();
                move || {
                    q.borrow_mut().push(ViewAction::OpenOverview);
                    w.wake();
                }
            },
        );
        let nav_feed = mount_nav_item(
            ctx,
            root,
            IconName::Activity,
            lang.text("widget.hyperliquid_wallet.nav_live_feed"),
            &theme,
            {
                let q = Rc::clone(&actions);
                let w = dispatcher.clone();
                move || {
                    q.borrow_mut().push(ViewAction::OpenLiveFeed);
                    w.wake();
                }
            },
        );

        mount_divider_h(ctx, root, p.divider);

        let section_lbl = ctx.mount_text_styled(
            root,
            lang.text("widget.hyperliquid_wallet.sidebar_wallets"),
            single_line_ts(
                &theme,
                TextRole::CompactLabel,
                p.text_muted,
                TextAlign::Start,
            ),
            ls().width_percent(1.0)
                .padding(LogicalEdges::xy(sp.xs, sp.xxs))
                .flex_shrink(0.0),
        );

        let list_area = ctx.mount_box(
            root,
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_height(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let list_col = ctx.mount_box(
            list_area,
            col_w(2.0).flex_shrink(0.0),
            VisualStyle::default(),
        );
        let sparks_col = ctx.mount_box(
            list_area,
            ls().absolute()
                .inset_right_top(sp.xs, px(0.0))
                .width(px(SPARK_W_PX))
                .column()
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(sparks_col, true);

        let slots = std::array::from_fn(|_| {
            mount_sidebar_slot(
                ctx,
                list_col,
                sparks_col,
                &theme,
                Rc::clone(&actions),
                dispatcher.clone(),
            )
        });

        Self {
            root,
            nav_overview: nav_overview.0,
            nav_overview_lbl: nav_overview.1,
            nav_feed: nav_feed.0,
            nav_feed_lbl: nav_feed.1,
            section_lbl,
            slots,
            visible: true,
            last_stage: None,
            last_locale: Some(lang.current()),
            scratch: SceneScratch::default(),
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        self.set_mode(
            window,
            if visible {
                LayoutMode::SplitWide
            } else {
                LayoutMode::CompactNarrow
            },
        );
    }

    pub fn set_mode(&mut self, window: &mut Window, mode: LayoutMode) {
        let should_show = matches!(mode, LayoutMode::SplitWide);
        if self.visible == should_show {
            return;
        }
        self.visible = should_show;
        let lay = if should_show {
            ls().column()
                .width(px(SIDEBAR_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(px(4.0)))
                .gap(px(0.0), px(4.0))
                .overflow_hidden()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.root, lay);
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &HyperliquidWalletConfig,
        engine: &mut WalletEngine,
        ordered_wallets: &[EvmAddress],
        stage: WorkspaceStage,
    ) {
        if !self.visible {
            return;
        }

        let p = theme.palette;
        if self.last_locale != Some(lang.current()) {
            self.last_locale = Some(lang.current());
            window.set_text_paint_only(
                self.nav_overview_lbl,
                lang.text("widget.hyperliquid_wallet.nav_overview"),
            );
            window.set_text_paint_only(
                self.nav_feed_lbl,
                lang.text("widget.hyperliquid_wallet.nav_live_feed"),
            );
            window.set_text_paint_only(
                self.section_lbl,
                lang.text("widget.hyperliquid_wallet.sidebar_wallets"),
            );
        }

        if self.last_stage != Some(stage) {
            self.last_stage = Some(stage);
            let ov_active = matches!(stage, WorkspaceStage::Overview);
            let fd_active = matches!(stage, WorkspaceStage::LiveFeed);
            let _ = window.set_visual_style(
                self.nav_overview,
                if ov_active {
                    bg_vis(p.accent_soft, theme.radius.base)
                } else {
                    bg_vis(Color::TRANSPARENT, theme.radius.base)
                },
            );
            window.set_text_color(
                self.nav_overview_lbl,
                if ov_active {
                    p.accent
                } else {
                    p.text_secondary
                },
            );
            let _ = window.set_visual_style(
                self.nav_feed,
                if fd_active {
                    bg_vis(p.accent_soft, theme.radius.base)
                } else {
                    bg_vis(Color::TRANSPARENT, theme.radius.base)
                },
            );
            window.set_text_color(
                self.nav_feed_lbl,
                if fd_active {
                    p.accent
                } else {
                    p.text_secondary
                },
            );
        }

        let active_wallet = match stage {
            WorkspaceStage::Detail(addr) => Some(addr),
            _ => None,
        };

        for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
            let Some(&addr) = ordered_wallets.get(slot_idx) else {
                if slot.visible {
                    slot.visible = false;
                    *slot.bound_addr.borrow_mut() = None;
                    let _ = window.set_layout_style(slot.root, ls().display_none());
                    let _ = window.set_layout_style(slot.spark_box, ls().display_none());
                }
                continue;
            };

            if !slot.visible {
                slot.visible = true;
                let sp = theme.spacing;
                let _ = window.set_layout_style(
                    slot.root,
                    row_w(sp.xs.0)
                        .height(px(SLOT_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .padding(LogicalEdges::new(
                            sp.xxs,
                            px(sp.xs.0 + SPARK_W_PX + sp.xs.0),
                            sp.xxs,
                            sp.xs,
                        ))
                        .align_center()
                        .overflow_hidden(),
                );
                let _ = window.set_layout_style(
                    slot.spark_box,
                    ls().height(px(SLOT_HEIGHT_PX))
                        .width(px(SPARK_W_PX))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_center(),
                );
            }

            let addr_changed = *slot.bound_addr.borrow() != Some(addr);
            if addr_changed {
                *slot.bound_addr.borrow_mut() = Some(addr);
            }

            let is_selected = active_wallet == Some(addr);
            if slot.selected != is_selected || addr_changed {
                slot.selected = is_selected;
                let _ = window.set_visual_style(
                    slot.root,
                    if is_selected {
                        bg_vis(p.accent_soft, theme.radius.base)
                    } else {
                        bg_vis(Color::TRANSPARENT, theme.radius.base)
                    },
                );
            }

            let entry = config.entry(addr);
            let color_idx = entry.map_or(0, |e| clamp_color_index(e.color_index));
            let dot_col = p.follow_groups[color_idx as usize].dot;
            if slot.last_dot_color != dot_col {
                slot.last_dot_color = dot_col;
                let _ = window.set_visual_style(slot.color_dot, bg_vis(dot_col, theme.radius.pill));
            }

            let alias = entry.map_or("", |e| e.alias.as_str());
            let name_txt = PrivacyMask::wallet_label(alias, addr, config.privacy_mode);
            let name_col = if is_selected {
                p.accent
            } else {
                p.text_primary
            };

            let (equity_txt, upnl_txt, upnl_col, status_col, port_rev, period_positive, spark_vals) =
                if let Some(state) = engine.wallets.get_mut(&addr) {
                    let st_col = if state.error.is_some() {
                        p.danger
                    } else if state.degraded {
                        p.warning
                    } else if state.initial_loaded {
                        p.success
                    } else {
                        p.text_dim
                    };
                    let (total_eq, perp_upnl) = {
                        let exp = state.exposure(&engine.price_book);
                        (exp.total_equity, exp.perp_upnl)
                    };
                    let eq_s = PrivacyMask::compact_usd(total_eq, config.privacy_mode);
                    let up_s = PrivacyMask::signed_compact_usd(perp_upnl, config.privacy_mode);
                    let up_c = if perp_upnl.is_zero() {
                        p.text_secondary
                    } else {
                        theme.market_color(!perp_upnl.is_sign_negative())
                    };
                    let p_rev = state.portfolio_rev;
                    let pa_key = (
                        p_rev,
                        config.portfolio_range as u8,
                        config.portfolio_scope as u8,
                    );
                    let (pos, spark_vals) = if !addr_changed && slot.last_pa_sig == Some(pa_key) {
                        let sig = (pa_key.0, pa_key.1, pa_key.2, slot.last_pa_pos);
                        if slot.last_spark_sig == Some(sig) {
                            (slot.last_pa_pos, None)
                        } else {
                            let pa = state.portfolio_analytics(
                                config.portfolio_range,
                                config.portfolio_scope,
                            );
                            (
                                slot.last_pa_pos,
                                Some(downsample_spark_values(&pa.account_value_points)),
                            )
                        }
                    } else {
                        let pa = state
                            .portfolio_analytics(config.portfolio_range, config.portfolio_scope);
                        let pos = !pa.period_pnl.is_sign_negative();
                        slot.last_pa_sig = Some(pa_key);
                        slot.last_pa_pos = pos;
                        let sig = (pa_key.0, pa_key.1, pa_key.2, pos);
                        let vals = (addr_changed || slot.last_spark_sig != Some(sig))
                            .then(|| downsample_spark_values(&pa.account_value_points));
                        (pos, vals)
                    };
                    let sig = (pa_key.0, pa_key.1, pa_key.2, pos);
                    (eq_s, up_s, up_c, st_col, sig, pos, spark_vals)
                } else {
                    (
                        SmolStr::new_static("--"),
                        SmolStr::new_static("--"),
                        p.text_muted,
                        p.text_dim,
                        (0, 0, 0, true),
                        true,
                        None,
                    )
                };

            if slot.last_status_color != status_col {
                slot.last_status_color = status_col;
                let _ =
                    window.set_visual_style(slot.status_dot, bg_vis(status_col, theme.radius.pill));
            }

            let mut changed = false;
            changed |= update_text_diff(
                window,
                slot.name_node,
                &mut slot.last_name,
                name_txt,
                name_col,
            );
            changed |= update_text_diff(
                window,
                slot.equity_node,
                &mut slot.last_equity,
                equity_txt,
                p.text_primary,
            );
            changed |= update_text_diff(
                window,
                slot.upnl_node,
                &mut slot.last_upnl,
                upnl_txt,
                upnl_col,
            );
            if let Some(vals) = spark_vals {
                slot.last_spark_sig = Some(port_rev);
                let mut chart = build_sparkline(
                    &vals,
                    SPARK_W_PX,
                    SPARK_H_PX,
                    period_positive,
                    theme,
                    &mut self.scratch,
                );
                for layer in &mut chart.layers {
                    if let ui::chart::ChartLayer::Polyline(poly) = layer {
                        poly.glow = None;
                    }
                }
                window.set_chart(slot.spark_node, chart);
                changed = true;
            }
            if changed {
                bump_slot_update();
            }
        }
    }
}

fn mount_nav_item(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    icon: IconName,
    label: SmolStr,
    theme: &Theme,
    mut on_click: impl FnMut() + 'static,
) -> (NodeId, NodeId) {
    let sp = theme.spacing;
    let p = theme.palette;
    let row = ctx.mount_surface(
        parent,
        SurfaceRole::FlatRow,
        row_w(sp.xs.0)
            .height(px(NAV_HEIGHT_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(sp.sm, px(0.0)))
            .align_center()
            .overflow_hidden(),
    );
    ctx.set_a11y(row, accesskit::Role::Button, label.clone(), None);
    ctx.set_focusable(row, FocusPolicy::TabStop);
    ctx.set_cursor(row, Cursor::Pointer);
    let ic = Icon::new(icon)
        .size(IconSize::Sm.px())
        .color(p.text_secondary)
        .mount(ctx, row);
    ctx.window.set_pointer_transparent(ic, true);
    let lbl = ctx.mount_text_styled(
        row,
        label,
        single_line_ts(
            theme,
            TextRole::ControlLabel,
            p.text_secondary,
            TextAlign::Start,
        ),
        ls().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(lbl, true);
    ctx.window.on_event(row, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        ) {
            on_click();
            Propagation::Stop
        } else {
            Propagation::Continue
        }
    });
    (row, lbl)
}

fn mount_sidebar_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    sparks_parent: NodeId,
    theme: &Theme,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
) -> SidebarSlotDom {
    let p = theme.palette;
    let sp = theme.spacing;
    let root = ctx.mount_surface(parent, SurfaceRole::FlatRow, ls().display_none());
    ctx.set_a11y(root, accesskit::Role::Button, "wallet", None);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_cursor(root, Cursor::Pointer);

    let left_col = ctx.mount_box(
        root,
        col_g(2.0)
            .flex_grow(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(left_col, true);

    let top_row = ctx.mount_box(
        left_col,
        row_w(sp.xs.0).align_center().min_width(px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top_row, true);

    let color_dot = ctx.mount_box(
        top_row,
        ls().size(px(8.0), px(8.0)).flex_shrink(0.0),
        bg_vis(p.follow_groups[0].dot, theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(color_dot, true);

    let status_dot = ctx.mount_box(
        top_row,
        ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
        bg_vis(p.text_dim, theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(status_dot, true);

    let name_node = ctx.mount_text_styled(
        top_row,
        SmolStr::new_static(""),
        single_line_ts(
            theme,
            TextRole::ControlLabel,
            p.text_primary,
            TextAlign::Start,
        ),
        ls().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_node, true);

    let kpi_row = ctx.mount_box(
        left_col,
        row_w(sp.xs.0).align_center().justify_between(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(kpi_row, true);

    let equity_node = ctx.mount_text_styled(
        kpi_row,
        SmolStr::new_static(""),
        single_line_ts(
            theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::Start,
        ),
        ls().flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(equity_node, true);

    let upnl_node = ctx.mount_text_styled(
        kpi_row,
        SmolStr::new_static(""),
        single_line_ts(
            theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::End,
        ),
        ls().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(upnl_node, true);

    let spark_box = ctx.mount_box(sparks_parent, ls().display_none(), VisualStyle::default());
    ctx.window.set_pointer_transparent(spark_box, true);
    let spark_node = ctx.mount_chart(
        spark_box,
        ChartContent::default(),
        ls().size(px(SPARK_W_PX), px(SPARK_H_PX)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(spark_node, true);

    let bound_addr: Rc<RefCell<Option<EvmAddress>>> = Rc::new(RefCell::new(None));
    let ba_ref = Rc::clone(&bound_addr);
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        ) {
            if let Some(addr) = *ba_ref.borrow() {
                actions.borrow_mut().push(ViewAction::SelectWallet(addr));
                dispatcher.wake();
            }
            Propagation::Stop
        } else {
            Propagation::Continue
        }
    });

    SidebarSlotDom {
        root,
        spark_box,
        color_dot,
        name_node,
        status_dot,
        equity_node,
        upnl_node,
        spark_node,
        bound_addr,
        visible: false,
        selected: false,
        last_dot_color: p.follow_groups[0].dot,
        last_status_color: p.text_dim,
        last_name: (SmolStr::new_static(""), p.text_primary),
        last_equity: (SmolStr::new_static(""), p.text_primary),
        last_upnl: (SmolStr::new_static(""), p.text_secondary),
        last_spark_sig: None,
        last_pa_sig: None,
        last_pa_pos: true,
    }
}

const SPARK_MAX_POINTS: usize = 48;

fn downsample_spark_values(pts: &[PortfolioPointF64]) -> Vec<f64> {
    let n = pts.len();
    if n <= SPARK_MAX_POINTS {
        return pts.iter().map(|pt| pt.value).collect();
    }
    let mut out = Vec::with_capacity(SPARK_MAX_POINTS);
    let last = n - 1;
    let denom = (SPARK_MAX_POINTS - 1) as f64;
    for i in 0..SPARK_MAX_POINTS {
        let idx = ((i as f64 / denom) * last as f64).round() as usize;
        out.push(pts[idx.min(last)].value);
    }
    out
}
