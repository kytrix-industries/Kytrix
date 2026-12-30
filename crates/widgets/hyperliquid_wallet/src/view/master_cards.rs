use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use ahash::AHashMap;
use data_core::address::EvmAddress;
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        card_grid::{
            CardGridCardSlot, CardGridConfig, CardGridDragConfig, CardGridDragEvent,
            CardGridDragIndicator, CardGridHandle, CardGridHeaderSlot, CardGridInputRow,
            CardGridSyncCallbacks, CardGridSyncMeta, CardGridSyncParams,
        },
        icon::{Icon, IconName},
        row_flash::RowFlashHandle,
        surface::EmptyState,
        table::action_cells::{IconActionCell, IconActionCellHandle},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalRect, LogicalSize, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{IconSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    address_book::{AddressBookDocument, BundleId, ReorderPlacement},
    engine::{MasterCategory, MasterProjection, MasterRowRef, WalletEngine},
    flash::{SlotFlashAction, apply_row_flash_action},
    format::{
        format_compact_usd, format_leverage, format_pct, format_short_address,
        format_signed_compact_usd,
    },
    model::{DetailTarget, RowKey, WalletStreamStatus},
    view::{
        actions::{ActionSink, MasterCardKey, ViewAction, bump_counter, push_action},
        badge_sync::{META_BADGE_W_PX, StreamBadge, WalletMetaBadges, resolve_account_meta_badges},
    },
    viewport::{MASTER_CARD_GAP_PX, solve_master_grid_columns},
};

pub const MASTER_CARD_HEIGHT_PX: f32 = 128.0;
pub const MASTER_CAT_HEADER_HEIGHT_PX: f32 = 26.0;

const PAD_PX: f32 = 8.0;
const HEADER_GAP_PX: f32 = 6.0;
const DRAG_THRESHOLD_PX: f32 = 5.0;
const DRAG_INDICATOR_W_PX: f32 = 2.0;
const OVERSCAN_ROWS: usize = 1;

struct CardActionCtx {
    dragging_flag: Rc<Cell<bool>>,
    bundle_ids: Rc<RefCell<AHashMap<RowKey, BundleId>>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl CardActionCtx {
    fn resolve_target(&self, key: MasterCardKey) -> Option<DetailTarget> {
        match key {
            MasterCardKey::Wallet(address) => Some(DetailTarget::Wallet { address }),
            MasterCardKey::Bundle(rk) => self
                .bundle_ids
                .borrow()
                .get(&rk)
                .cloned()
                .map(DetailTarget::Bundle),
        }
    }
}

struct MasterCardHeaderSlot {
    root: NodeId,
    chevron: NodeId,
    title_lbl: RetainedTextHandle,
    count_lbl: RetainedTextHandle,
    bound_cat: Rc<Cell<Option<MasterCategory>>>,
    last_collapsed: Option<bool>,
    last_title: SmolStr,
    last_count: usize,
}

impl CardGridHeaderSlot for MasterCardHeaderSlot {
    fn root(&self) -> NodeId {
        self.root
    }

    fn apply_width(&mut self, window: &mut Window, width_px: f32) {
        let _ = window.set_layout_style(self.root, header_slot_layout(width_px));
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.bound_cat.set(None);
    }
}

struct MasterCardSlot {
    root: NodeId,
    flash: RowFlashHandle,
    drag_handle: NodeId,
    drag_icon: NodeId,
    color_dot: NodeId,
    name_lbl: RetainedTextHandle,
    stream_badge: StreamBadge,
    pin_action: IconActionCellHandle,
    meta_badges: WalletMetaBadges,
    subtitle_lbl: RetainedTextHandle,
    equity_lbl: RetainedTextHandle,
    upnl_lbl: RetainedTextHandle,
    margin_lbl: RetainedTextHandle,
    positions_lbl: RetainedTextHandle,
    carry_lbl: RetainedTextHandle,
    footer_left_lbl: RetainedTextHandle,
    lev_lbl: RetainedTextHandle,
    bound_key: Rc<Cell<Option<MasterCardKey>>>,
    last_bound_key: Option<MasterCardKey>,
    last_data_rev: u64,
    drag_handle_visible: bool,
    last_dot_color: Option<Color>,
    last_pinned: Option<bool>,
    last_pin_locale: Option<Locale>,
    last_sub_offset_x: f32,
    last_a11y_label: SmolStr,
}

impl CardGridCardSlot for MasterCardSlot {
    fn root(&self) -> NodeId {
        self.root
    }

    fn drag_handle(&self) -> Option<NodeId> {
        Some(self.drag_handle)
    }

    fn apply_width(&mut self, window: &mut Window, width_px: f32) {
        let _ = window.set_layout_style(self.root, card_slot_layout(width_px));
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.bound_key.set(None);
        self.last_bound_key = None;
        self.flash.reset(window, 0.0);
    }
}

#[derive(Clone, Copy, Debug)]
struct ActiveCardDrag {
    source: MasterCardKey,
    band_id: usize,
    source_vis_pos: usize,
    target_vis_pos: usize,
}

pub struct MasterCardsSyncInput<'a> {
    pub book: &'a AddressBookDocument,
    pub engine: &'a mut WalletEngine,
    pub projection: &'a MasterProjection,
    pub proj_rev: u64,
    pub data_rev: u64,
    pub can_reorder_manual: bool,
    pub stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    pub now_ms: i64,
    pub now_s: f64,
    pub reduce_motion: bool,
    pub scroll_y: f32,
    pub stage_size: LogicalSize,
    pub lang: &'a LanguageState,
}

