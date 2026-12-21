use std::{cell::RefCell, rc::Rc};

use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::MarketIndexAssetClass;
use smol_str::SmolStr;
use ui::{
    app::Window,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, LogicalRect, px},
    style::Cursor,
    text::shaper::TextAlign,
    theme::{MarketColorScheme, TextRole, Theme},
    tree::NodeId,
};

use crate::{
    config::{HeatmapSizing, MarketIndicesConfig},
    engine::{MarketIndicesEngine, QuotaStatus, UniverseId},
    format::{format_percent, format_price, format_signed_bps},
    model::{MarketIndexDirection, MarketIndexTopic},
    scene::{SceneScratch, compute_heatmap_layout_into, heatmap_tile_colors},
    view::common::{
        ActionQueue, ViewAction, bg_vis, bump_heatmap_layout_rebuild, bump_slot_update, col_g,
        configure_interactive_node, ls, mount_box_plain, mount_ellipsis, mount_tabular_text,
        rects_close, set_text_if_changed,
    },
};

const MAX_HEATMAP_TILES: usize = 256;
const HEATMAP_PAD_PX: f32 = 8.0;

struct HeatmapTileSlot {
    root: NodeId,
    code_label: NodeId,
    name_label: NodeId,
    val_label: NodeId,
    bound_topic: Rc<RefCell<Option<MarketIndexTopic>>>,
    visible: bool,
    last_rect: LogicalRect,
    last_topic: Option<MarketIndexTopic>,
    last_version: u64,
    last_bg: Option<ui::color::Color>,
    last_scheme: Option<MarketColorScheme>,
    last_selected: bool,
    last_code: SmolStr,
    last_name: SmolStr,
    last_val: SmolStr,
    show_name: bool,
    show_val: bool,
}

pub struct HeatmapViewDom {
    stage: NodeId,
    tiles: Vec<HeatmapTileSlot>,
    items_scratch: Vec<UniverseId>,
    last_bounds: LogicalRect,
    last_sizing: HeatmapSizing,
    last_projection_ver: u64,
    last_data_ver: u64,
    visible: bool,
}

