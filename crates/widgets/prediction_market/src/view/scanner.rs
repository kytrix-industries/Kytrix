use std::{
    cell::{Cell, RefCell},
    hash::{Hash, Hasher},
    rc::Rc,
};

use ahash::AHasher;
use market_model::{
    error::VenueLoadState,
    prediction::{PredictionEventRef, PredictionEventsSort, PredictionOracleStatus},
    venue::VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone, BrandLoader},
        icon::{Icon, IconName},
        surface::EmptyState,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost,
            StackDirection, VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalRect, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::{
    pane::chrome::venue_brand_icon,
    services::{LanguageState, VenueStateTracker},
};

use crate::{
    config::{OddsUnit, PREDICTION_VENUES, ScannerFilterConfig},
    math::{format_compact_usd, format_countdown_localized, format_delta_pp, format_odds},
    quant::format_apy,
    store::{ScannerEntry, ScannerStore, TranslationCache, VenueScannerStatus},
    view::actions::{ActionSink, ViewAction, push_action, record_scanner_mount},
};

const SCANNER_ROW_H_PX: f32 = 34.0;
const SCANNER_HEADER_H_PX: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScannerColumns {
    show_change: bool,
    show_vol: bool,
    show_ends: bool,
    show_liq: bool,
    show_spread: bool,
    show_apy: bool,
}

impl ScannerColumns {
    const ALL: Self = Self {
        show_change: true,
        show_vol: true,
        show_ends: true,
        show_liq: true,
        show_spread: true,
        show_apy: true,
    };

