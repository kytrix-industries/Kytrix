use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{RatioBar, RatioBarHandle},
        overlay::{HoverCard, PersistentHoverCardHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{Select, SelectHandle, SelectOption},
    },
    event::PointerButton,
    finance::mode_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalRect, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{BOOK_GROUPING_OPTIONS, BookDisplayMode, OddsDisplayUnit},
    math::{compute_vwap_slippage, format_compact_shares, format_compact_usdc, format_odds},
    store::{DEPTH_BAR_REST_OPACITY, DepthFlashTracker, GroupedBookRow, PredictionBookEngine},
    view::actions::ViewAction,
};

pub const BOOK_ROW_POOL: usize = 48;
const BOOK_ROW_HEIGHT: f32 = 22.0;

#[derive(Clone, Copy)]
struct SideSyncContext<'a> {
    theme: &'a Theme,
    flash: &'a DepthFlashTracker,
    now_s: f64,
    max_total: f64,
    odds_unit: OddsDisplayUnit,
    hovered_data_idx: Option<usize>,
}

#[derive(Clone, Copy)]
pub struct BookSyncParams<'a> {
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
    pub book: &'a PredictionBookEngine,
    pub flash: &'a DepthFlashTracker,
    pub now_s: f64,
    pub mode: BookDisplayMode,
    pub grouping: u16,
    pub odds_unit: OddsDisplayUnit,
    pub error: Option<&'a str>,
}

struct BookRowDom {
    root: NodeId,
    bar: NodeId,
    price_node: NodeId,
    size_node: NodeId,
    total_node: NodeId,
    visible: bool,
    highlighted: bool,
}

struct SidePoolDom {
    slot: NodeId,
    rows: Vec<BookRowDom>,
    scrollbar: OverlayScrollbarHandle,
    scroll_offset: usize,
    is_bid: bool,
}

pub struct BookView {
    pub root: NodeId,
    mode_ctrl: SegmentedControlHandle,
    mode_glyphs: Vec<MarketModeGlyphHandle>,
    grouping_select: SelectHandle,
    spread_label: NodeId,
    imbalance_bar: RatioBarHandle,
    error_banner: NodeId,
    error_text: NodeId,
    retry_btn: ButtonHandle,
    empty_node: NodeId,
    bids_pool: SidePoolDom,
    asks_pool: SidePoolDom,
    hover_card: PersistentHoverCardHandle,
    hc_title: NodeId,
    hc_vwap: NodeId,
    hc_slippage: NodeId,
    hc_notional: NodeId,
    last_mode: BookDisplayMode,
    last_grouping: u16,
    last_hovered_row: Option<(bool, usize)>,
}