pub struct MasterCardsView {
    grid: CardGridHandle<MasterCategory, MasterCardKey, MasterCardHeaderSlot, MasterCardSlot>,
    action_ctx: Rc<RefCell<CardActionCtx>>,
    empty_wrap: NodeId,
    empty_title_node: NodeId,
    empty_visible: bool,
    last_empty_text: SmolStr,
    input_rows_scratch: Vec<CardGridInputRow<MasterCategory, MasterCardKey>>,
    header_meta_scratch: Vec<(MasterCategory, usize, bool)>,
    visible_items_scratch: Vec<(MasterCardKey, DetailTarget, usize)>,
    bands: [Range<usize>; 4],
    wallet_idx_map: AHashMap<EvmAddress, usize>,
    bundle_idx_map: AHashMap<RowKey, usize>,
    visible_flash_keys: Vec<Option<RowKey>>,
    prev_flash_keys: Vec<Option<RowKey>>,
    flash_actions_scratch: Vec<SlotFlashAction>,
    active_drag: Option<ActiveCardDrag>,
    last_synced_proj_rev: u64,
    visible: bool,
}

impl MasterCardsView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let dragging_flag = Rc::new(Cell::new(false));
        let bundle_ids = Rc::new(RefCell::new(AHashMap::new()));
        let action_ctx = Rc::new(RefCell::new(CardActionCtx {
            dragging_flag: Rc::clone(&dragging_flag),
            bundle_ids: Rc::clone(&bundle_ids),
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
        }));

        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();
        let a_rs = Rc::clone(actions);
        let d_rs = dispatcher.clone();
        let a_dg = Rc::clone(actions);
        let d_dg = dispatcher.clone();
        let df_dg = Rc::clone(&dragging_flag);
        let ctx_ck = Rc::clone(&action_ctx);

        let cfg = CardGridConfig {
            a11y_label: lang.text("widget.hyperliquid_wallet.overview.section_wallets"),
            padding_px: PAD_PX,
            card_gap_px: MASTER_CARD_GAP_PX,
            header_gap_px: HEADER_GAP_PX,
            card_height_px: MASTER_CARD_HEIGHT_PX,
            header_height_px: MASTER_CAT_HEADER_HEIGHT_PX,
            overscan_rows: OVERSCAN_ROWS,
            column_solver: solve_master_grid_columns,
            drag: Some(CardGridDragConfig {
                body_threshold_px: DRAG_THRESHOLD_PX,
                handle_threshold_px: 0.0,
                indicator_width_px: DRAG_INDICATOR_W_PX,
                on_event: Rc::new(move |ev| {
                    match ev {
                        CardGridDragEvent::Started { .. } => {
                            df_dg.set(true);
                            push_action(
                                &a_dg,
                                &d_dg,
                                ViewAction::MasterHoverChange {
                                    target: None,
                                    point: None,
                                },
                            );
                        }
                        CardGridDragEvent::Committed { .. }
                        | CardGridDragEvent::Cancelled { .. } => {
                            df_dg.set(false);
                        }
                        CardGridDragEvent::Moved { .. } => {}
                    }
                    push_action(&a_dg, &d_dg, ViewAction::MasterCardDrag(ev));
                }),
                on_click: Some(Rc::new(move |key| {
                    let guard = ctx_ck.borrow();
                    if let Some(target) = guard.resolve_target(key) {
                        push_action(
                            &guard.actions,
                            &guard.dispatcher,
                            ViewAction::OpenDetail(target),
                        );
                    }
                })),
            }),
            on_scroll: Some(Rc::new(move |off| {
                push_action(&a_sc, &d_sc, ViewAction::MasterScrollTo(off));
            })),
            on_viewport_resized: Some(Rc::new(move || {
                push_action(&a_rs, &d_rs, ViewAction::MasterCardsViewportResized);
            })),
        };

        let grid = CardGridHandle::mount(ctx, parent, cfg);
        let empty_wrap = ctx.mount_box(
            grid.viewport(),
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let empty_title = lang.text("widget.hyperliquid_wallet.overview.empty_search");
        let empty_root = EmptyState::new(empty_title.clone())
            .icon(Some(IconName::Search))
            .mount(ctx, empty_wrap);
        let empty_title_node = ctx
            .window
            .children(empty_root)
            .into_iter()
            .last()
            .expect("empty state title node");

        Self {
            grid,
            action_ctx,
            empty_wrap,
            empty_title_node,
            empty_visible: false,
            last_empty_text: empty_title,
            input_rows_scratch: Vec::with_capacity(96),
            header_meta_scratch: Vec::with_capacity(4),
            visible_items_scratch: Vec::with_capacity(96),
            bands: [0..0, 0..0, 0..0, 0..0],
            wallet_idx_map: AHashMap::with_capacity(64),
            bundle_idx_map: AHashMap::with_capacity(32),
            visible_flash_keys: Vec::with_capacity(32),
            prev_flash_keys: Vec::with_capacity(32),
            flash_actions_scratch: Vec::with_capacity(32),
            active_drag: None,
            last_synced_proj_rev: u64::MAX,
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.grid.root()
    }

    pub const fn viewport(&self) -> NodeId {
        self.grid.viewport()
    }

    pub const fn drag_indicator_node(&self) -> NodeId {
        self.grid.drag_indicator_node()
    }

    pub fn mounted_card_slots(&self) -> usize {
        self.grid.mounted_card_slots()
    }

    pub fn scroll_y(&self) -> f32 {
        self.grid.scroll_y()
    }

    pub fn max_scroll_y(&self) -> f32 {
        self.grid.max_scroll_px()
    }

    pub fn item_rect(&self, visible_pos: usize) -> Option<LogicalRect> {
        self.grid.item_rect(visible_pos)
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        self.visible = visible;
        self.grid.set_visible_paint_only(window, visible);
        if !visible {
            self.cancel_drag(window);
        }
    }

    pub fn attach_escape_handler(&self, window: &mut Window, body_root: NodeId) {
        self.grid.attach_escape_handler(window, body_root);
    }

    pub fn cancel_drag(&mut self, window: &mut Window) {
        self.active_drag = None;
        self.action_ctx.borrow().dragging_flag.set(false);
        self.grid.cancel_drag(window);
        self.grid.sync_drag_indicator(window, None);
    }

    pub fn handle_drag_event(
        &mut self,
        window: &mut Window,
        ev: CardGridDragEvent<MasterCardKey>,
    ) -> Option<(DetailTarget, DetailTarget, ReorderPlacement)> {
        match ev {
            CardGridDragEvent::Started {
                source,
                pointer_pos,
            } => {
                let (vis_pos, band_id) = self
                    .visible_items_scratch
                    .iter()
                    .enumerate()
                    .find(|(_, (k, _, _))| *k == source)
                    .map(|(idx, (_, _, b))| (idx, *b))?;
                let band_range = self.bands.get(band_id).cloned().unwrap_or(0..0);
                let scroll_px = self.grid.scroll_y();
                let target_vis_pos = self
                    .grid
                    .target_vis_pos_from_point(window, band_range.clone(), scroll_px, pointer_pos)
                    .unwrap_or(vis_pos);
                self.active_drag = Some(ActiveCardDrag {
                    source,
                    band_id,
                    source_vis_pos: vis_pos,
                    target_vis_pos,
                });
                self.grid.sync_drag_indicator(
                    window,
                    Some(CardGridDragIndicator {
                        source,
                        band_range,
                        source_vis_pos: vis_pos,
                        target_vis_pos,
                        scroll_px,
                    }),
                );
                None
            }
            CardGridDragEvent::Moved { pointer_pos, .. } => {
                let mut drag = self.active_drag?;
                let band_range = self.bands.get(drag.band_id).cloned().unwrap_or(0..0);
                let scroll_px = self.grid.scroll_y();
                if let Some(tgt) = self.grid.target_vis_pos_from_point(
                    window,
                    band_range.clone(),
                    scroll_px,
                    pointer_pos,
                ) {
                    drag.target_vis_pos = tgt;
                    self.active_drag = Some(drag);
                    self.grid.sync_drag_indicator(
                        window,
                        Some(CardGridDragIndicator {
                            source: drag.source,
                            band_range,
                            source_vis_pos: drag.source_vis_pos,
                            target_vis_pos: drag.target_vis_pos,
                            scroll_px,
                        }),
                    );
                }
                None
            }
            CardGridDragEvent::Committed { pointer_pos, .. } => {
                let drag = self.active_drag.take()?;
                let band_range = self.bands.get(drag.band_id).cloned().unwrap_or(0..0);
                let scroll_px = self.grid.scroll_y();
                let final_tgt = self
                    .grid
                    .target_vis_pos_from_point(window, band_range, scroll_px, pointer_pos)
                    .unwrap_or(drag.target_vis_pos);
                self.grid.sync_drag_indicator(window, None);
                if final_tgt == drag.source_vis_pos {
                    return None;
                }
                let src_target = self
                    .visible_items_scratch
                    .get(drag.source_vis_pos)?
                    .1
                    .clone();
                let anc_target = self.visible_items_scratch.get(final_tgt)?.1.clone();
                let placement = if final_tgt > drag.source_vis_pos {
                    ReorderPlacement::After
                } else {
                    ReorderPlacement::Before
                };
                Some((src_target, anc_target, placement))
            }
            CardGridDragEvent::Cancelled { .. } => {
                self.active_drag = None;
                self.grid.sync_drag_indicator(window, None);
                None
            }
        }
    }

    pub fn sync(&mut self, ctx: &mut UiContext<'_>, input: MasterCardsSyncInput<'_>) {
        if !self.visible {
            return;
        }

        if self.last_synced_proj_rev != input.proj_rev {
            self.last_synced_proj_rev = input.proj_rev;
            self.input_rows_scratch.clear();
            self.header_meta_scratch.clear();
            self.visible_items_scratch.clear();
            self.wallet_idx_map.clear();
            self.bundle_idx_map.clear();
            let mut band_starts = [usize::MAX; 4];
            let mut band_ends = [0usize; 4];

            {
                let act_ref = self.action_ctx.borrow();
                let mut bmap = act_ref.bundle_ids.borrow_mut();
                bmap.clear();

                for &rref in &input.projection.rows {
                    match rref {
                        MasterRowRef::SectionHeader {
                            category,
                            count,
                            collapsed,
                        } => {
                            self.input_rows_scratch
                                .push(CardGridInputRow::Header { key: category });
                            self.header_meta_scratch.push((category, count, collapsed));
                        }
                        MasterRowRef::Bundle { bundle_idx, pinned } => {
                            let Some(bundle) = input.book.bundles.get(bundle_idx) else {
                                continue;
                            };
                            let rk = RowKey::bundle(bundle.id.as_str());
                            bmap.insert(rk, bundle.id.clone());
                            self.bundle_idx_map.insert(rk, bundle_idx);
                            let key = MasterCardKey::Bundle(rk);
                            let band_id = if pinned { 0usize } else { 1usize };
                            let vis_pos = self.visible_items_scratch.len();
                            if band_starts[band_id] == usize::MAX {
                                band_starts[band_id] = vis_pos;
                            }
                            band_ends[band_id] = vis_pos + 1;
                            self.visible_items_scratch.push((
                                key,
                                DetailTarget::Bundle(bundle.id.clone()),
                                band_id,
                            ));
                            self.input_rows_scratch.push(CardGridInputRow::Item {
                                key,
                                band_id,
                                visible_pos: vis_pos,
                            });
                        }
                        MasterRowRef::Wallet {
                            wallet_idx, pinned, ..
                        } => {
                            let Some(entry) = input.book.wallets.get(wallet_idx) else {
                                continue;
                            };
                            self.wallet_idx_map.insert(entry.address, wallet_idx);
                            let key = MasterCardKey::Wallet(entry.address);
                            let band_id = if pinned { 2usize } else { 3usize };
                            let vis_pos = self.visible_items_scratch.len();
                            if band_starts[band_id] == usize::MAX {
                                band_starts[band_id] = vis_pos;
                            }
                            band_ends[band_id] = vis_pos + 1;
                            self.visible_items_scratch.push((
                                key,
                                DetailTarget::Wallet {
                                    address: entry.address,
                                },
                                band_id,
                            ));
                            self.input_rows_scratch.push(CardGridInputRow::Item {
                                key,
                                band_id,
                                visible_pos: vis_pos,
                            });
                        }
                        MasterRowRef::SubAccount { .. } => {}
                    }
                }
            }

            for b in 0..4 {
                self.bands[b] = if band_starts[b] == usize::MAX {
                    0..0
                } else {
                    band_starts[b]..band_ends[b]
                };
            }

            let is_empty = self.input_rows_scratch.is_empty();
            if is_empty {
                let msg = input
                    .lang
                    .text("widget.hyperliquid_wallet.overview.empty_search");
                if !self.empty_visible || self.last_empty_text != msg {
                    self.empty_visible = true;
                    self.last_empty_text = msg.clone();
                    ctx.set_text(self.empty_title_node, msg);
                    ctx.set_layout_style(
                        self.empty_wrap,
                        LayoutStyle::default()
                            .column()
                            .absolute()
                            .inset_all(px(0.0))
                            .align_center()
                            .justify_center(),
                    );
                }
            } else if self.empty_visible {
                self.empty_visible = false;
                ctx.set_layout_style(self.empty_wrap, LayoutStyle::default().display_none());
            }
        }

        let visible_item_count = self.visible_items_scratch.len();
        let action_ctx = Rc::clone(&self.action_ctx);
        let header_meta = &self.header_meta_scratch;
        let bands = &self.bands;
        let wallet_idx_map = &self.wallet_idx_map;
        let bundle_idx_map = &self.bundle_idx_map;
        let engine_ro: &WalletEngine = &*input.engine;

        self.grid.sync(
            ctx,
            CardGridSyncParams {
                input_rows: &self.input_rows_scratch,
                visible_item_count,
                scroll_px: input.scroll_y,
                fallback_stage_size: input.stage_size,
                force_layout_rebuild: false,
            },
            CardGridSyncCallbacks {
                mount_header: |c: &mut UiContext<'_>, parent: NodeId, width: f32| {
                    mount_header_slot(c, parent, width, &action_ctx)
                },
                mount_card: |c: &mut UiContext<'_>, parent: NodeId, card_w: f32, _card_h: f32| {
                    mount_card_slot(c, parent, card_w, &action_ctx)
                },
                bind_header: |win: &mut Window,
                              theme: &Theme,
                              &cat: &MasterCategory,
                              slot: &mut MasterCardHeaderSlot,
                              _reused: bool| {
                    if let Some(&(_, count, collapsed)) =
                        header_meta.iter().find(|&&(c, _, _)| c == cat)
                    {
                        sync_header_slot(win, theme, slot, input.lang, cat, count, collapsed);
                    }
                },
                bind_card: |win: &mut Window,
                            theme: &Theme,
                            meta: CardGridSyncMeta<MasterCardKey>,
                            slot: &mut MasterCardSlot| {
                    let can_drag = input.can_reorder_manual
                        && bands
                            .get(meta.band_id)
                            .is_some_and(|r| r.end.saturating_sub(r.start) >= 2);
                    sync_card_slot(
                        win,
                        theme,
                        slot,
                        CardBindArgs {
                            book: input.book,
                            engine: engine_ro,
                            wallet_idx_map,
                            bundle_idx_map,
                            stream_lookup: input.stream_lookup,
                            now_ms: input.now_ms,
                            lang: input.lang,
                            key: meta.key,
                            data_rev: input.data_rev,
                            can_drag,
                        },
                    );
                    can_drag
                },
            },
        );

        let total_slots = self.grid.mounted_card_slots();
        self.visible_flash_keys.clear();
        self.visible_flash_keys.resize(total_slots, None);
        if self.prev_flash_keys.len() < total_slots {
            self.prev_flash_keys.resize(total_slots, None);
        }
        self.grid.for_each_active_card_slot(|slot_idx, _, key| {
            let rk = match key {
                MasterCardKey::Bundle(rk) => rk,
                MasterCardKey::Wallet(addr) => RowKey::wallet(addr),
            };
            if let Some(cell) = self.visible_flash_keys.get_mut(slot_idx) {
                *cell = Some(rk);
            }
        });
        input.engine.flash_mut().reconcile_slots(
            &self.visible_flash_keys,
            &self.prev_flash_keys,
            input.now_s,
            input.reduce_motion,
            &mut self.flash_actions_scratch,
        );
        let flash_actions = &self.flash_actions_scratch;
        let theme_ref = &ctx.theme;
        let win_ref = &mut *ctx.window;
        self.grid
            .for_each_card_slot_mut(|slot_idx, slot, active, _| {
                if active {
                    let act = flash_actions
                        .get(slot_idx)
                        .copied()
                        .unwrap_or(SlotFlashAction::EnsureOff);
                    apply_row_flash_action(win_ref, &mut slot.flash, theme_ref, act);
                }
            });
        self.prev_flash_keys.clear();
        self.prev_flash_keys
            .extend_from_slice(&self.visible_flash_keys);
    }

    pub fn on_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        self.grid.sync_theme(ctx.window, &ctx.theme);
        let p = ctx.theme.palette;
        let theme = &ctx.theme;
        let win = &mut *ctx.window;
        self.grid.for_each_header_slot_mut(|hdr, _| {
            win.set_state_style(hdr.root, header_state_style(theme));
            hdr.title_lbl.sync_theme(win, theme, p.text_secondary);
            hdr.count_lbl.sync_theme(win, theme, p.text_muted);
            hdr.last_collapsed = None;
            hdr.last_title = SmolStr::default();
            hdr.last_count = usize::MAX;
        });
        self.grid.for_each_card_slot_mut(|_, card, _, _| {
            win.set_state_style(card.root, card_state_style(theme));
            Icon::new(IconName::DotsSixVertical)
                .icon_size(IconSize::Xs)
                .color(p.text_muted)
                .update_node(win, card.drag_icon, p.text_muted);
            card.name_lbl.sync_theme(win, theme, p.text_primary);
            card.stream_badge.sync_theme(win, theme);
            card.pin_action.sync_theme(win, theme);
            card.meta_badges.sync_theme(win, theme);
            card.subtitle_lbl.sync_theme(win, theme, p.text_muted);
            card.equity_lbl.sync_theme(win, theme, p.text_primary);
            card.upnl_lbl.sync_theme(win, theme, p.text_secondary);
            card.margin_lbl.sync_theme(win, theme, p.text_secondary);
            card.positions_lbl.sync_theme(win, theme, p.text_secondary);
            card.carry_lbl.sync_theme(win, theme, p.text_muted);
            card.footer_left_lbl.sync_theme(win, theme, p.text_muted);
            card.lev_lbl.sync_theme(win, theme, p.text_dim);
            card.last_bound_key = None;
            card.last_dot_color = None;
            card.last_pinned = None;
            card.last_pin_locale = None;
        });
        let msg = lang.text("widget.hyperliquid_wallet.overview.empty_search");
        self.last_empty_text = msg.clone();
        ctx.set_text(self.empty_title_node, msg);
    }
}

