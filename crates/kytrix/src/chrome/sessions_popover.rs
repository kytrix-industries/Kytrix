use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use config::schema::MAX_PINNED_MARKETS;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    calendar::{
        CompiledMarketCalendar, DayOverrideKind, MarketCalendarState, MarketEvalSnapshot,
        MarketGroup, MarketSessionKind, format_countdown_seconds, format_local_hhmm,
        market_name_i18n_key,
    },
    domains::{AsciiCode8, AsciiCode16, LocalizedLabel},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle},
        feedback::{Badge, BadgeHandle, BadgeTone},
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};

pub const SESSIONS_POPOVER_WIDTH: f32 = 420.0;
const STATUSBAR_INSET_X_PX: f32 = 4.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionsPopoverAction {
    TogglePin(SmolStr),
    RefreshCalendar,
}

pub struct SessionsPopoverInput<'a> {
    pub calendar_state: &'a MarketCalendarState,
    pub snapshots: &'a [MarketEvalSnapshot],
    pub utc_clock: &'a str,
    pub pinned_mics: &'a [SmolStr],
    pub pinned_gen: u64,
    pub eval_gen: u64,
    pub tr: &'a Translate,
    pub animate_enter: bool,
}

struct MarketRowNodes {
    row_node: NodeId,
    snap_idx: usize,
    mic: AsciiCode16,
    status_badge: BadgeHandle,
    override_slot: NodeId,
    override_badge: Option<BadgeHandle>,
    local_time_node: NodeId,
    countdown_node: NodeId,
    pin_btn: ButtonHandle,
    last_status: MarketSessionKind,
    last_local_hour: u8,
    last_local_minute: u8,
    last_tz_abbr: AsciiCode8,
    last_countdown_key: Option<(MarketSessionKind, u64)>,
    last_countdown_text: SmolStr,
    last_override_kind: Option<DayOverrideKind>,
    last_override_idx: Option<u16>,
    last_pinned: bool,
    last_pin_disabled: bool,
}

struct SessionsPopoverBody {
    theme: ThemeConfig,
    locale: Locale,
    calendar_gen: u64,
    last_viewport_h: i32,
    header_pin_count_badge: BadgeHandle,
    last_pinned_count: usize,
    last_pinned_gen: u64,
    last_eval_gen: u64,
    utc_node: NodeId,
    last_utc_clock: SmolStr,
    refresh_btn: ButtonHandle,
    last_syncing: bool,
    scroll_area: ScrollAreaHandle,
    rows: Vec<MarketRowNodes>,
    degraded_slot: NodeId,
    degraded_notice_node: NodeId,
    last_any_estimated: bool,
}

pub struct SessionsPopover {
    popover_handle: Option<PopoverHandle>,
    popover_gen: Rc<Cell<u64>>,
    body: Option<SessionsPopoverBody>,
    last_shell_theme: Option<ThemeConfig>,
    last_anchor_placement: Option<(NodeId, LogicalRect)>,
    actions: Rc<RefCell<Vec<SessionsPopoverAction>>>,
}

impl Default for SessionsPopover {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionsPopover {
    pub fn new() -> Self {
        Self {
            popover_handle: None,
            popover_gen: Rc::new(Cell::new(0)),
            body: None,
            last_shell_theme: None,
            last_anchor_placement: None,
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        self.popover_handle.map(|h| h.panel())
    }

    pub fn utc_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.utc_node)
    }