    fn from_width(w: f32) -> Self {
        Self {
            show_change: w >= 440.0,
            show_vol: w >= 540.0,
            show_ends: w >= 640.0,
            show_liq: w >= 720.0,
            show_spread: w >= 810.0,
            show_apy: w >= 900.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct VenueBannerSig {
    states: [(VenueId, u8, bool); 3],
    filter_venue: Option<VenueId>,
    locale: i18n::locale::Locale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ScannerEmptyKind {
    None,
    Loading,
    AllDisconnected,
    AllFailed(SmolStr),
    NoMatches,
}

struct ScannerBindCtx<'a> {
    lang: &'a LanguageState,
    locale: i18n::locale::Locale,
    cols: ScannerColumns,
    ai_translate_enabled: bool,
    translations: &'a TranslationCache,
    now_ms: i64,
}

struct ScannerRowSlot {
    event_cell: NodeId,
    venue_icon: NodeId,
    last_venue: Option<VenueId>,
    title_text: RetainedTextHandle,
    oracle_badge: BadgeHandle,
    oracle_shown: bool,
    prob_text: RetainedTextHandle,
    change_text: RetainedTextHandle,
    vol_text: RetainedTextHandle,
    ends_text: RetainedTextHandle,
    liq_text: RetainedTextHandle,
    spread_text: RetainedTextHandle,
    apy_text: RetainedTextHandle,
    applied_cols: ScannerColumns,
}

impl RowSlot for ScannerRowSlot {
    type Item<'a> = &'a ScannerEntry;
    type Context<'a> = ScannerBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        ctx.set_cursor(host.row_node, Cursor::Pointer);
        let inner = ctx.mount_box(
            host.row_node,
            scanner_row_inner_layout(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let event_cell = ctx.mount_box(inner, event_col_layout(), VisualStyle::default());
        ctx.window.set_pointer_transparent(event_cell, true);

        let venue_icon = Icon::new(IconName::BrandPolymarket)
            .icon_size(IconSize::Xs)
            .color(p.text_secondary)
            .mount(ctx, event_cell);
        ctx.window.set_pointer_transparent(venue_icon, true);

        let title_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::ControlLabel,
            p.text_primary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        )
        .mount(ctx, event_cell, "");

        let oracle_badge = Badge::new("")
            .tone(BadgeTone::Warning)
            .mount(ctx, event_cell);
        let _ = ctx
            .window
            .set_layout_style(oracle_badge.root(), LayoutStyle::default().display_none());
        ctx.window
            .set_pointer_transparent(oracle_badge.root(), true);

        let prob_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_primary,
        )
        .font_weight(600)
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(prob_col_layout())
        .mount(ctx, inner, "");

        let mk_num = |c: &mut UiContext<'_>, col: Color, lay: LayoutStyle| {
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::NumericCompact, col)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .pointer_transparent(true)
                .layout(lay)
                .mount(c, inner, "")
        };

        let change_text = mk_num(ctx, p.text_secondary, change_col_layout(true));
        let vol_text = mk_num(ctx, p.text_secondary, vol_col_layout(true));
        let ends_text = mk_num(ctx, p.text_muted, ends_col_layout(true));
        let liq_text = mk_num(ctx, p.text_muted, liq_col_layout(true));
        let spread_text = mk_num(ctx, p.text_muted, spread_col_layout(true));
        let apy_text = mk_num(ctx, p.text_muted, apy_col_layout(true));

        Self {
            event_cell,
            venue_icon,
            last_venue: None,
            title_text,
            oracle_badge,
            oracle_shown: false,
            prob_text,
            change_text,
            vol_text,
            ends_text,
            liq_text,
            spread_text,
            apy_text,
            applied_cols: ScannerColumns::ALL,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        entry: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.applied_cols != user.cols {
            self.applied_cols = user.cols;
            let _ = ctx.window.set_layout_style(
                self.change_text.node(),
                change_col_layout(user.cols.show_change),
            );
            let _ = ctx
                .window
                .set_layout_style(self.vol_text.node(), vol_col_layout(user.cols.show_vol));
            let _ = ctx
                .window
                .set_layout_style(self.ends_text.node(), ends_col_layout(user.cols.show_ends));
            let _ = ctx
                .window
                .set_layout_style(self.liq_text.node(), liq_col_layout(user.cols.show_liq));
            let _ = ctx.window.set_layout_style(
                self.spread_text.node(),
                spread_col_layout(user.cols.show_spread),
            );
            let _ = ctx
                .window
                .set_layout_style(self.apy_text.node(), apy_col_layout(user.cols.show_apy));
        }

        let theme = ctx.theme.clone();
        let p = theme.palette;
        let card = &entry.card;
        let venue = card.event.route.venue;
        if self.last_venue != Some(venue) {
            self.last_venue = Some(venue);
            Icon::new(venue_brand_icon(venue))
                .icon_size(IconSize::Xs)
                .color(p.text_secondary)
                .update_node(ctx.window, self.venue_icon, p.text_secondary);
        }

        let title = if user.ai_translate_enabled {
            let key = format_smolstr!("ev:{}", card.event.event_id);
            user.translations
                .get(user.locale, key.as_str())
                .map(SmolStr::new)
                .unwrap_or_else(|| card.title.clone())
        } else {
            card.title.clone()
        };
        self.title_text.set_text(ctx.window, title.as_str());

        let oracle_info = match card.oracle_status {
            PredictionOracleStatus::Disputed => Some((
                user.lang.text("widget.prediction_market.oracle.disputed"),
                BadgeTone::Danger,
            )),
            PredictionOracleStatus::Proposed => Some((
                user.lang.text("widget.prediction_market.oracle.proposed"),
                BadgeTone::Warning,
            )),
            PredictionOracleStatus::Resolved => Some((
                user.lang.text("widget.prediction_market.oracle.resolved"),
                BadgeTone::Neutral,
            )),
            PredictionOracleStatus::Active => None,
        };
        match oracle_info {
            Some((lbl, tone)) => {
                self.oracle_badge.set_content(ctx.window, lbl, tone, &theme);
                if !self.oracle_shown {
                    self.oracle_shown = true;
                    let _ = ctx.window.set_layout_style(
                        self.oracle_badge.root(),
                        LayoutStyle::default()
                            .row()
                            .align_center()
                            .height(px(18.0))
                            .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                            .flex_shrink(0.0),
                    );
                }
            }
            None => {
                if self.oracle_shown {
                    self.oracle_shown = false;
                    let _ = ctx.window.set_layout_style(
                        self.oracle_badge.root(),
                        LayoutStyle::default().display_none(),
                    );
                }
            }
        }

        let prob_txt = entry.top_prob.map_or_else(
            || SmolStr::new_static("--"),
            |pr| format_odds(pr, OddsUnit::Percent),
        );
        self.prob_text.set_text(ctx.window, prob_txt.as_str());

        let raw_chg = card
            .change_24h
            .and_then(|d| rust_decimal::prelude::ToPrimitive::to_f64(&d))
            .filter(|v| v.is_finite());
        let (chg_txt, chg_col) = match raw_chg {
            Some(d) => (format_delta_pp(d), theme.market_color(d >= 0.0)),
            None => (SmolStr::new_static("--"), p.text_dim),
        };
        self.change_text
            .set_text_and_color(ctx.window, chg_txt.as_str(), chg_col);

        let vol_txt = format_compact_usd(entry.volume_24h_key);
        self.vol_text.set_text(ctx.window, vol_txt.as_str());

        let ends_txt = match entry.end_time_ms {
            Some(end_ms) => format_countdown_localized(user.now_ms, end_ms, user.lang),
            None => SmolStr::new_static("--"),
        };
        self.ends_text.set_text(ctx.window, ends_txt.as_str());

        let liq_txt = format_compact_usd(entry.liquidity_key);
        self.liq_text.set_text(ctx.window, liq_txt.as_str());

        let spr_txt = if entry.spread_key.is_finite() {
            format_odds(entry.spread_key, OddsUnit::Percent)
        } else {
            SmolStr::new_static("--")
        };
        self.spread_text.set_text(ctx.window, spr_txt.as_str());

        let apy_col = if entry.carry_eligible {
            p.accent
        } else {
            p.text_muted
        };
        let apy_txt = format_apy(entry.implied_apy_key);
        self.apy_text
            .set_text_and_color(ctx.window, apy_txt.as_str(), apy_col);
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {}

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.last_venue = None;
        self.title_text.sync_theme(window, theme, p.text_primary);
        self.prob_text.sync_theme(window, theme, p.text_primary);
        self.change_text.sync_theme(window, theme, p.text_secondary);
        self.vol_text.sync_theme(window, theme, p.text_secondary);
        self.ends_text.sync_theme(window, theme, p.text_muted);
        self.liq_text.sync_theme(window, theme, p.text_muted);
        self.spread_text.sync_theme(window, theme, p.text_muted);
        self.apy_text.sync_theme(window, theme, p.text_muted);
    }
}

pub struct ScannerView {
    root: NodeId,
    cta_banner_slot: NodeId,
    last_banner_sig: Option<VenueBannerSig>,
    hdr_event: RetainedTextHandle,
    hdr_prob: RetainedTextHandle,
    hdr_change: RetainedTextHandle,
    hdr_vol: RetainedTextHandle,
    hdr_ends: RetainedTextHandle,
    hdr_liq: RetainedTextHandle,
    hdr_spread: RetainedTextHandle,
    hdr_apy: RetainedTextHandle,
    list_slot: NodeId,
    list: VirtualListHandle<u64, ScannerRowSlot>,
    keys_scratch: Vec<u64>,
    last_scanner_ver: u64,
    last_sync_sig: Option<(u64, u64, ScannerColumns, bool, i18n::locale::Locale, i64)>,
    row_events: Rc<RefCell<Vec<PredictionEventRef>>>,
    empty_slot: NodeId,
    last_empty: Option<ScannerEmptyKind>,
    is_linked_follow: Rc<Cell<bool>>,
    last_cols: ScannerColumns,
    last_rect: LogicalRect,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl ScannerView {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        record_scanner_mount();
        let theme = ui.theme.clone();
        let p = theme.palette;

        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let cta_banner_slot = ui.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let hdr_row = ui.mount_box(root, scanner_header_layout(), VisualStyle::default());
        let h_start = header_ts(&theme, TextAlign::Start);
        let h_end = header_ts(&theme, TextAlign::End);

        let ev_lbl = lang.text("widget.prediction_market.scanner.col_market");
        let pr_lbl = lang.text("widget.prediction_market.outcomes_prob");
        let ch_lbl = lang.text("widget.prediction_market.scanner.change_24h");
        let vo_lbl = lang.text("widget.prediction_market.volume_24h");
        let en_lbl = lang.text("widget.prediction_market.scanner.sort_end_time");
        let lq_lbl = lang.text("widget.prediction_market.liquidity");
        let sp_lbl = lang.text("widget.prediction_market.scanner.spread");
        let ap_lbl = lang.text("widget.prediction_market.scanner.implied_apy");

        let he = ui.mount_text_styled(hdr_row, ev_lbl.clone(), h_start.clone(), event_col_layout());
        let hp = ui.mount_text_styled(hdr_row, pr_lbl.clone(), h_end.clone(), prob_col_layout());
        let hc = mount_sort_hdr(
            ui,
            hdr_row,
            ch_lbl.clone(),
            h_end.clone(),
            change_col_layout(true),
            PredictionEventsSort::Change24h,
            &actions,
            &dispatcher,
        );
        let hv = mount_sort_hdr(
            ui,
            hdr_row,
            vo_lbl.clone(),
            h_end.clone(),
            vol_col_layout(true),
            PredictionEventsSort::Volume24h,
            &actions,
            &dispatcher,
        );
        let hen = mount_sort_hdr(
            ui,
            hdr_row,
            en_lbl.clone(),
            h_end.clone(),
            ends_col_layout(true),
            PredictionEventsSort::EndTime,
            &actions,
            &dispatcher,
        );
        let hl = mount_sort_hdr(
            ui,
            hdr_row,
            lq_lbl.clone(),
            h_end.clone(),
            liq_col_layout(true),
            PredictionEventsSort::Liquidity,
            &actions,
            &dispatcher,
        );
        let hs = mount_sort_hdr(
            ui,
            hdr_row,
            sp_lbl.clone(),
            h_end.clone(),
            spread_col_layout(true),
            PredictionEventsSort::Spread,
            &actions,
            &dispatcher,
        );
        let ha = mount_sort_hdr(
            ui,
            hdr_row,
            ap_lbl.clone(),
            h_end.clone(),
            apy_col_layout(true),
            PredictionEventsSort::ImpliedApy,
            &actions,
            &dispatcher,
        );

        ui.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let list_slot = ui.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let prev_size = Rc::new(Cell::new((0.0f32, 0.0f32)));
        let a_lay = Rc::clone(&actions);
        let d_lay = dispatcher.clone();
        ui.window.on_layout_change(list_slot, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                let (pw, ph) = prev_size.get();
                if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                    prev_size.set((w, h));
                    push_action(&a_lay, &d_lay, ViewAction::ScannerListResized);
                }
            }
        });

        let row_events: Rc<RefCell<Vec<PredictionEventRef>>> = Rc::new(RefCell::new(Vec::new()));
        let is_linked_follow = Rc::new(Cell::new(false));

        let re_click = Rc::clone(&row_events);
        let linked_click = Rc::clone(&is_linked_follow);
        let a_click = Rc::clone(&actions);
        let d_click = dispatcher.clone();

        let re_act = Rc::clone(&row_events);
        let linked_act = Rc::clone(&is_linked_follow);
        let a_act = Rc::clone(&actions);
        let d_act = dispatcher.clone();

        let a_scroll = Rc::clone(&actions);
        let d_scroll = dispatcher.clone();

        let list = VirtualList::<u64, ScannerRowSlot>::mount(
            ui,
            list_slot,
            VirtualListConfig::<u64>::new(lang.text("widget.prediction_market.scanner.title"))
                .direction(StackDirection::TopDown)
                .extent(RowExtent::Uniform(SCANNER_ROW_H_PX))
                .overscan(2)
                .hover_overlay(HoverOverlay::SingleRow)
                .on_scroll(move |next_off| {
                    push_action(&a_scroll, &d_scroll, ViewAction::ScannerSetScroll(next_off));
                })
                .on_click(move |_key, row_idx, kind| {
                    if let Some(event) = re_click.borrow().get(row_idx).cloned() {
                        let (new_tab, force_local) = match kind {
                            RowClickKind::Middle | RowClickKind::CtrlPrimary => (true, false),
                            RowClickKind::DoubleClick => (false, true),
                            RowClickKind::Primary => (false, !linked_click.get()),
                        };
                        push_action(
                            &a_click,
                            &d_click,
                            ViewAction::ScannerOpenEvent {
                                event,
                                new_tab,
                                force_local,
                            },
                        );
                    }
                })
                .on_activate(move |_key, row_idx| {
                    if let Some(event) = re_act.borrow().get(row_idx).cloned() {
                        push_action(
                            &a_act,
                            &d_act,
                            ViewAction::ScannerOpenEvent {
                                event,
                                new_tab: false,
                                force_local: !linked_act.get(),
                            },
                        );
                    }
                }),
        );

        let empty_slot = ui.mount_box(
            list_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(empty_slot, LocalLayer::Hud);

        Self {
            root,
            cta_banner_slot,
            last_banner_sig: None,
            hdr_event: RetainedTextHandle::adopt(
                he,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                ev_lbl,
                h_start,
            ),
            hdr_prob: RetainedTextHandle::adopt(
                hp,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                pr_lbl,
                h_end.clone(),
            ),
            hdr_change: RetainedTextHandle::adopt(
                hc,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                ch_lbl,
                h_end.clone(),
            ),
            hdr_vol: RetainedTextHandle::adopt(
                hv,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                vo_lbl,
                h_end.clone(),
            ),
            hdr_ends: RetainedTextHandle::adopt(
                hen,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                en_lbl,
                h_end.clone(),
            ),
            hdr_liq: RetainedTextHandle::adopt(
                hl,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                lq_lbl,
                h_end.clone(),
            ),
            hdr_spread: RetainedTextHandle::adopt(
                hs,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                sp_lbl,
                h_end.clone(),
            ),
            hdr_apy: RetainedTextHandle::adopt(
                ha,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                ap_lbl,
                h_end,
            ),
            list_slot,
            list,
            keys_scratch: Vec::new(),
            last_scanner_ver: u64::MAX,
            last_sync_sig: None,
            row_events,
            empty_slot,
            last_empty: None,
            is_linked_follow,
            last_cols: ScannerColumns::ALL,
            last_rect: LogicalRect::ZERO,
            actions,
            dispatcher,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn list_slot(&self) -> NodeId {
        self.list_slot
    }

    pub fn visible_row_nodes(&self) -> Vec<NodeId> {
        let len = self.list.visible_range().len();
        (0..len)
            .filter_map(|vi| self.list.row_node_for_visible(vi))
            .collect()
    }

    pub fn rect_changed(&self, window: &Window) -> bool {
        let r = window.node_screen_rect(self.list_slot);
        (r.origin.x.0 - self.last_rect.origin.x.0).abs() > 0.25
            || (r.origin.y.0 - self.last_rect.origin.y.0).abs() > 0.25
            || (r.size.width.0 - self.last_rect.size.width.0).abs() > 0.25
            || (r.size.height.0 - self.last_rect.size.height.0).abs() > 0.25
    }

    pub fn set_linked_follow(&self, linked: bool) {
        self.is_linked_follow.set(linked);
    }

    pub fn visible_headers(&self) -> Vec<NodeId> {
        let mut out = vec![self.hdr_event.node(), self.hdr_prob.node()];
        if self.last_cols.show_change {
            out.push(self.hdr_change.node());
        }
        if self.last_cols.show_vol {
            out.push(self.hdr_vol.node());
        }
        if self.last_cols.show_ends {
            out.push(self.hdr_ends.node());
        }
        if self.last_cols.show_liq {
            out.push(self.hdr_liq.node());
        }
        if self.last_cols.show_spread {
            out.push(self.hdr_spread.node());
        }
        if self.last_cols.show_apy {
            out.push(self.hdr_apy.node());
        }
        out
    }

    pub fn visible_row_cells(&self) -> Vec<Vec<NodeId>> {
        let len = self.list.visible_range().len();
        (0..len)
            .filter_map(|vi| {
                let s = self.list.slot_for_visible(vi)?;
                let mut cells = vec![s.event_cell, s.prob_text.node()];
                if self.last_cols.show_change {
                    cells.push(s.change_text.node());
                }
                if self.last_cols.show_vol {
                    cells.push(s.vol_text.node());
                }
                if self.last_cols.show_ends {
                    cells.push(s.ends_text.node());
                }
                if self.last_cols.show_liq {
                    cells.push(s.liq_text.node());
                }
                if self.last_cols.show_spread {
                    cells.push(s.spread_text.node());
                }
                if self.last_cols.show_apy {
                    cells.push(s.apy_text.node());
                }
                Some(cells)
            })
            .collect()
    }

    pub fn first_visible_row(&self) -> Option<NodeId> {
        let range = self.list.visible_range();
        if range.is_empty() {
            return None;
        }
        let eff_h = self.list.effective_row_height().max(1.0);
        let first_idx = (self.list.scroll_y() / eff_h).floor().max(0.0) as usize;
        let vis_idx = first_idx.saturating_sub(range.start);
        self.list
            .row_node_for_visible(vis_idx)
            .or_else(|| self.list.row_node_for_visible(0))
    }

    pub fn is_scrollbar_visible(&self) -> bool {
        self.list.is_scrollbar_visible()
    }

    pub fn scroll_y(&self) -> f32 {
        self.list.scroll_y()
    }

    pub fn total_height(&self) -> f32 {
        self.list.total_height()
    }

    pub fn set_scroll_y(&mut self, offset: f32, _total_rows: usize, window: &mut Window) {
        self.list.set_scroll_y(window, offset);
    }

    pub fn visible_row_range(&self, _window: &Window, total_rows: usize) -> std::ops::Range<usize> {
        if total_rows == 0 {
            return 0..0;
        }
        let r = self.list.visible_range();
        if r.is_empty() {
            0..total_rows.min(16)
        } else {
            r.start.min(total_rows)..r.end.min(total_rows)
        }
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        if matches!(self.last_empty, Some(ScannerEmptyKind::Loading)) {
            self.last_empty = None;
            window.clear_children(self.empty_slot);
            let _ = window.set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn apply_theme_or_locale(&mut self, ui: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = ui.theme.clone();
        let muted = theme.palette.text_muted;
        self.list.sync_theme(ui.window, &theme);
        ui.window.set_a11y_label(
            self.list.root(),
            lang.text("widget.prediction_market.scanner.title"),
        );
        self.last_banner_sig = None;
        if self.last_empty.take().is_some() {
            ui.window.clear_children(self.empty_slot);
            let _ = ui
                .window
                .set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
        }
        self.hdr_event.sync_theme(ui.window, &theme, muted);
        self.hdr_prob.sync_theme(ui.window, &theme, muted);
        self.hdr_change.sync_theme(ui.window, &theme, muted);
        self.hdr_vol.sync_theme(ui.window, &theme, muted);
        self.hdr_ends.sync_theme(ui.window, &theme, muted);
        self.hdr_liq.sync_theme(ui.window, &theme, muted);
        self.hdr_spread.sync_theme(ui.window, &theme, muted);
        self.hdr_apy.sync_theme(ui.window, &theme, muted);
        self.hdr_event.set_text(
            ui.window,
            lang.text("widget.prediction_market.scanner.col_market")
                .as_str(),
        );
        self.hdr_prob.set_text(
            ui.window,
            lang.text("widget.prediction_market.outcomes_prob").as_str(),
        );
        self.hdr_change.set_text(
            ui.window,
            lang.text("widget.prediction_market.scanner.change_24h")
                .as_str(),
        );
        self.hdr_vol.set_text(
            ui.window,
            lang.text("widget.prediction_market.volume_24h").as_str(),
        );
        self.hdr_ends.set_text(
            ui.window,
            lang.text("widget.prediction_market.scanner.sort_end_time")
                .as_str(),
        );
        self.hdr_liq.set_text(
            ui.window,
            lang.text("widget.prediction_market.liquidity").as_str(),
        );
        self.hdr_spread.set_text(
            ui.window,
            lang.text("widget.prediction_market.scanner.spread")
                .as_str(),
        );
        self.hdr_apy.set_text(
            ui.window,
            lang.text("widget.prediction_market.scanner.implied_apy")
                .as_str(),
        );
        self.last_sync_sig = None;
    }

    pub fn sync(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        scanner: &ScannerStore,
        filter: &ScannerFilterConfig,
        venue_states: &VenueStateTracker,
        translations: &TranslationCache,
        now_ms: i64,
    ) {
        self.sync_venue_cta_banner(ui, lang, filter, venue_states);

        let slot_rect = ui.window.node_screen_rect(self.list_slot);
        self.last_rect = slot_rect;
        let cols = ScannerColumns::from_width(if slot_rect.size.width.0 > 1.0 {
            slot_rect.size.width.0
        } else {
            900.0
        });
        if cols != self.last_cols {
            self.last_cols = cols;
            self.apply_header_column_visibility(ui.window, cols);
        }

        let total_rows = scanner.visible_len();
        if total_rows == 0 {
            self.keys_scratch.clear();
            self.last_scanner_ver = u64::MAX;
            self.last_sync_sig = None;
            self.row_events.borrow_mut().clear();
            self.list.clear_content(ui.window);
            let any_loading = PREDICTION_VENUES.iter().any(|&v| {
                filter.matches_venue(v)
                    && (matches!(scanner.venue_status(v), VenueScannerStatus::Loading)
                        || matches!(venue_states.venue_state(v), VenueLoadState::Loading))
            });
            let all_disc = PREDICTION_VENUES
                .iter()
                .filter(|&&v| filter.matches_venue(v))
                .all(|&v| !venue_states.is_loaded(v));
            let mut loaded_count = 0usize;
            let mut failed_count = 0usize;
            let mut first_err: Option<SmolStr> = None;
            for &v in &PREDICTION_VENUES {
                if !filter.matches_venue(v) || !venue_states.is_loaded(v) {
                    continue;
                }
                loaded_count += 1;
                if let VenueScannerStatus::Error(err) = scanner.venue_status(v) {
                    failed_count += 1;
                    if first_err.is_none() {
                        first_err = Some(err.clone());
                    }
                }
            }
            let has_in_scope_entries = scanner
                .entries()
                .iter()
                .any(|e| filter.matches_venue(e.card.event.route.venue));
            let all_failed_err =
                if loaded_count > 0 && failed_count == loaded_count && !has_in_scope_entries {
                    first_err
                } else {
                    None
                };
            let kind = if any_loading {
                ScannerEmptyKind::Loading
            } else if all_disc {
                ScannerEmptyKind::AllDisconnected
            } else if let Some(err) = all_failed_err {
                ScannerEmptyKind::AllFailed(err)
            } else {
                ScannerEmptyKind::NoMatches
            };
            self.sync_empty_state(ui, lang, kind, venue_states);
            return;
        }

        self.sync_empty_state(ui, lang, ScannerEmptyKind::None, venue_states);

        let sc_ver = scanner.version();
        let keys_dirty = self.last_scanner_ver != sc_ver || self.keys_scratch.len() != total_rows;
        if keys_dirty {
            self.last_scanner_ver = sc_ver;
            self.keys_scratch.clear();
            let mut evs = self.row_events.borrow_mut();
            evs.clear();
            self.keys_scratch.reserve(total_rows);
            evs.reserve(total_rows);
            for ri in 0..total_rows {
                if let Some(entry) = scanner.visible_entry(ri) {
                    self.keys_scratch.push(hash_event_key(&entry.card.event));
                    evs.push(entry.card.event.clone());
                }
            }
        }

        let sync_sig = (
            sc_ver,
            translations.version(),
            cols,
            filter.ai_translate_enabled,
            lang.current(),
            now_ms / 60_000,
        );
        let mut bind_ctx = ScannerBindCtx {
            lang,
            locale: lang.current(),
            cols,
            ai_translate_enabled: filter.ai_translate_enabled,
            translations,
            now_ms,
        };
        if !keys_dirty
            && self.last_sync_sig == Some(sync_sig)
            && self.list.row_count() == self.keys_scratch.len()
        {
            let _ = self.list.sync_scroll(
                ui,
                &[],
                |row_idx| scanner.visible_entry(row_idx).expect("scanner entry"),
                &mut bind_ctx,
            );
        } else {
            self.last_sync_sig = Some(sync_sig);
            self.list.sync_uniform(
                ui,
                &self.keys_scratch,
                |row_idx| scanner.visible_entry(row_idx).expect("scanner entry"),
                &mut bind_ctx,
            );
        }
    }

    fn sync_venue_cta_banner(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        filter: &ScannerFilterConfig,
        venue_states: &VenueStateTracker,
    ) {
        let states = [
            venue_state_code(VenueId::Polymarket, venue_states),
            venue_state_code(VenueId::Kalshi, venue_states),
            venue_state_code(VenueId::Hyperliquid, venue_states),
        ];
        let sig = VenueBannerSig {
            states,
            filter_venue: filter.venue_filter,
            locale: lang.current(),
        };
        if self.last_banner_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_banner_sig = Some(sig);
        ui.clear_children(self.cta_banner_slot);

        let disconnected: Vec<(VenueId, bool)> = PREDICTION_VENUES
            .iter()
            .copied()
            .filter(|&v| filter.matches_venue(v) && !venue_states.is_loaded(v))
            .map(|v| (v, venue_states.needs_credentials(v)))
            .collect();

        let all_disc = PREDICTION_VENUES
            .iter()
            .filter(|&&v| filter.matches_venue(v))
            .all(|&v| !venue_states.is_loaded(v));

        if disconnected.is_empty() || all_disc {
            let _ = ui
                .window
                .set_layout_style(self.cta_banner_slot, LayoutStyle::default().display_none());
            return;
        }

        let sp = ui.theme.spacing;
        let p = ui.theme.palette;
        let _ = ui.window.set_layout_style(
            self.cta_banner_slot,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .align_center()
                .gap(sp.xs, sp.xs)
                .flex_shrink(0.0),
        );

        for (venue, needs_creds) in disconnected {
            let v_name = lang.text(venue.display_name_key());
            let is_loading = matches!(venue_states.venue_state(venue), VenueLoadState::Loading);
            if needs_creds && venue == VenueId::Kalshi {
                ui.mount_text(
                    self.cta_banner_slot,
                    lang.text("widget.prediction_market.scanner.kalshi_credentials_hint"),
                    TextRole::Meta,
                    p.text_muted,
                    LayoutStyle::default().flex_shrink(1.0),
                );
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("widget.prediction_market.scanner.configure_credentials"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Xs)
                    .leading_icon(IconName::Lock)
                    .mount_with(ui, self.cta_banner_slot, move || {
                        push_action(&a, &d, ViewAction::ScannerConfigureCredentials(venue));
                    });
            } else {
                let lbl = if is_loading {
                    lang.translate()
                        .try_format(
                            "widget.prediction_market.scanner.connecting_venue",
                            &[("venue", &v_name)],
                        )
                        .unwrap_or(v_name)
                } else {
                    lang.translate()
                        .try_format(
                            "widget.prediction_market.scanner.connect_venue",
                            &[("venue", &v_name)],
                        )
                        .unwrap_or(v_name)
                };
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lbl)
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .leading_icon(venue_brand_icon(venue))
                    .loading(is_loading)
                    .mount_with(ui, self.cta_banner_slot, move || {
                        if needs_creds {
                            push_action(&a, &d, ViewAction::ScannerConfigureCredentials(venue));
                        } else {
                            push_action(&a, &d, ViewAction::ScannerConnectVenue(venue));
                        }
                    });
            }
        }
    }

    fn sync_empty_state(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        kind: ScannerEmptyKind,
        venue_states: &VenueStateTracker,
    ) {
        if self.last_empty.as_ref() == Some(&kind) {
            return;
        }
        self.last_empty = Some(kind.clone());
        ui.clear_children(self.empty_slot);
        match kind {
            ScannerEmptyKind::None => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
            }
            ScannerEmptyKind::Loading => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                BrandLoader::new(px(32.0)).mount(ui, self.empty_slot);
            }
            ScannerEmptyKind::AllFailed(err) => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                let mut empty =
                    EmptyState::new(lang.text("widget.prediction_market.scanner.error"))
                        .icon(Some(IconName::AlertTriangle));
                if !err.is_empty() {
                    empty = empty.description(err);
                }
                let box_n = empty.mount(ui, self.empty_slot);
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, box_n, move || {
                        push_action(&a, &d, ViewAction::ScannerRefresh);
                    });
            }
            ScannerEmptyKind::AllDisconnected => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                let box_n = EmptyState::new(
                    lang.text("widget.prediction_market.scanner.all_disconnected_title"),
                )
                .description(lang.text("widget.prediction_market.scanner.all_disconnected_hint"))
                .icon(Some(IconName::WifiSlash))
                .mount(ui, self.empty_slot);

                let row = ui.mount_box(
                    box_n,
                    LayoutStyle::default()
                        .row()
                        .wrap()
                        .align_center()
                        .justify_center()
                        .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
                    VisualStyle::default(),
                );
                for venue in PREDICTION_VENUES {
                    let v_name = lang.text(venue.display_name_key());
                    let needs_creds = venue_states.needs_credentials(venue);
                    let lbl = if needs_creds {
                        format_smolstr!(
                            "{v_name}: {}",
                            lang.text("widget.prediction_market.scanner.configure_credentials")
                        )
                    } else {
                        lang.translate()
                            .try_format(
                                "widget.prediction_market.scanner.connect_venue",
                                &[("venue", &v_name)],
                            )
                            .unwrap_or(v_name)
                    };
                    let a = Rc::clone(&self.actions);
                    let d = self.dispatcher.clone();
                    Button::new(lbl)
                        .tone(if venue == VenueId::Polymarket {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Default
                        })
                        .size(ControlSize::Xs)
                        .leading_icon(venue_brand_icon(venue))
                        .mount_with(ui, row, move || {
                            if needs_creds {
                                push_action(&a, &d, ViewAction::ScannerConfigureCredentials(venue));
                            } else {
                                push_action(&a, &d, ViewAction::ScannerConnectVenue(venue));
                            }
                        });
                }
            }
            ScannerEmptyKind::NoMatches => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                EmptyState::new(lang.text("widget.prediction_market.scanner.empty"))
                    .icon(Some(IconName::Search))
                    .mount(ui, self.empty_slot);
            }
        }
    }

    fn apply_header_column_visibility(&mut self, window: &mut Window, cols: ScannerColumns) {
        let _ =
            window.set_layout_style(self.hdr_change.node(), change_col_layout(cols.show_change));
        let _ = window.set_layout_style(self.hdr_vol.node(), vol_col_layout(cols.show_vol));
        let _ = window.set_layout_style(self.hdr_ends.node(), ends_col_layout(cols.show_ends));
        let _ = window.set_layout_style(self.hdr_liq.node(), liq_col_layout(cols.show_liq));
        let _ =
            window.set_layout_style(self.hdr_spread.node(), spread_col_layout(cols.show_spread));
        let _ = window.set_layout_style(self.hdr_apy.node(), apy_col_layout(cols.show_apy));
    }
}