fn mount_header_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    width_px: f32,
    action_ctx: &Rc<RefCell<CardActionCtx>>,
) -> MasterCardHeaderSlot {
    let p = ctx.theme.palette;
    let root = ctx.mount_box(
        parent,
        header_slot_layout(width_px),
        VisualStyle::default().with_radius(ctx.theme.radius.base),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.window
        .set_state_style(root, header_state_style(&ctx.theme));

    let chevron = Icon::new(IconName::ChevronDown)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, root);
    ctx.window.set_pointer_transparent(chevron, true);

    let title_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::SectionTitle,
        p.text_secondary,
    )
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Ellipsis)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    )
    .mount(ctx, root, "");

    let count_lbl = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
        .tabular(true)
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().width(px(40.0)).flex_shrink(0.0))
        .mount(ctx, root, "");

    let bound_cat: Rc<Cell<Option<MasterCategory>>> = Rc::new(Cell::new(None));
    let bc = Rc::clone(&bound_cat);
    let act = Rc::clone(action_ctx);
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            }
        ) && let Some(cat) = bc.get()
        {
            let g = act.borrow();
            push_action(
                &g.actions,
                &g.dispatcher,
                ViewAction::ToggleMasterCategoryCollapsed(cat),
            );
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    MasterCardHeaderSlot {
        root,
        chevron,
        title_lbl,
        count_lbl,
        bound_cat,
        last_collapsed: None,
        last_title: SmolStr::default(),
        last_count: usize::MAX,
    }
}