    pub fn scroll_viewport_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.scroll_area.viewport())
    }

    pub fn refresh_button_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.refresh_btn.root())
    }

    pub fn pin_button_node(&self, mic: &str) -> Option<NodeId> {
        self.body.as_ref().and_then(|b| {
            b.rows
                .iter()
                .find(|r| r.mic == mic)
                .map(|r| r.pin_btn.root())
        })
    }

    pub fn degraded_notice_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.last_any_estimated.then_some(b.degraded_notice_node))
    }

    pub fn pinned_count_badge_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.header_pin_count_badge.root())
    }

    pub fn market_row_node(&self, mic: &str) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.rows.iter().find(|r| r.mic == mic).map(|r| r.row_node))
    }

    pub fn dismiss(&mut self, window: &mut Window) -> bool {
        self.body = None;
        self.last_shell_theme = None;
        self.last_anchor_placement = None;
        if let Some(handle) = self.popover_handle.take() {
            self.popover_gen
                .set(self.popover_gen.get().wrapping_add(1).max(1));
            handle.dismiss(window);
            true
        } else {
            false
        }
    }

    pub fn drain_actions(&self) -> Vec<SessionsPopoverAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        open: bool,
        anchor: NodeId,
        input: SessionsPopoverInput<'_>,
        on_dismiss: impl FnMut() + 'static,
    ) -> bool {
        if !open {
            return self.dismiss(window);
        }

        let mut dirty = false;
        let shell_missing = self
            .popover_handle
            .is_none_or(|h| !window.is_alive(h.panel()));

        let card = if shell_missing {
            self.body = None;
            self.last_anchor_placement = None;
            if !window.is_alive(anchor) {
                return false;
            }
            if let Some(prev) = self.popover_handle.take() {
                self.popover_gen
                    .set(self.popover_gen.get().wrapping_add(1).max(1));
                prev.dismiss(window);
            }
            let my_gen = self.popover_gen.get().wrapping_add(1).max(1);
            self.popover_gen.set(my_gen);
            let gen_ref = Rc::clone(&self.popover_gen);
            let mut user_dismiss = on_dismiss;
            let anchor_rect = window.node_screen_rect(anchor);
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let handle = Popover::new()
                .side(PopupSide::Top)
                .align(PopupAlign::Start)
                .offset(4.0)
                .margin(STATUSBAR_INSET_X_PX)
                .width(px(SESSIONS_POPOVER_WIDTH))
                .padding(LogicalEdges::all(theme.spacing.md))
                .trap_focus(false)
                .animate_enter(input.animate_enter)
                .a11y_label(input.tr.text("shell.market_hours.title"))
                .open_anchored(
                    &mut ctx,
                    anchor,
                    |_, _| {},
                    Some(Box::new(move |_, _| {
                        if gen_ref.get() == my_gen {
                            user_dismiss();
                        }
                    })),
                );
            self.popover_handle = Some(handle);
            self.last_shell_theme = Some(theme.config);
            self.last_anchor_placement = Some((anchor, anchor_rect));
            dirty = true;
            handle.panel()
        } else {
            let handle = self.popover_handle.expect("alive popover");
            if window.is_alive(anchor) {
                let anchor_rect = window.node_screen_rect(anchor);
                if self.last_anchor_placement != Some((anchor, anchor_rect)) {
                    window.set_overlay_placement(
                        handle.id(),
                        Some(anchor),
                        Some(PopupPlacement {
                            anchor: anchor_rect,
                            side: PopupSide::Top,
                            align: PopupAlign::Start,
                            offset: 4.0,
                            margin: STATUSBAR_INSET_X_PX,
                        }),
                    );
                    self.last_anchor_placement = Some((anchor, anchor_rect));
                }
            }
            if self.last_shell_theme != Some(theme.config) {
                self.last_shell_theme = Some(theme.config);
                dirty = true;
            }
            handle.panel()
        };

        let viewport_h = window.viewport().height.0.round() as i32;
        let locale = input.tr.locale();
        let calendar_gen = input.calendar_state.generation;

        let need_full_rebuild = self.body.as_ref().is_none_or(|b| {
            b.theme != theme.config
                || b.locale != locale
                || b.calendar_gen != calendar_gen
                || !window.is_alive(b.scroll_area.viewport())
        });
        if need_full_rebuild {
            if let Some(prev) = &self.body
                && prev.locale != locale
            {
                window.set_a11y_label(card, input.tr.text("shell.market_hours.title"));
            }
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            ctx.clear_children(card);
            self.body = Some(mount_sessions_popover_body(
                &mut ctx,
                card,
                viewport_h,
                &input,
                &self.actions,
            ));
            return true;
        }

        let body = self.body.as_mut().expect("alive body");

        if input.eval_gen == body.last_eval_gen
            && input.pinned_gen == body.last_pinned_gen
            && input.calendar_state.syncing == body.last_syncing
            && viewport_h == body.last_viewport_h
        {
            if input.utc_clock != body.last_utc_clock {
                if input.utc_clock.len() == body.last_utc_clock.len() {
                    let _ = window.set_text_paint_only(body.utc_node, input.utc_clock);
                } else {
                    let _ = window.set_text(body.utc_node, input.utc_clock);
                }
                body.last_utc_clock = SmolStr::new(input.utc_clock);
                dirty = true;
            }
            return dirty;
        }

        if body.last_viewport_h != viewport_h {
            let max_body_h = (viewport_h as f32 - 140.0).max(220.0);
            let _ = window.set_layout_style(
                body.scroll_area.outer(),
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .max_size(px(SESSIONS_POPOVER_WIDTH), px(max_body_h))
                    .relative()
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                body.scroll_area.viewport(),
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_size(px(0.0), px(0.0))
                    .overflow_scroll()
                    .max_size(px(SESSIONS_POPOVER_WIDTH), px(max_body_h)),
            );
            body.last_viewport_h = viewport_h;
            dirty = true;
        }

        if input.utc_clock != body.last_utc_clock {
            if input.utc_clock.len() == body.last_utc_clock.len() {
                let _ = window.set_text_paint_only(body.utc_node, input.utc_clock);
            } else {
                let _ = window.set_text(body.utc_node, input.utc_clock);
            }
            body.last_utc_clock = SmolStr::new(input.utc_clock);
            dirty = true;
        }

        if input.calendar_state.syncing != body.last_syncing {
            body.refresh_btn
                .set_loading(window, input.calendar_state.syncing, theme);
            body.last_syncing = input.calendar_state.syncing;
            dirty = true;
        }

        let pin_limit_reached = input.pinned_mics.len() >= MAX_PINNED_MARKETS;
        let eval_changed = input.eval_gen != body.last_eval_gen;
        let pinned_changed = input.pinned_gen != body.last_pinned_gen;

        if pinned_changed || eval_changed {
            let pinned_count = input.pinned_mics.len();
            if pinned_count != body.last_pinned_count {
                body.header_pin_count_badge.set_content(
                    window,
                    format_smolstr!("{pinned_count}/{MAX_PINNED_MARKETS}"),
                    BadgeTone::Neutral,
                    theme,
                );
                body.last_pinned_count = pinned_count;
                dirty = true;
            }
        }

        if !eval_changed && pinned_changed {
            let mut tips = PinTips::default();
            for row in &mut body.rows {
                if patch_row_pin_button(
                    window,
                    theme,
                    row,
                    input.pinned_mics,
                    pin_limit_reached,
                    input.tr,
                    &mut tips,
                ) {
                    dirty = true;
                }
            }
            body.last_pinned_gen = input.pinned_gen;
        } else if eval_changed {
            let mut any_estimated = false;
            let mut tips = PinTips::default();

            let calendar = input.calendar_state.calendar.as_ref();
            for row in &mut body.rows {
                let Some(snap) = resolve_snapshot(input.snapshots, row.snap_idx, row.mic) else {
                    continue;
                };
                if snap.is_estimated {
                    any_estimated = true;
                }
                if patch_market_row(
                    window,
                    theme,
                    row,
                    snap,
                    calendar,
                    input.pinned_mics,
                    pin_limit_reached,
                    input.tr,
                    &mut tips,
                ) {
                    dirty = true;
                }
            }

            if any_estimated != body.last_any_estimated {
                let _ = window.set_layout_style(
                    body.degraded_slot,
                    if any_estimated {
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
                body.last_any_estimated = any_estimated;
                dirty = true;
            }

            body.last_eval_gen = input.eval_gen;
            body.last_pinned_gen = input.pinned_gen;
        }

        dirty
    }
}

fn resolve_snapshot(
    snapshots: &[MarketEvalSnapshot],
    idx: usize,
    mic: AsciiCode16,
) -> Option<&MarketEvalSnapshot> {
    if let Some(snap) = snapshots.get(idx)
        && snap.mic == mic
    {
        return Some(snap);
    }
    snapshots.iter().find(|s| s.mic == mic)
}

#[derive(Default)]
struct PinTips {
    unpin: Option<SmolStr>,
    pin_limit: Option<SmolStr>,
    pin: Option<SmolStr>,
}

impl PinTips {
    fn spec(&mut self, pinned: bool, pin_disabled: bool, tr: &Translate) -> (IconName, SmolStr) {
        if pinned {
            (
                IconName::PinFill,
                self.unpin
                    .get_or_insert_with(|| tr.text("shell.market_hours.unpin_tooltip"))
                    .clone(),
            )
        } else if pin_disabled {
            (
                IconName::Pin,
                self.pin_limit
                    .get_or_insert_with(|| tr.text("shell.market_hours.pin_limit_tooltip"))
                    .clone(),
            )
        } else {
            (
                IconName::Pin,
                self.pin
                    .get_or_insert_with(|| tr.text("shell.market_hours.pin_tooltip"))
                    .clone(),
            )
        }
    }
}

fn patch_row_pin_button(
    window: &mut Window,
    theme: &Arc<Theme>,
    row: &mut MarketRowNodes,
    pinned_mics: &[SmolStr],
    pin_limit_reached: bool,
    tr: &Translate,
    tips: &mut PinTips,
) -> bool {
    let pinned = pinned_mics.iter().any(|m| m.as_str() == row.mic.as_str());
    let pin_disabled = !pinned && pin_limit_reached;
    if pinned == row.last_pinned && pin_disabled == row.last_pin_disabled {
        return false;
    }
    let (icon, tip) = tips.spec(pinned, pin_disabled, tr);
    row.pin_btn.set_icon(window, icon, theme);
    row.pin_btn.set_active(window, pinned, theme);
    row.pin_btn.set_disabled(window, pin_disabled, theme);
    window.set_tooltip(row.pin_btn.root(), Some(tip.clone()));
    window.set_a11y_label(row.pin_btn.root(), tip);
    row.last_pinned = pinned;
    row.last_pin_disabled = pin_disabled;
    true
}

fn patch_market_row(
    window: &mut Window,
    theme: &Arc<Theme>,
    row: &mut MarketRowNodes,
    snap: &MarketEvalSnapshot,
    calendar: &CompiledMarketCalendar,
    pinned_mics: &[SmolStr],
    pin_limit_reached: bool,
    tr: &Translate,
    tips: &mut PinTips,
) -> bool {
    let mut mutated = false;

    if snap.status != row.last_status {
        row.status_badge.set_content(
            window,
            tr.text(snap.status.i18n_key()),
            session_badge_tone(snap.status),
            theme,
        );
        row.last_status = snap.status;
        mutated = true;
    }

    if snap.override_kind != row.last_override_kind || snap.override_idx != row.last_override_idx {
        let reason = snap
            .override_idx
            .and_then(|idx| calendar.override_reason(idx));
        match (snap.override_kind, &mut row.override_badge) {
            (Some(kind), Some(badge)) => {
                let label = format_override_badge_label(kind, reason, tr);
                badge.set_content(window, label, override_badge_tone(kind), theme);
            }
            (Some(kind), None) => {
                let _ = window.set_layout_style(
                    row.override_slot,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .flex_shrink(1.0)
                        .min_width(px(0.0)),
                );
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                let label = format_override_badge_label(kind, reason, tr);
                let badge = Badge::new(label)
                    .tone(override_badge_tone(kind))
                    .truncate(true)
                    .mount(&mut ctx, row.override_slot);
                row.override_badge = Some(badge);
            }
            (None, _) => {
                window.clear_children(row.override_slot);
                let _ = window
                    .set_layout_style(row.override_slot, LayoutStyle::default().display_none());
                row.override_badge = None;
            }
        }
        row.last_override_kind = snap.override_kind;
        row.last_override_idx = snap.override_idx;
        mutated = true;
    }

    if snap.local_hour != row.last_local_hour
        || snap.local_minute != row.last_local_minute
        || snap.tz_abbr != row.last_tz_abbr
    {
        let _ = window.set_text(row.local_time_node, format_local_time_tz(snap));
        row.last_local_hour = snap.local_hour;
        row.last_local_minute = snap.local_minute;
        row.last_tz_abbr = snap.tz_abbr;
        mutated = true;
    }

    let next_cd_key = countdown_key(snap);
    if next_cd_key != row.last_countdown_key {
        let next_cd_text = format_row_countdown(snap, tr);
        if next_cd_text != row.last_countdown_text {
            let was_empty = row.last_countdown_text.is_empty();
            let is_empty = next_cd_text.is_empty();
            if was_empty != is_empty {
                let _ = window.set_layout_style(
                    row.countdown_node,
                    if is_empty {
                        LayoutStyle::default().display_none()
                    } else {
                        LayoutStyle::default().flex_shrink(0.0)
                    },
                );
            }
            if !is_empty {
                let _ = window.set_text(row.countdown_node, next_cd_text.clone());
            }
            row.last_countdown_text = next_cd_text;
            mutated = true;
        }
        row.last_countdown_key = next_cd_key;
    }

    if patch_row_pin_button(window, theme, row, pinned_mics, pin_limit_reached, tr, tips) {
        mutated = true;
    }

    mutated
}

fn mount_sessions_popover_body(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    viewport_h: i32,
    input: &SessionsPopoverInput<'_>,
    actions: &Rc<RefCell<Vec<SessionsPopoverAction>>>,
) -> SessionsPopoverBody {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;
    let tr = input.tr;

    let header = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let header_left = ctx.mount_box(
        header,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    let title_style = theme
        .text_style(TextRole::SectionTitle, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        header_left,
        tr.text("shell.market_hours.title"),
        title_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );
    let pinned_count = input.pinned_mics.len();
    let header_pin_count_badge = Badge::new(format_smolstr!("{pinned_count}/{MAX_PINNED_MARKETS}"))
        .leading_icon(IconName::Pin)
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .mount(ctx, header_left);

    let header_right = ctx.mount_box(
        header,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let utc_style = theme
        .text_style(TextRole::NumericCompact, p.text_secondary)
        .with_wrap(TextWrap::NoWrap);
    let utc_node = ctx.mount_text_styled(
        header_right,
        SmolStr::new(input.utc_clock),
        utc_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    let q_refresh = Rc::clone(actions);
    let refresh_tip = tr.text("shell.market_hours.refresh_tooltip");
    let refresh_btn = Button::icon(IconName::Refresh, refresh_tip.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .loading(input.calendar_state.syncing)
        .tooltip(refresh_tip)
        .mount_with(ctx, header_right, move || {
            q_refresh
                .borrow_mut()
                .push(SessionsPopoverAction::RefreshCalendar);
        });

    Separator::horizontal().mount(ctx, card);

    let max_body_h = (viewport_h as f32 - 140.0).max(220.0);
    let scroll_area = ScrollArea::new()
        .layout(
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .max_size(px(SESSIONS_POPOVER_WIDTH), px(max_body_h)),
        )
        .mount(ctx, card);
    let scroll_vp = scroll_area.viewport();

    let body = ctx.mount_box(
        scroll_vp,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.sm),
        VisualStyle::default(),
    );

    let pin_limit_reached = input.pinned_mics.len() >= MAX_PINNED_MARKETS;
    let mut rows = Vec::with_capacity(input.snapshots.len());
    let mut any_estimated = false;

    for group in MarketGroup::ALL {
        let mut group_indices = Vec::new();
        for (idx, snap) in input.snapshots.iter().enumerate() {
            if snap.group == group {
                group_indices.push(idx);
            }
        }
        if group_indices.is_empty() {
            continue;
        }

        let group_card = ctx.mount_surface(
            body,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let group_style = theme
            .text_style(TextRole::Meta, p.text_muted)
            .with_wrap(TextWrap::NoWrap);
        ctx.mount_text_styled(
            group_card,
            tr.text(group.i18n_key()),
            group_style,
            LayoutStyle::default(),
        );

        for snap_idx in group_indices {
            let snap = &input.snapshots[snap_idx];
            if snap.is_estimated {
                any_estimated = true;
            }
            rows.push(mount_market_row(
                ctx,
                group_card,
                snap_idx,
                snap,
                input.calendar_state.calendar.as_ref(),
                input.pinned_mics,
                pin_limit_reached,
                tr,
                actions,
            ));
        }
    }

    let degraded_slot = ctx.mount_box(
        card,
        if any_estimated {
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
        } else {
            LayoutStyle::default().display_none()
        },
        VisualStyle::default(),
    );
    let degraded_style = theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::Word);
    let degraded_notice_node = ctx.mount_text_styled(
        degraded_slot,
        tr.text("shell.market_hours.degraded_notice"),
        degraded_style,
        LayoutStyle::default().width_percent(1.0),
    );

    SessionsPopoverBody {
        theme: theme.config,
        locale: tr.locale(),
        calendar_gen: input.calendar_state.generation,
        last_viewport_h: viewport_h,
        header_pin_count_badge,
        last_pinned_count: pinned_count,
        last_pinned_gen: input.pinned_gen,
        last_eval_gen: input.eval_gen,
        utc_node,
        last_utc_clock: SmolStr::new(input.utc_clock),
        refresh_btn,
        last_syncing: input.calendar_state.syncing,
        scroll_area,
        rows,
        degraded_slot,
        degraded_notice_node,
        last_any_estimated: any_estimated,
    }
}

fn mount_market_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    snap_idx: usize,
    snap: &MarketEvalSnapshot,
    calendar: &CompiledMarketCalendar,
    pinned_mics: &[SmolStr],
    pin_limit_reached: bool,
    tr: &Translate,
    actions: &Rc<RefCell<Vec<SessionsPopoverAction>>>,
) -> MarketRowNodes {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;

    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xxs),
        VisualStyle::default(),
    );

    let top = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_height(ControlSize::Xs.height())
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let top_left = ctx.mount_box(
        top,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );

    Badge::new(SmolStr::new(snap.mic.as_str()))
        .tone(BadgeTone::Neutral)
        .mono(true)
        .mount(ctx, top_left);

    if let Some(name_key) = market_name_i18n_key(snap.mic.as_str()) {
        let name_style = theme
            .text_style(TextRole::ControlLabel, p.text_primary)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        ctx.mount_text_styled(
            top_left,
            tr.text(name_key),
            name_style,
            LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
        );
    }

    let top_right = ctx.mount_box(
        top,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let status_badge = Badge::new(tr.text(snap.status.i18n_key()))
        .tone(session_badge_tone(snap.status))
        .mount(ctx, top_right);

    let pinned = pinned_mics.iter().any(|m| m.as_str() == snap.mic.as_str());
    let pin_disabled = !pinned && pin_limit_reached;
    let (pin_icon, pin_tip) = pin_button_spec(pinned, pin_disabled, tr);
    let q_pin = Rc::clone(actions);
    let mic_for_cb = SmolStr::new(snap.mic.as_str());
    let pin_btn = Button::icon(pin_icon, pin_tip.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .active(pinned)
        .disabled(pin_disabled)
        .tooltip(pin_tip)
        .mount_with(ctx, top_right, move || {
            q_pin
                .borrow_mut()
                .push(SessionsPopoverAction::TogglePin(mic_for_cb.clone()));
        });

    let bottom = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );

    let bottom_left = ctx.mount_box(
        bottom,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );

    let local_time_style = theme
        .text_style(TextRole::NumericCompact, p.text_secondary)
        .with_wrap(TextWrap::NoWrap);
    let local_time_node = ctx.mount_text_styled(
        bottom_left,
        format_local_time_tz(snap),
        local_time_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    let (override_slot, override_badge) = if let Some(kind) = snap.override_kind {
        let slot = ctx.mount_box(
            bottom_left,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let reason = snap
            .override_idx
            .and_then(|idx| calendar.override_reason(idx));
        let label = format_override_badge_label(kind, reason, tr);
        let badge = Badge::new(label)
            .tone(override_badge_tone(kind))
            .truncate(true)
            .mount(ctx, slot);
        (slot, Some(badge))
    } else {
        let slot = ctx.mount_box(
            bottom_left,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        (slot, None)
    };

    let countdown_key_val = countdown_key(snap);
    let countdown_text = format_row_countdown(snap, tr);
    let countdown_empty = countdown_text.is_empty();
    let countdown_style = theme
        .text_style(TextRole::NumericCompact, p.text_muted)
        .with_wrap(TextWrap::NoWrap);
    let countdown_node = ctx.mount_text_styled(
        bottom,
        countdown_text.clone(),
        countdown_style,
        if countdown_empty {
            LayoutStyle::default().display_none()
        } else {
            LayoutStyle::default().flex_shrink(0.0)
        },
    );

    MarketRowNodes {
        row_node: row,
        snap_idx,
        mic: snap.mic,
        status_badge,
        override_slot,
        override_badge,
        local_time_node,
        countdown_node,
        pin_btn,
        last_status: snap.status,
        last_local_hour: snap.local_hour,
        last_local_minute: snap.local_minute,
        last_tz_abbr: snap.tz_abbr,
        last_countdown_key: countdown_key_val,
        last_countdown_text: countdown_text,
        last_override_kind: snap.override_kind,
        last_override_idx: snap.override_idx,
        last_pinned: pinned,
        last_pin_disabled: pin_disabled,
    }
}

fn pin_button_spec(pinned: bool, pin_disabled: bool, tr: &Translate) -> (IconName, SmolStr) {
    if pinned {
        (
            IconName::PinFill,
            tr.text("shell.market_hours.unpin_tooltip"),
        )
    } else if pin_disabled {
        (
            IconName::Pin,
            tr.text("shell.market_hours.pin_limit_tooltip"),
        )
    } else {
        (IconName::Pin, tr.text("shell.market_hours.pin_tooltip"))
    }
}

fn format_local_time_tz(snap: &MarketEvalSnapshot) -> SmolStr {
    let hhmm = format_local_hhmm(snap.local_hour, snap.local_minute);
    format_smolstr!("{hhmm} {}", snap.tz_abbr)
}

fn countdown_key(snap: &MarketEvalSnapshot) -> Option<(MarketSessionKind, u64)> {
    let next_status = snap.next_status?;
    let secs = snap.seconds_until_next?;
    Some((next_status, secs / 60))
}

fn format_row_countdown(snap: &MarketEvalSnapshot, tr: &Translate) -> SmolStr {
    let (Some(next_status), Some(secs)) = (snap.next_status, snap.seconds_until_next) else {
        return SmolStr::default();
    };
    let time_str = format_countdown_seconds(secs);
    tr.format(next_status.next_i18n_key(), &[("time", &time_str)])
}

pub fn session_status_color(status: MarketSessionKind, theme: &Theme) -> Color {
    let p = theme.palette;
    match status {
        MarketSessionKind::Open => p.success,
        MarketSessionKind::Pre | MarketSessionKind::Post | MarketSessionKind::Overnight => p.info,
        MarketSessionKind::Lunch => p.warning,
        MarketSessionKind::Closed => p.text_muted,
    }
}

const fn session_badge_tone(status: MarketSessionKind) -> BadgeTone {
    match status {
        MarketSessionKind::Open => BadgeTone::Success,
        MarketSessionKind::Pre | MarketSessionKind::Post | MarketSessionKind::Overnight => {
            BadgeTone::Info
        }
        MarketSessionKind::Lunch => BadgeTone::Warning,
        MarketSessionKind::Closed => BadgeTone::Neutral,
    }
}

const fn override_badge_tone(kind: DayOverrideKind) -> BadgeTone {
    match kind {
        DayOverrideKind::Holiday | DayOverrideKind::EarlyClose => BadgeTone::Warning,
        DayOverrideKind::SpecialHours => BadgeTone::Info,
        DayOverrideKind::AdHocHalt => BadgeTone::Danger,
    }
}

pub(crate) fn format_override_badge_label(
    kind: DayOverrideKind,
    reason: Option<&LocalizedLabel>,
    tr: &Translate,
) -> SmolStr {
    let kind_label = tr.text(kind.i18n_key());
    let is_zh = tr.locale() == Locale::ZhCn;
    let Some(raw_reason) = reason
        .map(|r| r.pick(is_zh).trim())
        .filter(|s| !s.is_empty())
    else {
        return kind_label;
    };
    if contains_ignore_case(raw_reason, kind_label.as_str()) {
        SmolStr::new(raw_reason)
    } else {
        format_smolstr!("{kind_label} · {raw_reason}")
    }
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let n = needle.as_bytes();
    if n.is_empty() {
        return false;
    }
    if needle.is_ascii() {
        haystack
            .as_bytes()
            .windows(n.len())
            .any(|w| w.eq_ignore_ascii_case(n))
    } else {
        haystack.contains(needle)
    }
}