impl BookView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<ViewAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header = ctx.mount_surface(
            root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(28.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
        );

        let left = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );

        let mode_opts: Vec<SegmentedOption> = BookDisplayMode::ALL
            .iter()
            .map(|m| SegmentedOption::new(m.label_key(), lang.text(m.label_key())))
            .collect();
        let act_mode = Rc::clone(&actions);
        let glyphs_cell: Rc<RefCell<Vec<MarketModeGlyphHandle>>> =
            Rc::new(RefCell::new(Vec::new()));
        let glyphs_inner = Rc::clone(&glyphs_cell);
        let (mode_ctrl, _) = SegmentedControl::new(mode_opts, 0)
            .size(ControlSize::Xs)
            .mount_custom_with(
                ctx,
                left,
                move |c, seg_parent, idx, active| {
                    let kind = match BookDisplayMode::ALL[idx] {
                        BookDisplayMode::All => MarketModeGlyphKind::OrderBookBoth,
                        BookDisplayMode::Bids => MarketModeGlyphKind::UpOnly,
                        BookDisplayMode::Asks => MarketModeGlyphKind::DownOnly,
                    };
                    let glyph = MarketModeGlyph::new(kind)
                        .active(active)
                        .mount(c, seg_parent);
                    glyphs_inner.borrow_mut().push(glyph);
                },
                move |idx| {
                    if let Some(&m) = BookDisplayMode::ALL.get(idx) {
                        act_mode.borrow_mut().push(ViewAction::SelectBookMode(m));
                    }
                },
            );
        let mode_glyphs = std::mem::take(&mut *glyphs_cell.borrow_mut());

        let grp_opts: Vec<SelectOption> = BOOK_GROUPING_OPTIONS
            .iter()
            .map(|g| {
                let lbl = Self::grouping_label(*g);
                SelectOption::new(lbl.clone(), lbl)
            })
            .collect();
        let act_grp = Rc::clone(&actions);
        let grouping_select = Select::new(grp_opts, Some(1))
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(ctx, left, move |idx| {
                if let Some(&g) = BOOK_GROUPING_OPTIONS.get(idx) {
                    act_grp.borrow_mut().push(ViewAction::SelectBookGrouping(g));
                }
            });

        let right = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        let spread_label = ctx.mount_text(
            right,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        let imbalance_bar = RatioBar::new(0.5).height(px(6.0)).mount(ctx, right);
        let _ = ctx.window.set_layout_style(
            imbalance_bar.root(),
            LayoutStyle::default()
                .width(px(64.0))
                .height(px(6.0))
                .flex_shrink(0.0),
        );

        let col_hdr = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(20.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between(),
            VisualStyle::default().with_border(px(0.0), p.divider),
        );
        let _ = ctx.mount_text(
            col_hdr,
            lang.text("widget.prediction_market.book_price"),
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default().width_percent(0.33),
        );
        let _ = ctx.mount_text(
            col_hdr,
            lang.text("widget.prediction_market.book_size"),
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default().width_percent(0.33),
        );
        let _ = ctx.mount_text(
            col_hdr,
            lang.text("widget.prediction_market.book_total"),
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default().width_percent(0.33),
        );

        let error_banner = ctx.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(p.danger_soft),
        );
        let error_text = ctx.mount_text(
            error_banner,
            SmolStr::new_static(""),
            TextRole::CompactLabel,
            p.danger,
            LayoutStyle::default().flex_grow(1.0),
        );
        let act_retry = Rc::clone(&actions);
        let retry_btn = Button::new(lang.text("widget.prediction_market.book_retry"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, error_banner, move || {
                act_retry.borrow_mut().push(ViewAction::BookRetry);
            });

        let empty_node = ctx.mount_text(
            root,
            lang.text("widget.prediction_market.book_no_book"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default().display_none(),
        );

        let body_split = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let bids_pool = Self::mount_side_pool(ctx, body_split, true, Rc::clone(&actions));
        let asks_pool = Self::mount_side_pool(ctx, body_split, false, Rc::clone(&actions));

        let hc_title_cell: Rc<Cell<Option<(NodeId, NodeId, NodeId, NodeId)>>> =
            Rc::new(Cell::new(None));
        let hc_inner = Rc::clone(&hc_title_cell);
        let hover_card = HoverCard::new()
            .side(PopupSide::Left)
            .align(PopupAlign::Start)
            .width(px(210.0))
            .animate_enter(false)
            .mount_persistent(ctx, move |c, card| {
                let cp = c.theme.palette;
                let t = c.mount_text(
                    card,
                    SmolStr::new_static(""),
                    TextRole::PanelTitle,
                    cp.text_primary,
                    LayoutStyle::default(),
                );
                let v = c.mount_text(
                    card,
                    SmolStr::new_static(""),
                    TextRole::NumericCompact,
                    cp.text_secondary,
                    LayoutStyle::default(),
                );
                let s = c.mount_text(
                    card,
                    SmolStr::new_static(""),
                    TextRole::NumericCompact,
                    cp.text_secondary,
                    LayoutStyle::default(),
                );
                let n = c.mount_text(
                    card,
                    SmolStr::new_static(""),
                    TextRole::NumericCompact,
                    cp.text_muted,
                    LayoutStyle::default(),
                );
                hc_inner.set(Some((t, v, s, n)));
            });
        let (hc_title, hc_vwap, hc_slippage, hc_notional) = hc_title_cell
            .get()
            .expect("book hover card content mounted");

        Self {
            root,
            mode_ctrl,
            mode_glyphs,
            grouping_select,
            spread_label,
            imbalance_bar,
            error_banner,
            error_text,
            retry_btn,
            empty_node,
            bids_pool,
            asks_pool,
            hover_card,
            hc_title,
            hc_vwap,
            hc_slippage,
            hc_notional,
            last_mode: BookDisplayMode::All,
            last_grouping: 10,
            last_hovered_row: None,
        }
    }

    fn grouping_label(bps: u16) -> SmolStr {
        match bps {
            1 => SmolStr::new_static("0.1¢"),
            10 => SmolStr::new_static("1¢"),
            _ => SmolStr::new_static("10¢"),
        }
    }

    fn mount_side_pool(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        is_bid: bool,
        actions: Rc<RefCell<Vec<ViewAction>>>,
    ) -> SidePoolDom {
        let p = ctx.theme.palette;
        let slot = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
                .relative(),
            VisualStyle::default(),
        );
        let rows_layer = ctx.mount_box(
            slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let bar_color = if is_bid { p.market_up } else { p.market_down };
        let price_color = if is_bid { p.market_up } else { p.market_down };

        let mut rows = Vec::with_capacity(BOOK_ROW_POOL);
        for row_idx in 0..BOOK_ROW_POOL {
            let row = ctx.mount_box(
                rows_layer,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ctx.set_cursor(row, Cursor::Pointer);

            let bar_lay = LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(1.0))
                .width_percent(1.0)
                .height(px(BOOK_ROW_HEIGHT - 2.0));
            let bar = ctx.mount_box(
                row,
                bar_lay,
                VisualStyle::default().with_background(bar_color),
            );
            ctx.window.set_pointer_transparent(bar, true);
            ctx.window
                .set_motion_scalar(bar, PropertyKind::Opacity, DEPTH_BAR_REST_OPACITY);

            let price_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                price_color,
                LayoutStyle::default().width_percent(0.33),
            );
            ctx.window.set_pointer_transparent(price_node, true);

            let size_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_primary,
                LayoutStyle::default().width_percent(0.33),
            );
            ctx.window.set_pointer_transparent(size_node, true);

            let total_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_secondary,
                LayoutStyle::default().width_percent(0.33),
            );
            ctx.window.set_pointer_transparent(total_node, true);

            let act = Rc::clone(&actions);
            ctx.window
                .on_event(row, EventPhase::Target, move |ev, _win| match ev.event {
                    RoutedEvent::PointerEnter { .. } | RoutedEvent::PointerMove { .. } => {
                        act.borrow_mut()
                            .push(ViewAction::BookRowHover(Some((is_bid, row_idx))));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        act.borrow_mut().push(ViewAction::BookRowHover(None));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    } => {
                        act.borrow_mut()
                            .push(ViewAction::BookRowHover(Some((is_bid, row_idx))));
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                });

            rows.push(BookRowDom {
                root: row,
                bar,
                price_node,
                size_node,
                total_node,
                visible: false,
                highlighted: false,
            });
        }

        let act_scroll = Rc::clone(&actions);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, slot, move |next_off| {
            let idx = (next_off / BOOK_ROW_HEIGHT).round().max(0.0) as usize;
            let action = if is_bid {
                ViewAction::BookScrollBids(idx)
            } else {
                ViewAction::BookScrollAsks(idx)
            };
            act_scroll.borrow_mut().push(action);
        });

        SidePoolDom {
            slot,
            rows,
            scrollbar,
            scroll_offset: 0,
            is_bid,
        }
    }

    pub fn set_scroll(&mut self, is_bid: bool, offset: usize) {
        if is_bid {
            self.bids_pool.scroll_offset = offset;
        } else {
            self.asks_pool.scroll_offset = offset;
        }
    }

    pub fn hide_hover_card(&mut self, window: &mut Window, theme: &Theme) {
        self.last_hovered_row = None;
        self.hover_card.hide(window, theme);
        Self::sync_sweep_highlight(window, theme, &mut self.bids_pool, None);
        Self::sync_sweep_highlight(window, theme, &mut self.asks_pool, None);
    }

    fn sync_sweep_highlight(
        window: &mut Window,
        theme: &Theme,
        pool: &mut SidePoolDom,
        hovered_data_idx: Option<usize>,
    ) {
        let start = pool.scroll_offset;
        for (i, dom) in pool.rows.iter_mut().enumerate() {
            let hl = dom.visible && hovered_data_idx.is_some_and(|h| start + i <= h);
            if hl != dom.highlighted {
                dom.highlighted = hl;
                let style = if hl {
                    VisualStyle::default().with_background(theme.palette.accent_soft)
                } else {
                    VisualStyle::default()
                };
                let _ = window.set_visual_style(dom.root, style);
            }
        }
    }

    pub fn sync(&mut self, window: &mut Window, params: BookSyncParams<'_>) {
        let BookSyncParams {
            theme,
            lang,
            book,
            flash,
            now_s,
            mode,
            grouping,
            odds_unit,
            error,
        } = params;
        if self.last_mode != mode {
            self.last_mode = mode;
            if let Some(idx) = BookDisplayMode::ALL.iter().position(|&m| m == mode) {
                let _ = self.mode_ctrl.set_selected(window, idx, theme);
                for (g_idx, glyph) in self.mode_glyphs.iter_mut().enumerate() {
                    glyph.sync(window, theme, g_idx == idx);
                }
            }
            let show_bids = mode != BookDisplayMode::Asks;
            let show_asks = mode != BookDisplayMode::Bids;
            let pool_lay = LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
                .relative();
            let _ = window.set_layout_style(
                self.bids_pool.slot,
                if show_bids {
                    pool_lay.clone()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.asks_pool.slot,
                if show_asks {
                    pool_lay
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        if self.last_grouping != grouping {
            self.last_grouping = grouping;
            let idx = BOOK_GROUPING_OPTIONS.iter().position(|&g| g == grouping);
            let _ = self.grouping_select.set_selected(window, idx, theme);
        }

        if let Some(err) = error {
            let _ = window.set_layout_style(
                self.error_banner,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(px(8.0), px(4.0)))
                    .align_center()
                    .gap(px(8.0), px(0.0)),
            );
            window.set_text_paint_only(self.error_text, err);
        } else {
            let _ =
                window.set_layout_style(self.error_banner, LayoutStyle::default().display_none());
        }

        let spread_text = match book.spread {
            Some(sp) => {
                let formatted = format!("{:.1}¢", sp * 100.0);
                lang.translate()
                    .try_format(
                        "widget.prediction_market.book.spread",
                        &[("spread", &formatted)],
                    )
                    .unwrap_or_else(|| SmolStr::from(format!("Spread: {formatted}")))
            }
            None => SmolStr::new_static(""),
        };
        window.set_text_paint_only(self.spread_label, spread_text);
        let up_ratio = ((book.imbalance + 1.0) * 0.5).clamp(0.0, 1.0) as f32;
        let _ = self.imbalance_bar.set_ratio(window, up_ratio);

        let is_empty = book.bids.is_empty() && book.asks.is_empty();
        let _ = window.set_layout_style(
            self.empty_node,
            if is_empty && error.is_none() {
                LayoutStyle::default().padding(LogicalEdges::all(px(12.0)))
            } else {
                LayoutStyle::default().display_none()
            },
        );

        let max_total = book.max_total_shares.max(1.0);
        let hovered_bid_idx = self.last_hovered_row.and_then(|(is_bid, pool_idx)| {
            is_bid.then_some(self.bids_pool.scroll_offset + pool_idx)
        });
        let hovered_ask_idx = self.last_hovered_row.and_then(|(is_bid, pool_idx)| {
            (!is_bid).then_some(self.asks_pool.scroll_offset + pool_idx)
        });
        Self::sync_side_pool(
            window,
            &mut self.bids_pool,
            &book.bids,
            SideSyncContext {
                theme,
                flash,
                now_s,
                max_total,
                odds_unit,
                hovered_data_idx: hovered_bid_idx,
            },
        );
        Self::sync_side_pool(
            window,
            &mut self.asks_pool,
            &book.asks,
            SideSyncContext {
                theme,
                flash,
                now_s,
                max_total,
                odds_unit,
                hovered_data_idx: hovered_ask_idx,
            },
        );
    }

    fn sync_side_pool(
        window: &mut Window,
        pool: &mut SidePoolDom,
        rows: &[GroupedBookRow],
        ctx: SideSyncContext<'_>,
    ) {
        let SideSyncContext {
            theme,
            flash,
            now_s,
            max_total,
            odds_unit,
            hovered_data_idx,
        } = ctx;
        let max_off = rows.len().saturating_sub(BOOK_ROW_POOL);
        if pool.scroll_offset > max_off {
            pool.scroll_offset = max_off;
        }
        let start = pool.scroll_offset;
        let slice = if start < rows.len() {
            &rows[start..(start + BOOK_ROW_POOL).min(rows.len())]
        } else {
            &[]
        };

        let bar_color = if pool.is_bid {
            theme.palette.market_up
        } else {
            theme.palette.market_down
        };
        let price_color = bar_color;

        for (i, dom) in pool.rows.iter_mut().enumerate() {
            if let Some(row) = slice.get(i) {
                if !dom.visible {
                    dom.visible = true;
                    let _ = window.set_layout_style(
                        dom.root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(BOOK_ROW_HEIGHT))
                            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                            .align_center()
                            .relative(),
                    );
                }
                let _ = window
                    .set_visual_style(dom.bar, VisualStyle::default().with_background(bar_color));
                let frac = (row.total / max_total).clamp(0.0, 1.0) as f32;
                let opacity = if pool.is_bid {
                    flash.bid_opacity(row.bucket_key, now_s)
                } else {
                    flash.ask_opacity(row.bucket_key, now_s)
                };
                window.set_motion_scalar(dom.bar, PropertyKind::ScaleX, frac);
                window.set_motion_scalar(dom.bar, PropertyKind::Opacity, opacity);
                window.set_text_color(dom.price_node, price_color);
                window.set_text_paint_only(dom.price_node, format_odds(row.price, odds_unit));
                window.set_text_paint_only(dom.size_node, format_compact_shares(row.size));
                window.set_text_paint_only(dom.total_node, format_compact_shares(row.total));
                let hl = hovered_data_idx.is_some_and(|h| start + i <= h);
                if hl != dom.highlighted {
                    dom.highlighted = hl;
                    let style = if hl {
                        VisualStyle::default().with_background(theme.palette.accent_soft)
                    } else {
                        VisualStyle::default()
                    };
                    let _ = window.set_visual_style(dom.root, style);
                }
            } else if dom.visible {
                dom.visible = false;
                dom.highlighted = false;
                let _ = window.set_layout_style(dom.root, LayoutStyle::default().display_none());
            }
        }

        let slot_rect = window
            .node_geometry(pool.slot)
            .map_or(LogicalRect::ZERO, |g| g.local_rect);
        let vp_len = slot_rect.size.height.0.max(BOOK_ROW_HEIGHT);
        let content_len = (rows.len() as f32) * BOOK_ROW_HEIGHT;
        let off_px = (pool.scroll_offset as f32) * BOOK_ROW_HEIGHT;
        pool.scrollbar.sync(window, vp_len, content_len, off_px);
    }

    pub fn update_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        book: &PredictionBookEngine,
        hovered: Option<(bool, usize)>,
        odds_unit: OddsDisplayUnit,
    ) -> Option<f64> {
        self.last_hovered_row = hovered;
        let hovered_bid_idx =
            hovered.and_then(|(b, idx)| b.then_some(self.bids_pool.scroll_offset + idx));
        let hovered_ask_idx =
            hovered.and_then(|(b, idx)| (!b).then_some(self.asks_pool.scroll_offset + idx));
        Self::sync_sweep_highlight(window, theme, &mut self.bids_pool, hovered_bid_idx);
        Self::sync_sweep_highlight(window, theme, &mut self.asks_pool, hovered_ask_idx);
        let Some((is_bid, pool_idx)) = hovered else {
            self.hover_card.hide(window, theme);
            return None;
        };
        let pool = if is_bid {
            &self.bids_pool
        } else {
            &self.asks_pool
        };
        let data_idx = pool.scroll_offset + pool_idx;
        let rows = if is_bid { &book.bids } else { &book.asks };
        let Some(row) = rows.get(data_idx) else {
            self.hover_card.hide(window, theme);
            return None;
        };

        let levels = if is_bid {
            &book.bid_levels_f64
        } else {
            &book.ask_levels_f64
        };
        let vwap_res = compute_vwap_slippage(levels, row.total);
        let anchor = pool.rows[pool_idx].root;
        window.set_text_paint_only(
            self.hc_title,
            SmolStr::from(format!(
                "{} {}",
                if is_bid {
                    lang.text("widget.prediction_market.book_bids")
                } else {
                    lang.text("widget.prediction_market.book_asks")
                },
                format_odds(row.price, odds_unit)
            )),
        );
        if let Some(res) = vwap_res {
            window.set_text_paint_only(
                self.hc_vwap,
                SmolStr::from(format!(
                    "{}: {}",
                    lang.text("widget.prediction_market.book_vwap"),
                    format_odds(res.vwap, odds_unit)
                )),
            );
            let slip_cents = (res.vwap - res.best_price).abs() * 100.0;
            window.set_text_paint_only(
                self.hc_slippage,
                SmolStr::from(format!(
                    "{}: {:.2}¢ ({:.2}%)",
                    lang.text("widget.prediction_market.book_slippage"),
                    slip_cents,
                    res.slippage_pct
                )),
            );
            window.set_text_paint_only(
                self.hc_notional,
                SmolStr::from(format!(
                    "{}: {} · {}",
                    lang.text("widget.prediction_market.book_total"),
                    format_compact_shares(res.filled_shares),
                    format_compact_usdc(res.total_notional)
                )),
            );
        }
        self.hover_card.show_anchored(window, anchor, theme);
        Some(row.price)
    }

    pub fn refresh_locale(&mut self, window: &mut Window, lang: &LanguageState) {
        let _ = self
            .retry_btn
            .set_label(window, lang.text("widget.prediction_market.book_retry"));
        window.set_text_paint_only(
            self.empty_node,
            lang.text("widget.prediction_market.book_no_book"),
        );
    }
}