fn sync_header_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut MasterCardHeaderSlot,
    lang: &LanguageState,
    category: MasterCategory,
    count: usize,
    collapsed: bool,
) {
    let p = theme.palette;
    slot.bound_cat.set(Some(category));

    if slot.last_collapsed != Some(collapsed) {
        slot.last_collapsed = Some(collapsed);
        let icon = if collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        Icon::new(icon)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(window, slot.chevron, p.text_muted);
        window.set_a11y_expanded(slot.root, Some(!collapsed));
    }

    let title = lang.text(match category {
        MasterCategory::Bundles => "widget.hyperliquid_wallet.overview.section_bundles",
        MasterCategory::Wallets => "widget.hyperliquid_wallet.overview.section_wallets",
    });

    if slot.last_title != title || slot.last_count != count {
        slot.last_title = title.clone();
        slot.last_count = count;
        slot.title_lbl.set_text(window, title.as_str());
        let cnt = format_smolstr!("({count})");
        slot.count_lbl.set_text(window, cnt.as_str());
        window.set_a11y_label(slot.root, format_smolstr!("{title} ({count})"));
    }
}

fn mount_card_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    card_w: f32,
    action_ctx: &Rc<RefCell<CardActionCtx>>,
) -> MasterCardSlot {
    bump_counter(|c| c.master_cards_rebuilds += 1);
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let root = ctx.mount_surface(parent, SurfaceRole::SectionCard, card_slot_layout(card_w));
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.window
        .set_state_style(root, card_state_style(&ctx.theme));

    let flash = RowFlashHandle::mount_overlay(ctx, root, Color::TRANSPARENT);

    let row1 = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(20.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row1, true);

    let r1_left = ctx.mount_box(
        row1,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(r1_left, true);

    let drag_handle = ctx.mount_box(
        r1_left,
        LayoutStyle::default()
            .row()
            .size(px(14.0), px(18.0))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.set_local_layer(drag_handle, LocalLayer::Overlay);
    ctx.set_cursor(drag_handle, Cursor::Grab);
    ctx.set_a11y_hidden(drag_handle, true);
    let drag_icon = Icon::new(IconName::DotsSixVertical)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, drag_handle);
    ctx.window.set_pointer_transparent(drag_icon, true);

    let color_dot = ctx.mount_box(
        r1_left,
        LayoutStyle::default()
            .size(px(6.0), px(6.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.accent)
            .with_radius(ctx.theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(color_dot, true);
    ctx.set_a11y_hidden(color_dot, true);

    let name_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::ControlLabel,
        p.text_primary,
    )
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Ellipsis)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    )
    .mount(ctx, r1_left, "");

    let r1_right = ctx.mount_box(
        row1,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(r1_right, true);

    let stream_badge = StreamBadge::mount(ctx, r1_right);

    let bound_key: Rc<Cell<Option<MasterCardKey>>> = Rc::new(Cell::new(None));
    let bk_pin = Rc::clone(&bound_key);
    let act_pin = Rc::clone(action_ctx);
    let pin_action = IconActionCell::new(IconName::Pin, "Pin")
        .icon_size(IconSize::Xs)
        .size(px(20.0))
        .mount_with(ctx, r1_right, move || {
            let Some(key) = bk_pin.get() else {
                return;
            };
            let g = act_pin.borrow();
            match key {
                MasterCardKey::Wallet(addr) => {
                    push_action(&g.actions, &g.dispatcher, ViewAction::TogglePinWallet(addr));
                }
                MasterCardKey::Bundle(rk) => {
                    if let Some(bid) = g.bundle_ids.borrow().get(&rk).cloned() {
                        push_action(&g.actions, &g.dispatcher, ViewAction::TogglePinBundle(bid));
                    }
                }
            }
        });

    let row2 = ctx.mount_box(
        root,
        LayoutStyle::default()
            .relative()
            .row()
            .width_percent(1.0)
            .height(px(16.0))
            .align_center()
            .overflow_hidden()
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row2, true);

    let meta_host = ctx.mount_box(
        row2,
        LayoutStyle::default()
            .row()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .height(px(16.0))
            .align_center(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(meta_host, true);
    let meta_badges = WalletMetaBadges::mount(ctx, meta_host);

    let subtitle_lbl = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(16.0)),
        )
        .mount(ctx, row2, "");

    let row3 = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(26.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row3, true);

    let equity_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::Numeric,
        p.text_primary,
    )
    .tabular(true)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    )
    .mount(ctx, row3, "—");

    let upnl_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::Numeric,
        p.text_secondary,
    )
    .tabular(true)
    .align(TextAlign::End)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().width(px(88.0)).flex_shrink(0.0))
    .mount(ctx, row3, "—");

    let row4 = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(18.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row4, true);

    let margin_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::NumericCompact,
        p.text_secondary,
    )
    .tabular(true)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)))
    .mount(ctx, row4, "—");

    let positions_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::NumericCompact,
        p.text_secondary,
    )
    .tabular(true)
    .align(TextAlign::Center)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().width(px(54.0)).flex_shrink(0.0))
    .mount(ctx, row4, "0");

    let carry_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::NumericCompact,
        p.text_muted,
    )
    .tabular(true)
    .align(TextAlign::End)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().width(px(72.0)).flex_shrink(0.0))
    .mount(ctx, row4, "—");

    let row5 = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(16.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row5, true);

    let footer_left_lbl =
        RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .tabular(true)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0)),
            )
            .mount(ctx, row5, "");

    let lev_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::NumericCompact,
        p.text_dim,
    )
    .tabular(true)
    .align(TextAlign::End)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().width(px(48.0)).flex_shrink(0.0))
    .mount(ctx, row5, "");

    let bk_ev = Rc::clone(&bound_key);
    let act_ev = Rc::clone(action_ctx);
    ctx.window
        .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerEnter { position } => {
                let g = act_ev.borrow();
                if !g.dragging_flag.get()
                    && let Some(key) = bk_ev.get()
                    && let Some(target) = g.resolve_target(key)
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::MasterHoverChange {
                            target: Some(target),
                            point: Some(position),
                        },
                    );
                }
                Propagation::Continue
            }
            RoutedEvent::PointerMove { position, .. } => {
                let g = act_ev.borrow();
                if !g.dragging_flag.get()
                    && let Some(key) = bk_ev.get()
                    && let Some(target) = g.resolve_target(key)
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::MasterHoverMove {
                            target,
                            point: position,
                        },
                    );
                }
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                let g = act_ev.borrow();
                if !g.dragging_flag.get() {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::MasterHoverChange {
                            target: None,
                            point: None,
                        },
                    );
                }
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } => {
                let g = act_ev.borrow();
                if let Some(key) = bk_ev.get()
                    && let Some(target) = g.resolve_target(key)
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::OpenContextMenu {
                            target,
                            pos: position,
                        },
                    );
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            } => {
                let g = act_ev.borrow();
                if let Some(key) = bk_ev.get()
                    && let Some(target) = g.resolve_target(key)
                {
                    push_action(&g.actions, &g.dispatcher, ViewAction::OpenDetail(target));
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            _ => Propagation::Continue,
        });

    MasterCardSlot {
        root,
        flash,
        drag_handle,
        drag_icon,
        color_dot,
        name_lbl,
        stream_badge,
        pin_action,
        meta_badges,
        subtitle_lbl,
        equity_lbl,
        upnl_lbl,
        margin_lbl,
        positions_lbl,
        carry_lbl,
        footer_left_lbl,
        lev_lbl,
        bound_key,
        last_bound_key: None,
        last_data_rev: 0,
        drag_handle_visible: true,
        last_dot_color: None,
        last_pinned: None,
        last_pin_locale: None,
        last_sub_offset_x: 0.0,
        last_a11y_label: SmolStr::default(),
    }
}