impl HeatmapViewDom {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, _actions: ActionQueue) -> Self {
        let stage = mount_box_plain(ctx, parent, ls().display_none());
        Self {
            stage,
            tiles: Vec::new(),
            items_scratch: Vec::with_capacity(MAX_HEATMAP_TILES),
            last_bounds: LogicalRect::ZERO,
            last_sizing: HeatmapSizing::Equal,
            last_projection_ver: u64::MAX,
            last_data_ver: 0,
            visible: false,
        }
    }

    fn ensure_tile_capacity(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        needed: usize,
        actions: &ActionQueue,
    ) {
        let target = needed.min(MAX_HEATMAP_TILES);
        if self.tiles.len() >= target {
            return;
        }
        let mut ctx = UiContext::new(window, std::sync::Arc::new(theme.clone()));
        while self.tiles.len() < target {
            self.tiles.push(Self::mount_tile_slot(
                &mut ctx,
                self.stage,
                Rc::clone(actions),
            ));
        }
    }

    fn mount_tile_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        actions: ActionQueue,
    ) -> HeatmapTileSlot {
        let p = ctx.theme.palette;
        let r = ctx.theme.radius.base;
        let root = ctx.mount_box(
            parent,
            ls().display_none(),
            bg_vis(p.section_card, r).with_border(px(1.0), p.divider),
        );
        configure_interactive_node(
            ctx,
            root,
            accesskit::Role::Button,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);

        let code_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::ControlLabel,
            p.text_primary,
            TextAlign::Start,
            ls().width_percent(1.0).flex_shrink(0.0),
        );
        let name_label = mount_ellipsis(ctx, root, "", TextRole::Meta, p.text_secondary);
        let val_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Numeric,
            p.text_primary,
            TextAlign::Start,
            ls().width_percent(1.0).flex_shrink(0.0),
        );

        let bound_topic: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
        let bound_ref = Rc::clone(&bound_topic);
        ctx.window
            .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(topic) = bound_ref.borrow().clone() {
                        actions.borrow_mut().push(ViewAction::InspectTopic(topic));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Secondary,
                    position,
                    ..
                } => {
                    if let Some(topic) = bound_ref.borrow().clone() {
                        actions.borrow_mut().push(ViewAction::OpenContextMenu {
                            topic,
                            pos: position,
                        });
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerEnter { position }
                | RoutedEvent::PointerMove { position, .. } => {
                    if let Some(topic) = bound_ref.borrow().clone() {
                        actions.borrow_mut().push(ViewAction::HoverTargetChanged {
                            topic: Some(topic),
                            pos: position,
                        });
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    actions.borrow_mut().push(ViewAction::HoverTargetChanged {
                        topic: None,
                        pos: LogicalPoint::ZERO,
                    });
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });

        HeatmapTileSlot {
            root,
            code_label,
            name_label,
            val_label,
            bound_topic,
            visible: false,
            last_rect: LogicalRect::ZERO,
            last_topic: None,
            last_version: 0,
            last_bg: None,
            last_scheme: None,
            last_selected: false,
            last_code: SmolStr::new_static(""),
            last_name: SmolStr::new_static(""),
            last_val: SmolStr::new_static(""),
            show_name: true,
            show_val: true,
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let _ = window.set_layout_style(
            self.stage,
            if visible {
                ls().relative()
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0))
                    .overflow_hidden()
            } else {
                ls().display_none()
            },
        );
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        scratch: &mut SceneScratch,
        selected_topic: Option<&MarketIndexTopic>,
        actions: &ActionQueue,
        force_styles: bool,
    ) {
        if !self.visible {
            return;
        }
        let geom = window.node_geometry(self.stage).map(|g| g.world_rect);
        let stage_w = geom.map_or(680.0, |r| r.size.width.0).max(120.0);
        let stage_h = geom.map_or(420.0, |r| r.size.height.0).max(100.0);
        let bounds = LogicalRect::new(
            px(HEATMAP_PAD_PX),
            px(HEATMAP_PAD_PX),
            px((stage_w - HEATMAP_PAD_PX * 2.0).max(60.0)),
            px((stage_h - HEATMAP_PAD_PX * 2.0).max(60.0)),
        );

        self.items_scratch.clear();
        for row in engine.projected() {
            if let crate::engine::ProjectedRow::Item(id) = row {
                self.items_scratch.push(*id);
            }
        }
        let needed = self.items_scratch.len().min(MAX_HEATMAP_TILES);
        self.ensure_tile_capacity(window, theme, needed, actions);

        let data_ver: u64 = self
            .items_scratch
            .iter()
            .fold(0u64, |acc, &id| acc.wrapping_add(engine.item_version(id)));
        let weighted = config.heatmap_sizing == HeatmapSizing::VolatilityWeighted;
        let bounds_changed = !rects_close(bounds, self.last_bounds);
        let sizing_changed = self.last_sizing != config.heatmap_sizing;
        let proj_changed = self.last_projection_ver != engine.projection_version();
        let weights_changed = weighted && self.last_data_ver != data_ver;

        if bounds_changed || sizing_changed || proj_changed || weights_changed {
            self.last_bounds = bounds;
            self.last_sizing = config.heatmap_sizing;
            self.last_projection_ver = engine.projection_version();
            self.last_data_ver = data_ver;
            compute_heatmap_layout_into(
                engine,
                &self.items_scratch[..needed],
                bounds,
                weighted,
                scratch,
            );
            bump_heatmap_layout_rebuild();
        } else {
            self.last_data_ver = data_ver;
        }

        let p = theme.palette;
        let r = theme.radius.base;
        let sp = theme.spacing;
        let scheme = theme.config.market_scheme;
        let tile_count = scratch.heatmap_tiles.len().min(self.tiles.len());

        for (slot_idx, slot) in self.tiles.iter_mut().enumerate() {
            if slot_idx >= tile_count {
                if slot.visible {
                    slot.visible = false;
                    slot.last_rect = LogicalRect::ZERO;
                    slot.last_topic = None;
                    *slot.bound_topic.borrow_mut() = None;
                    let _ = window.set_layout_style(slot.root, ls().display_none());
                    window.set_pointer_transparent(slot.root, true);
                    window.set_a11y_hidden(slot.root, true);
                }
                continue;
            }
            let tile = scratch.heatmap_tiles[slot_idx];
            let id = tile.id;
            let topic = engine.topic(id);
            let ver = engine.item_version(id);
            let topic_changed = slot.last_topic.as_ref() != Some(topic);
            let version_changed = slot.last_version != ver;
            let scheme_changed = slot.last_scheme != Some(scheme);
            let is_selected = selected_topic == Some(topic);
            let is_overflow = engine.quota_status(id) == QuotaStatus::QuotaOverflow;
            let ac = engine.asset_class(id);
            let dec = engine.price_decimals(id);
            let quote = engine.quote(id);
            let dir = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(ac));

            let was_visible = slot.visible;
            if !slot.visible {
                slot.visible = true;
                window.set_pointer_transparent(slot.root, false);
                window.set_a11y_hidden(slot.root, false);
            }

            if !was_visible || !rects_close(slot.last_rect, tile.rect) {
                slot.last_rect = tile.rect;
                let tw = (tile.rect.size.width.0 - 2.0).max(8.0);
                let th = (tile.rect.size.height.0 - 2.0).max(8.0);
                let _ = window.set_layout_style(
                    slot.root,
                    col_g(sp.xxs.0)
                        .absolute()
                        .inset_xy(tile.rect.origin.x, tile.rect.origin.y)
                        .size(px(tw), px(th))
                        .padding(LogicalEdges::all(sp.xs))
                        .justify_center()
                        .overflow_hidden(),
                );
            }

            let show_name = tile.rect.size.width.0 >= 76.0 && tile.rect.size.height.0 >= 54.0;
            let show_val = tile.rect.size.width.0 >= 48.0 && tile.rect.size.height.0 >= 38.0;
            if slot.show_name != show_name {
                slot.show_name = show_name;
                let _ = window.set_layout_style(
                    slot.name_label,
                    if show_name {
                        ls().width_percent(1.0)
                    } else {
                        ls().display_none()
                    },
                );
            }
            if slot.show_val != show_val {
                slot.show_val = show_val;
                let _ = window.set_layout_style(
                    slot.val_label,
                    if show_val {
                        ls().width_percent(1.0).flex_shrink(0.0)
                    } else {
                        ls().display_none()
                    },
                );
            }

            if topic_changed {
                slot.last_topic = Some(topic.clone());
                *slot.bound_topic.borrow_mut() = Some(topic.clone());
            }

            let (bg, fg) = heatmap_tile_colors(tile.norm_move, dir, false, is_overflow, theme);
            if force_styles
                || topic_changed
                || version_changed
                || scheme_changed
                || slot.last_selected != is_selected
                || slot.last_bg != Some(bg)
            {
                slot.last_bg = Some(bg);
                slot.last_selected = is_selected;
                let border_col = if is_selected { p.accent } else { p.divider };
                let bw = if is_selected { 2.0 } else { 1.0 };
                let _ = window
                    .set_visual_style(slot.root, bg_vis(bg, r).with_border(px(bw), border_col));
                window.set_text_color(slot.code_label, fg);
                window.set_text_color(slot.val_label, fg);
                window.set_text_color(slot.name_label, p.text_secondary);
            }

            if force_styles || topic_changed || version_changed || scheme_changed {
                slot.last_version = ver;
                slot.last_scheme = Some(scheme);

                let code_txt = SmolStr::new(topic.code());
                let name_txt = SmolStr::new(engine.name(id).get(locale));
                let val_txt = if is_overflow {
                    tr.text("widget.market_indices.quota_overflow_badge")
                } else if let Some(q) = quote {
                    match ac {
                        MarketIndexAssetClass::BondYield => {
                            let bps = q.bond_yield_bps().unwrap_or(0.0);
                            format_signed_bps(bps)
                        }
                        _ => format_percent(q.change_percent()),
                    }
                } else {
                    format_price(0.0, ac, dec)
                };

                if set_text_if_changed(window, slot.code_label, &mut slot.last_code, code_txt) {
                    bump_slot_update();
                }
                if set_text_if_changed(
                    window,
                    slot.name_label,
                    &mut slot.last_name,
                    name_txt.clone(),
                ) {
                    window.set_a11y_label(slot.root, name_txt);
                }
                if set_text_if_changed(window, slot.val_label, &mut slot.last_val, val_txt) {
                    bump_slot_update();
                }
            }
        }
    }

    pub fn tile_slot_count(&self) -> usize {
        self.tiles.len()
    }

    pub fn visible_tile_count(&self) -> usize {
        self.tiles.iter().filter(|t| t.visible).count()
    }

    pub fn tile_rect(&self, idx: usize) -> Option<LogicalRect> {
        self.tiles.get(idx).map(|t| t.last_rect)
    }

    pub fn tile_topic(&self, idx: usize) -> Option<&MarketIndexTopic> {
        self.tiles.get(idx).and_then(|t| t.last_topic.as_ref())
    }

    pub fn tile_root(&self, idx: usize) -> Option<NodeId> {
        self.tiles.get(idx).map(|t| t.root)
    }
}