fn venue_state_code(v: VenueId, tracker: &VenueStateTracker) -> (VenueId, u8, bool) {
    let code = match tracker.venue_state(v) {
        VenueLoadState::Unloaded => 0,
        VenueLoadState::Loading => 1,
        VenueLoadState::Loaded => 2,
        VenueLoadState::Failed(_) => 3,
    };
    (v, code, tracker.needs_credentials(v))
}

fn hash_event_key(ev: &PredictionEventRef) -> u64 {
    let mut h = AHasher::default();
    ev.route.venue.hash(&mut h);
    ev.route.scope.as_str().hash(&mut h);
    ev.event_id.as_str().hash(&mut h);
    h.finish()
}

fn mount_sort_hdr(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    style: TextStyle,
    layout: LayoutStyle,
    sort: PredictionEventsSort,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> NodeId {
    let n = ui.mount_text_styled(parent, label, style, layout);
    ui.set_cursor(n, Cursor::Pointer);
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    ui.window.on_event(n, EventPhase::Target, move |ev, _| {
        if let RoutedEvent::PointerDown {
            button: PointerButton::Primary,
            ..
        } = ev.event
        {
            push_action(&a, &d, ViewAction::ScannerSelectSort(sort));
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    n
}

fn scanner_header_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(SCANNER_HEADER_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn scanner_row_inner_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .fill()
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn event_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(100.0))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn prob_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn change_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn vol_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(66.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn ends_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(80.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn liq_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(64.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn spread_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn apy_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn header_ts(theme: &Theme, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}