struct CardBindArgs<'a> {
    book: &'a AddressBookDocument,
    engine: &'a WalletEngine,
    wallet_idx_map: &'a AHashMap<EvmAddress, usize>,
    bundle_idx_map: &'a AHashMap<RowKey, usize>,
    stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    now_ms: i64,
    lang: &'a LanguageState,
    key: MasterCardKey,
    data_rev: u64,
    can_drag: bool,
}

fn sync_card_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut MasterCardSlot,
    args: CardBindArgs<'_>,
) {
    let p = theme.palette;
    let tr = args.lang.translate();
    let locale = args.lang.current();
    slot.bound_key.set(Some(args.key));

    if slot.drag_handle_visible != args.can_drag {
        slot.drag_handle_visible = args.can_drag;
        window.set_pointer_transparent(slot.drag_handle, !args.can_drag);
        let _ = window
            .set_node_opacity_paint_only(slot.drag_handle, if args.can_drag { 1.0 } else { 0.0 });
    }

    if slot.last_bound_key == Some(args.key) && slot.last_data_rev == args.data_rev {
        return;
    }
    slot.last_bound_key = Some(args.key);
    slot.last_data_rev = args.data_rev;

    match args.key {
        MasterCardKey::Bundle(rk) => {
            let Some(&b_idx) = args.bundle_idx_map.get(&rk) else {
                return;
            };
            let Some(bundle) = args.book.bundles.get(b_idx) else {
                return;
            };
            let dot_col = p.follow_groups[(bundle.color_slot as usize) % p.follow_groups.len()].dot;
            if slot.last_dot_color != Some(dot_col) {
                slot.last_dot_color = Some(dot_col);
                let _ = window.set_visual_style(
                    slot.color_dot,
                    VisualStyle::default()
                        .with_background(dot_col)
                        .with_radius(theme.radius.pill),
                );
            }
            slot.name_lbl.set_text(window, bundle.name.as_str());
            slot.stream_badge.set_visible(window, false);
            sync_card_pin(window, theme, slot, bundle.pinned, locale, tr);
            slot.meta_badges.hide(window, theme, tr);
            set_subtitle_offset(window, slot, 0);

            let member_n = bundle.members.len();
            let sub_txt = if member_n == 1 {
                tr.format(
                    "widget.hyperliquid_wallet.overview.wallets_count_one",
                    &[("count", &member_n)],
                )
            } else {
                tr.format(
                    "widget.hyperliquid_wallet.overview.wallets_count",
                    &[("count", &member_n)],
                )
            };
            slot.subtitle_lbl.set_text(window, sub_txt.as_str());

            let agg = args.engine.bundle_aggregate(&bundle.id).unwrap_or_default();
            let eq_txt = format_compact_usd(agg.total_equity);
            let upnl_txt = format_signed_compact_usd(agg.total_upnl);
            let upnl_col = signed_color(agg.total_upnl, theme, p.text_secondary);
            let margin_txt = format_pct(agg.margin_usage_pct);
            let margin_col = margin_risk_color(agg.margin_usage_pct, theme);
            let pos_txt = format_smolstr!("{} pos", agg.position_count);
            let carry_txt = format_signed_compact_usd(agg.carry_24h_usd);
            let carry_col = signed_color(agg.carry_24h_usd, theme, p.text_muted);
            let lev_txt = format_leverage(agg.eff_leverage);

            slot.equity_lbl
                .set_text_and_color(window, eq_txt.as_str(), p.text_primary);
            slot.upnl_lbl
                .set_text_and_color(window, upnl_txt.as_str(), upnl_col);
            slot.margin_lbl
                .set_text_and_color(window, margin_txt.as_str(), margin_col);
            slot.positions_lbl
                .set_text_and_color(window, pos_txt.as_str(), p.text_secondary);
            slot.carry_lbl
                .set_text_and_color(window, carry_txt.as_str(), carry_col);
            slot.footer_left_lbl.set_text(window, "");
            slot.lev_lbl.set_text(window, lev_txt.as_str());

            if slot.last_a11y_label != bundle.name {
                slot.last_a11y_label = bundle.name.clone();
                window.set_a11y_label(slot.root, bundle.name.clone());
            }
        }
        MasterCardKey::Wallet(addr) => {
            let Some(&w_idx) = args.wallet_idx_map.get(&addr) else {
                return;
            };
            let Some(entry) = args.book.wallets.get(w_idx) else {
                return;
            };
            let dot_col = p.follow_groups[(entry.color_slot as usize) % p.follow_groups.len()].dot;
            if slot.last_dot_color != Some(dot_col) {
                slot.last_dot_color = Some(dot_col);
                let _ = window.set_visual_style(
                    slot.color_dot,
                    VisualStyle::default()
                        .with_background(dot_col)
                        .with_radius(theme.radius.pill),
                );
            }
            let name = entry.display_name();
            slot.name_lbl.set_text(window, name.as_str());
            let stream = (args.stream_lookup)(addr);
            slot.stream_badge
                .sync(window, theme, &stream, args.now_ms, tr);
            sync_card_pin(window, theme, slot, entry.pinned, locale, tr);

            let st_opt = args.engine.state(addr);
            let (b0, b1) = resolve_account_meta_badges(st_opt, false);
            let badge_cnt = usize::from(b0.is_some()) + usize::from(b1.is_some());
            slot.meta_badges.sync(window, theme, st_opt, false, tr);
            set_subtitle_offset(window, slot, badge_cnt);

            let short_addr = format_short_address(addr);
            slot.subtitle_lbl.set_text(window, short_addr.as_str());

            let m = args.engine.account_metrics(addr).unwrap_or_default();
            let eq_txt = format_compact_usd(m.total_equity);
            let upnl_txt = format_signed_compact_usd(m.total_upnl);
            let upnl_col = signed_color(m.total_upnl, theme, p.text_secondary);
            let margin_txt = format_pct(m.margin_usage_pct);
            let margin_col = margin_risk_color(m.margin_usage_pct, theme);
            let pos_txt = format_smolstr!("{} pos", m.position_count);
            let carry_txt = format_signed_compact_usd(m.carry_24h_usd);
            let carry_col = signed_color(m.carry_24h_usd, theme, p.text_muted);
            let lev_txt = format_leverage(m.eff_leverage);

            slot.equity_lbl
                .set_text_and_color(window, eq_txt.as_str(), p.text_primary);
            slot.upnl_lbl
                .set_text_and_color(window, upnl_txt.as_str(), upnl_col);
            slot.margin_lbl
                .set_text_and_color(window, margin_txt.as_str(), margin_col);
            slot.positions_lbl
                .set_text_and_color(window, pos_txt.as_str(), p.text_secondary);
            slot.carry_lbl
                .set_text_and_color(window, carry_txt.as_str(), carry_col);

            let sub_count = st_opt.map_or(0, |st| st.sub_accounts.len());
            if sub_count > 0 {
                let sub_txt = if sub_count == 1 {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.sub_accounts_count_one",
                        &[("count", &sub_count)],
                    )
                } else {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.sub_accounts_count",
                        &[("count", &sub_count)],
                    )
                };
                slot.footer_left_lbl.set_text(window, sub_txt.as_str());
            } else {
                slot.footer_left_lbl.set_text(window, "");
            }
            slot.lev_lbl.set_text(window, lev_txt.as_str());

            if slot.last_a11y_label != name {
                slot.last_a11y_label = name.clone();
                window.set_a11y_label(slot.root, name);
            }
        }
    }
}

fn sync_card_pin(
    window: &mut Window,
    theme: &Theme,
    slot: &mut MasterCardSlot,
    pinned: bool,
    locale: Locale,
    tr: &i18n::translate::Translate,
) {
    if slot.last_pinned == Some(pinned) && slot.last_pin_locale == Some(locale) {
        return;
    }
    slot.last_pinned = Some(pinned);
    slot.last_pin_locale = Some(locale);
    let p = theme.palette;
    let icon = if pinned {
        IconName::PinFill
    } else {
        IconName::Pin
    };
    slot.pin_action.set_icon(window, icon, theme);
    slot.pin_action.set_active(window, pinned, theme);
    let custom = (!pinned).then(|| p.text_dim.with_opacity(0.35));
    slot.pin_action.set_color(window, custom, theme);
    let tip = tr.text(if pinned {
        "widget.hyperliquid_wallet.context.unpin_wallet"
    } else {
        "widget.hyperliquid_wallet.context.pin_wallet"
    });
    window.set_tooltip(slot.pin_action.root(), Some(tip.clone()));
    window.set_a11y_label(slot.pin_action.root(), tip);
}

fn set_subtitle_offset(window: &mut Window, slot: &mut MasterCardSlot, badge_count: usize) {
    let gap = 4.0f32;
    let target_x = match badge_count {
        0 => 0.0,
        1 => META_BADGE_W_PX + gap,
        _ => (META_BADGE_W_PX + gap) * 2.0,
    };
    if (slot.last_sub_offset_x - target_x).abs() > 0.05 {
        slot.last_sub_offset_x = target_x;
        window.set_motion_scalar(slot.subtitle_lbl.node(), PropertyKind::TranslateX, target_x);
    }
}

fn header_slot_layout(width_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .size(px(width_px), px(MASTER_CAT_HEADER_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn card_slot_layout(width_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .size(px(width_px), px(MASTER_CARD_HEIGHT_PX))
        .padding(LogicalEdges::all(px(PAD_PX)))
        .gap(px(0.0), px(4.0))
        .overflow_hidden()
}

fn header_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn card_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(p.section_card))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn signed_color(val: f64, theme: &Theme, neutral: Color) -> Color {
    if val > 0.0 {
        theme.palette.market_up
    } else if val < 0.0 {
        theme.palette.market_down
    } else {
        neutral
    }
}

fn margin_risk_color(pct: f64, theme: &Theme) -> Color {
    if !pct.is_finite() {
        theme.palette.text_muted
    } else if pct >= 80.0 {
        theme.palette.danger
    } else if pct >= 50.0 {
        theme.palette.warning
    } else {
        theme.palette.text_secondary
    }
}
