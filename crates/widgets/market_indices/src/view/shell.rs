use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{locale::Locale, t, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::Window,
    chart::{BarInstance, ChartContent},
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        feedback::{AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{HoverCard, PersistentHoverCardHandle, Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        select::{Select, SelectHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f32, px},
    style::{Cursor, InheritValue, InheritedPatch, VisualStyle},
    text::shaper::TextAlign,
    theme::{ControlSize, MarketColorScheme, TextRole, Theme},
    tree::NodeId,
};
use widget::{header::mount_split_header, services::LanguageState};

use crate::{
    config::{
        CompareAxis, HeatmapSizing, MAX_COMPARE_SERIES, MarketIndicesConfig, MarketIndicesView,
    },
    engine::{DirectionFilter, MarketIndicesEngine, QuotaStatus, StatusFilter},
    flash::IndexFlashTracker,
    format::{
        format_amplitude, format_clock_hhmmss, format_countdown_hms, format_open_gap,
        format_percent, format_price, format_range_position, format_session_badge,
        format_signed_change,
    },
    model::{MarketIndexDirection, MarketIndexTopic, MarketIndicesCatalog},
    scene::SceneScratch,
    view::{
        common::{
            ActionQueue, HOVER_DEBOUNCE_S, INSPECTOR_DOCK_BREAKPOINT_PX, ToolbarWidthTier,
            ViewAction, bg_vis, bump_hover_card_rebuild, bump_toolbar_rebuild, col_g, col_w,
            configure_interactive_node, direction_text_color, ls, mount_box_plain, mount_ellipsis,
            mount_tabular_text, mount_text_role, row_c, row_w, session_badge_tone,
            set_text_if_changed,
        },
        compare_view::CompareViewDom,
        grid_view::GridViewDom,
        heatmap_view::HeatmapViewDom,
        inspector::InspectorDom,
        selector::SelectorModalDom,
        table_view::TableViewDom,
    },
};

const HOVER_CARD_W: f32 = 256.0;

struct HoverCardContentDom {
    handle: PersistentHoverCardHandle,
    name_label: NodeId,
    code_badge: BadgeHandle,
    session_badge: BadgeHandle,
    countdown_label: NodeId,
    price_label: NodeId,
    change_label: NodeId,
    open_key: NodeId,
    open_val: NodeId,
    prev_key: NodeId,
    prev_val: NodeId,
    gap_key: NodeId,
    gap_val: NodeId,
    hilo_key: NodeId,
    hilo_val: NodeId,
    amp_key: NodeId,
    amp_val: NodeId,
    range_key: NodeId,
    range_val: NodeId,
    updated_key: NodeId,
    updated_val: NodeId,
    last_topic: Option<MarketIndexTopic>,
    last_version: u64,
    last_scheme: Option<MarketColorScheme>,
    last_locale: Option<Locale>,
    last_name: SmolStr,
    last_code: SmolStr,
    last_sess: SmolStr,
    last_cd: SmolStr,
    last_price: SmolStr,
    last_change: SmolStr,
    last_open: SmolStr,
    last_prev: SmolStr,
    last_gap: SmolStr,
    last_hilo: SmolStr,
    last_amp: SmolStr,
    last_range: SmolStr,
    last_updated: SmolStr,
}

#[derive(Clone, Debug)]
struct PendingHover {
    topic: MarketIndexTopic,
    pos: LogicalPoint,
    entered_at_s: f64,
}

pub struct MarketIndicesViewDom {
    actions: ActionQueue,
    body_root: NodeId,
    header_tabs: TabBarHandle,
    add_btn: ButtonHandle,
    inspector_toggle_btn: ButtonHandle,
    toolbar_root: NodeId,
    search_input: SearchInputHandle,
    category_select: SelectHandle,
    status_select: SelectHandle,
    direction_select: SelectHandle,
    group_btn: ButtonHandle,
    collapse_btn: ButtonHandle,
    reset_filter_btn: ButtonHandle,
    heatmap_sizing_seg: SegmentedControlHandle,
    compare_axis_seg: SegmentedControlHandle,
    overflow_btn: ButtonHandle,
    overflow_popover: Option<PopoverHandle>,
    overflow_filter_requested: Rc<std::cell::Cell<bool>>,
    quota_bar: NodeId,
    quota_banner: AlertBannerHandle,
    quota_trim_btn: ButtonHandle,
    quota_adjust_btn: ButtonHandle,
    quota_visible: bool,
    empty_host: NodeId,
    empty_title: NodeId,
    empty_body: NodeId,
    empty_featured_btn: ButtonHandle,
    empty_choose_btn: ButtonHandle,
    empty_reset_btn: ButtonHandle,
    empty_visible: bool,
    grid: GridViewDom,
    table: TableViewDom,
    heatmap: HeatmapViewDom,
    compare: CompareViewDom,
    inspector: InspectorDom,
    selector: SelectorModalDom,
    up_count_lbl: NodeId,
    flat_count_lbl: NodeId,
    down_count_lbl: NodeId,
    ratio_chart: NodeId,
    last_ratio: f32,
    open_markets_lbl: NodeId,
    gainer_box: NodeId,
    gainer_lbl: NodeId,
    gainer_visible: bool,
    loser_box: NodeId,
    loser_lbl: NodeId,
    loser_visible: bool,
    gainer_topic: Rc<RefCell<Option<MarketIndexTopic>>>,
    loser_topic: Rc<RefCell<Option<MarketIndexTopic>>>,
    quota_footer_lbl: NodeId,
    compare_footer_lbl: NodeId,
    updated_footer_lbl: NodeId,
    hover_card: HoverCardContentDom,
    pending_hover: Option<PendingHover>,
    last_shown_hover: Option<(MarketIndexTopic, u64, i32, i32)>,
    context_menu: Option<MenuHandle>,
    toolbar_tier: ToolbarWidthTier,
    last_body_w: f32,
    last_view: MarketIndicesView,
    last_toolbar_view: Option<MarketIndicesView>,
    last_heatmap_sizing: Option<HeatmapSizing>,
    last_compare_axis: Option<CompareAxis>,
    last_inspector_open: Option<bool>,
    last_catalog_rev: Option<u64>,
    last_locale: Option<i18n::locale::Locale>,
    last_group_by_cat: bool,
    last_all_collapsed: bool,
    last_filter_active: bool,
    last_overflow_count: usize,
    last_up_txt: SmolStr,
    last_flat_txt: SmolStr,
    last_down_txt: SmolStr,
    last_open_mkts_txt: SmolStr,
    last_gainer_txt: SmolStr,
    last_loser_txt: SmolStr,
    last_quota_footer_txt: SmolStr,
    last_compare_footer_txt: SmolStr,
    last_updated_footer_txt: SmolStr,
    last_empty_title: SmolStr,
    last_empty_body: SmolStr,
}

impl MarketIndicesViewDom {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        header_slot: NodeId,
        body_slot: NodeId,
        config: &MarketIndicesConfig,
        lang: &LanguageState,
    ) -> Self {
        let actions: ActionQueue = Rc::new(RefCell::new(Vec::new()));
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let tr = lang.translate();

        let header_slots = mount_split_header(ctx, header_slot);
        let tab_items = vec![
            TabItem::new("grid", tr.text("widget.market_indices.grid")),
            TabItem::new("table", tr.text("widget.market_indices.table")),
            TabItem::new("heatmap", tr.text("widget.market_indices.heatmap")),
            TabItem::new("compare", tr.text("widget.market_indices.compare")),
        ];
        let active_tab = view_to_tab_idx(config.view);
        let q_tab = Rc::clone(&actions);
        let header_tabs = TabBar::new(tab_items, active_tab)
            .size(ControlSize::Xs)
            .flush_bottom(true)
            .mount_with(ctx, header_slots.leading, move |idx| {
                q_tab
                    .borrow_mut()
                    .push(ViewAction::SwitchView(tab_idx_to_view(idx)));
            });

        let q_add = Rc::clone(&actions);
        let add_btn = Button::icon(IconName::Plus, tr.text("widget.market_indices.choose"))
            .tone(ButtonTone::Ghost)
            .style(ButtonStyle::Surface)
            .size(ControlSize::Xs)
            .tooltip(tr.text("widget.market_indices.choose"))
            .mount_with(ctx, header_slots.trailing, move || {
                q_add.borrow_mut().push(ViewAction::OpenSelector);
            });

        let q_insp = Rc::clone(&actions);
        let inspector_toggle_btn = Button::icon(
            IconName::ColumnsPlusRight,
            tr.text("widget.market_indices.inspector.title"),
        )
        .tone(ButtonTone::Ghost)
        .style(ButtonStyle::Surface)
        .size(ControlSize::Xs)
        .tooltip(tr.text("widget.market_indices.inspector.title"))
        .mount_with(ctx, header_slots.trailing, move || {
            q_insp.borrow_mut().push(ViewAction::ToggleInspectorPane);
        });

        let body_root = mount_box_plain(
            ctx,
            body_slot,
            col_w(0.0)
                .height_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let (toolbar_root, toolbar_row) = PaneToolbar::new().mount(ctx, body_root);
        bump_toolbar_rebuild();

        let q_sc = Rc::clone(&actions);
        let q_ss = Rc::clone(&actions);
        let search_input = SearchInput::new("")
            .placeholder(tr.text("widget.market_indices.search_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.market_indices.search_placeholder"))
            .mount_with(
                ctx,
                toolbar_row,
                move |q| q_sc.borrow_mut().push(ViewAction::SetSearch(q)),
                move |q| q_ss.borrow_mut().push(ViewAction::SetSearch(q)),
            );
        let _ = ctx.window.set_layout_style(
            search_input.root(),
            ls().width(px(156.0)).flex_shrink(1.0).min_width(px(90.0)),
        );

        let cat_opts = vec![SelectOption::new(
            "all",
            tr.text("widget.market_indices.category_all"),
        )];
        let q_cat = Rc::clone(&actions);
        let category_select = Select::new(cat_opts, Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(ctx, toolbar_row, move |idx| {
                let code = if idx == 0 {
                    None
                } else {
                    Some(SmolStr::from(format!("__idx_{idx}")))
                };
                q_cat.borrow_mut().push(ViewAction::SetCategoryFilter(code));
            });

        let status_opts: Vec<SelectOption> = StatusFilter::ALL
            .iter()
            .map(|s| SelectOption::new(s.label_key(), tr.text(s.label_key())))
            .collect();
        let q_st = Rc::clone(&actions);
        let status_select = Select::new(status_opts, Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(ctx, toolbar_row, move |idx| {
                let st = StatusFilter::ALL
                    .get(idx)
                    .copied()
                    .unwrap_or(StatusFilter::All);
                q_st.borrow_mut().push(ViewAction::SetStatusFilter(st));
            });

        let dir_opts: Vec<SelectOption> = DirectionFilter::ALL
            .iter()
            .map(|d| SelectOption::new(d.label_key(), tr.text(d.label_key())))
            .collect();
        let q_dir = Rc::clone(&actions);
        let direction_select = Select::new(dir_opts, Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(ctx, toolbar_row, move |idx| {
                let df = DirectionFilter::ALL
                    .get(idx)
                    .copied()
                    .unwrap_or(DirectionFilter::All);
                q_dir.borrow_mut().push(ViewAction::SetDirectionFilter(df));
            });

        let q_grp = Rc::clone(&actions);
        let group_btn = Button::new(tr.text("widget.market_indices.group_by_category"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Layers)
            .active(config.group_by_category)
            .mount_with(ctx, toolbar_row, move || {
                q_grp.borrow_mut().push(ViewAction::ToggleGroupByCategory);
            });

        let q_col = Rc::clone(&actions);
        let collapse_btn = Button::icon(
            IconName::ChevronUp,
            tr.text("widget.market_indices.collapse_all"),
        )
        .tone(ButtonTone::Ghost)
        .style(ButtonStyle::Surface)
        .size(ControlSize::Xs)
        .tooltip(tr.text("widget.market_indices.collapse_all"))
        .mount_with(ctx, toolbar_row, move || {
            q_col.borrow_mut().push(ViewAction::SetAllCollapsed(true));
        });

        let q_rst = Rc::clone(&actions);
        let reset_filter_btn = Button::icon(
            IconName::FilterOff,
            tr.text("widget.market_indices.reset_filters"),
        )
        .tone(ButtonTone::Ghost)
        .style(ButtonStyle::Surface)
        .size(ControlSize::Xs)
        .tooltip(tr.text("widget.market_indices.reset_filters"))
        .mount_with(ctx, toolbar_row, move || {
            q_rst.borrow_mut().push(ViewAction::ResetFilters);
        });
        let _ = ctx
            .window
            .set_layout_style(reset_filter_btn.root(), ls().display_none());

        let hm_opts = vec![
            SegmentedOption::new(
                "equal",
                tr.text("widget.market_indices.heatmap_sizing_equal"),
            ),
            SegmentedOption::new("move", tr.text("widget.market_indices.heatmap_sizing_move")),
        ];
        let q_hm = Rc::clone(&actions);
        let heatmap_sizing_seg = SegmentedControl::new(
            hm_opts,
            usize::from(config.heatmap_sizing == HeatmapSizing::VolatilityWeighted),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, toolbar_row, move |idx| {
            let sz = if idx == 0 {
                HeatmapSizing::Equal
            } else {
                HeatmapSizing::VolatilityWeighted
            };
            q_hm.borrow_mut().push(ViewAction::SetHeatmapSizing(sz));
        });

        let ax_opts = vec![
            SegmentedOption::new("clock", tr.text("widget.market_indices.compare_axis_clock")),
            SegmentedOption::new(
                "progress",
                tr.text("widget.market_indices.compare_axis_progress"),
            ),
        ];
        let q_ax = Rc::clone(&actions);
        let compare_axis_seg = SegmentedControl::new(
            ax_opts,
            usize::from(config.compare_axis == CompareAxis::SessionProgress),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, toolbar_row, move |idx| {
            let ax = if idx == 0 {
                CompareAxis::Clock
            } else {
                CompareAxis::SessionProgress
            };
            q_ax.borrow_mut().push(ViewAction::SetCompareAxis(ax));
        });

        let spacer = mount_box_plain(ctx, toolbar_row, ls().flex_grow(1.0));
        ctx.window.set_pointer_transparent(spacer, true);

        let overflow_filter_requested = Rc::new(std::cell::Cell::new(false));
        let ov_flag = Rc::clone(&overflow_filter_requested);
        let overflow_btn = Button::icon(
            IconName::Sliders,
            tr.text("widget.market_indices.toolbar_overflow"),
        )
        .tone(ButtonTone::Ghost)
        .style(ButtonStyle::Surface)
        .size(ControlSize::Xs)
        .tooltip(tr.text("widget.market_indices.toolbar_overflow"))
        .mount_with(ctx, toolbar_row, move || {
            ov_flag.set(true);
        });
        let _ = ctx
            .window
            .set_layout_style(overflow_btn.root(), ls().display_none());

        let quota_bar = ctx.mount_box(
            body_root,
            row_w(sp.xs.0)
                .align_center()
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.warning_soft),
        );
        let quota_banner = AlertBanner::new("", AlertTone::Warning).mount(ctx, quota_bar);
        let _ = ctx
            .window
            .set_layout_style(quota_banner.root(), ls().flex_grow(1.0).min_width(px(0.0)));
        let q_trim = Rc::clone(&actions);
        let quota_trim_btn = Button::new(tr.text("widget.market_indices.quota_trim_action"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, quota_bar, move || {
                q_trim.borrow_mut().push(ViewAction::TrimToQuota);
            });
        let q_adj = Rc::clone(&actions);
        let quota_adjust_btn = Button::new(tr.text("widget.market_indices.quota_adjust_action"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, quota_bar, move || {
                q_adj.borrow_mut().push(ViewAction::OpenSelector);
            });
        let _ = ctx.window.set_layout_style(quota_bar, ls().display_none());

        let split_row = mount_box_plain(
            ctx,
            body_root,
            row_w(0.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );
        let main_stage = mount_box_plain(
            ctx,
            split_row,
            ls().relative()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let grid = GridViewDom::mount(ctx, main_stage, Rc::clone(&actions));
        let table = TableViewDom::mount(ctx, main_stage, Rc::clone(&actions));
        let heatmap = HeatmapViewDom::mount(ctx, main_stage, Rc::clone(&actions));
        let compare = CompareViewDom::mount(ctx, main_stage, Rc::clone(&actions));

        let empty_host = mount_box_plain(
            ctx,
            main_stage,
            col_g(sp.sm.0)
                .width_percent(1.0)
                .height_percent(1.0)
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(sp.lg)),
        );
        let empty_title =
            mount_text_role(ctx, empty_host, "", TextRole::SectionTitle, p.text_primary);
        let empty_body = mount_text_role(ctx, empty_host, "", TextRole::Body, p.text_secondary);
        let empty_btns = mount_box_plain(ctx, empty_host, row_c(sp.sm.0));
        let q_feat = Rc::clone(&actions);
        let empty_featured_btn = Button::new(tr.text("widget.market_indices.add_featured_cta"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, empty_btns, move || {
                q_feat.borrow_mut().push(ViewAction::AddFeatured);
            });
        let q_choose = Rc::clone(&actions);
        let empty_choose_btn = Button::new(tr.text("widget.market_indices.choose"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, empty_btns, move || {
                q_choose.borrow_mut().push(ViewAction::OpenSelector);
            });
        let q_erst = Rc::clone(&actions);
        let empty_reset_btn = Button::new(tr.text("widget.market_indices.reset_filters"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, empty_btns, move || {
                q_erst.borrow_mut().push(ViewAction::ResetFilters);
            });
        let _ = ctx.window.set_layout_style(empty_host, ls().display_none());

        let dock_host = mount_box_plain(ctx, split_row, ls().display_none());
        let inspector = InspectorDom::mount(ctx, dock_host);
        let selector = SelectorModalDom::new();

        let (_footer_root, footer_left, footer_right) = PaneFooter::new().mount(ctx, body_root);
        let up_count_lbl = mount_tabular_text(
            ctx,
            footer_left,
            "↑ 0",
            TextRole::Meta,
            p.market_up,
            TextAlign::Start,
            ls().flex_shrink(0.0),
        );
        let flat_count_lbl = mount_tabular_text(
            ctx,
            footer_left,
            "— 0",
            TextRole::Meta,
            p.text_muted,
            TextAlign::Start,
            ls().flex_shrink(0.0),
        );
        let down_count_lbl = mount_tabular_text(
            ctx,
            footer_left,
            "↓ 0",
            TextRole::Meta,
            p.market_down,
            TextAlign::Start,
            ls().flex_shrink(0.0),
        );
        let ratio_chart = ctx.mount_chart(
            footer_left,
            ChartContent::default(),
            ls().width(px(48.0)).height(px(4.0)).flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(ratio_chart, true);
        let open_markets_lbl = mount_tabular_text(
            ctx,
            footer_left,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::Start,
            ls().flex_shrink(0.0),
        );

        let gainer_box = ctx.mount_box(
            footer_left,
            row_c(sp.xs.0)
                .width(px(128.0))
                .height(px(20.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .justify_center()
                .flex_shrink(0.0)
                .overflow_hidden(),
            bg_vis(p.market_up_soft, ctx.theme.radius.base).with_opacity(0.0),
        );
        ctx.window.set_pointer_transparent(gainer_box, true);
        ctx.set_a11y_hidden(gainer_box, true);
        let gainer_lbl = mount_tabular_text(
            ctx,
            gainer_box,
            "--",
            TextRole::CompactLabel,
            p.market_up,
            TextAlign::Center,
            ls().width_percent(1.0),
        );
        let gainer_topic: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
        let gt_ref = Rc::clone(&gainer_topic);
        let q_gt = Rc::clone(&actions);
        ctx.window
            .on_event(gainer_box, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                ) && let Some(t) = gt_ref.borrow().clone()
                {
                    q_gt.borrow_mut().push(ViewAction::InspectTopic(t));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        configure_interactive_node(
            ctx,
            gainer_box,
            accesskit::Role::Button,
            SmolStr::new_static("Top Gainer"),
            Cursor::Pointer,
        );

        let loser_box = ctx.mount_box(
            footer_left,
            row_c(sp.xs.0)
                .width(px(128.0))
                .height(px(20.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .justify_center()
                .flex_shrink(0.0)
                .overflow_hidden(),
            bg_vis(p.market_down_soft, ctx.theme.radius.base).with_opacity(0.0),
        );
        ctx.window.set_pointer_transparent(loser_box, true);
        ctx.set_a11y_hidden(loser_box, true);
        let loser_lbl = mount_tabular_text(
            ctx,
            loser_box,
            "--",
            TextRole::CompactLabel,
            p.market_down,
            TextAlign::Center,
            ls().width_percent(1.0),
        );
        let loser_topic: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
        let lt_ref = Rc::clone(&loser_topic);
        let q_lt = Rc::clone(&actions);
        ctx.window
            .on_event(loser_box, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                ) && let Some(t) = lt_ref.borrow().clone()
                {
                    q_lt.borrow_mut().push(ViewAction::InspectTopic(t));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        configure_interactive_node(
            ctx,
            loser_box,
            accesskit::Role::Button,
            SmolStr::new_static("Top Loser"),
            Cursor::Pointer,
        );

        let quota_footer_lbl = mount_tabular_text(
            ctx,
            footer_right,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_shrink(0.0),
        );
        let compare_footer_lbl = mount_tabular_text(
            ctx,
            footer_right,
            "",
            TextRole::Meta,
            p.accent,
            TextAlign::End,
            ls().flex_shrink(0.0),
        );
        let updated_footer_lbl = mount_tabular_text(
            ctx,
            footer_right,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_shrink(0.0),
        );

        let hover_card = Self::mount_hover_card(ctx, lang);

        let mut dom = Self {
            actions,
            body_root,
            header_tabs,
            add_btn,
            inspector_toggle_btn,
            toolbar_root,
            search_input,
            category_select,
            status_select,
            direction_select,
            group_btn,
            collapse_btn,
            reset_filter_btn,
            heatmap_sizing_seg,
            compare_axis_seg,
            overflow_btn,
            overflow_popover: None,
            overflow_filter_requested,
            quota_bar,
            quota_banner,
            quota_trim_btn,
            quota_adjust_btn,
            quota_visible: false,
            empty_host,
            empty_title,
            empty_body,
            empty_featured_btn,
            empty_choose_btn,
            empty_reset_btn,
            empty_visible: false,
            grid,
            table,
            heatmap,
            compare,
            inspector,
            selector,
            up_count_lbl,
            flat_count_lbl,
            down_count_lbl,
            ratio_chart,
            last_ratio: -1.0,
            open_markets_lbl,
            gainer_box,
            gainer_lbl,
            gainer_visible: false,
            loser_box,
            loser_lbl,
            loser_visible: false,
            gainer_topic,
            loser_topic,
            quota_footer_lbl,
            compare_footer_lbl,
            updated_footer_lbl,
            hover_card,
            pending_hover: None,
            last_shown_hover: None,
            context_menu: None,
            toolbar_tier: ToolbarWidthTier::Wide,
            last_body_w: 0.0,
            last_view: config.view,
            last_toolbar_view: None,
            last_heatmap_sizing: None,
            last_compare_axis: None,
            last_inspector_open: None,
            last_catalog_rev: None,
            last_locale: None,
            last_group_by_cat: config.group_by_category,
            last_all_collapsed: false,
            last_filter_active: false,
            last_overflow_count: 0,
            last_up_txt: SmolStr::new_static(""),
            last_flat_txt: SmolStr::new_static(""),
            last_down_txt: SmolStr::new_static(""),
            last_open_mkts_txt: SmolStr::new_static(""),
            last_gainer_txt: SmolStr::new_static(""),
            last_loser_txt: SmolStr::new_static(""),
            last_quota_footer_txt: SmolStr::new_static(""),
            last_compare_footer_txt: SmolStr::new_static(""),
            last_updated_footer_txt: SmolStr::new_static(""),
            last_empty_title: SmolStr::new_static(""),
            last_empty_body: SmolStr::new_static(""),
        };
        dom.apply_active_view_visibility(ctx.window, config.view);
        dom
    }

    fn mount_hover_card(ctx: &mut UiContext<'_>, lang: &LanguageState) -> HoverCardContentDom {
        bump_hover_card_rebuild();
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let tr = lang.translate();

        let mut name_label = None;
        let mut code_badge_opt = None;
        let mut session_badge_opt = None;
        let mut countdown_label = None;
        let mut price_label = None;
        let mut change_label = None;
        let mut open_pair = None;
        let mut prev_pair = None;
        let mut gap_pair = None;
        let mut hilo_pair = None;
        let mut amp_pair = None;
        let mut range_pair = None;
        let mut updated_pair = None;

        let handle = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(8.0)
            .margin(8.0)
            .width(px(HOVER_CARD_W))
            .animate_enter(false)
            .mount_persistent(ctx, |c, root| {
                let _ = c.window.merge_inherited_patch(
                    root,
                    InheritedPatch {
                        pointer_events: InheritValue::Value(false),
                        visible: InheritValue::Value(false),
                        ..Default::default()
                    },
                );
                let top = mount_box_plain(c, root, row_w(sp.xs.0).align_center());
                name_label = Some(mount_ellipsis(
                    c,
                    top,
                    "",
                    TextRole::ControlLabel,
                    p.text_primary,
                ));
                code_badge_opt = Some(Badge::new("").tone(BadgeTone::Neutral).mount(c, top));

                let srow = mount_box_plain(c, root, row_w(sp.xs.0).align_center());
                session_badge_opt = Some(Badge::new("").tone(BadgeTone::Neutral).mount(c, srow));
                countdown_label = Some(mount_tabular_text(
                    c,
                    srow,
                    "",
                    TextRole::Meta,
                    p.text_muted,
                    TextAlign::End,
                    ls().flex_grow(1.0).min_width(px(0.0)),
                ));

                let prow = mount_box_plain(c, root, row_w(sp.xs.0).align_center());
                price_label = Some(mount_tabular_text(
                    c,
                    prow,
                    "",
                    TextRole::DisplayKpi,
                    p.text_primary,
                    TextAlign::Start,
                    ls().flex_shrink(0.0),
                ));
                change_label = Some(mount_tabular_text(
                    c,
                    prow,
                    "",
                    TextRole::Numeric,
                    p.text_secondary,
                    TextAlign::End,
                    ls().flex_grow(1.0).min_width(px(0.0)),
                ));

                let kv = |c: &mut UiContext<'_>, root: NodeId, key: SmolStr| {
                    let row = mount_box_plain(c, root, row_w(sp.xs.0).align_center());
                    let klbl = mount_text_role(c, row, key, TextRole::Meta, p.text_muted);
                    let vlbl = mount_tabular_text(
                        c,
                        row,
                        "--",
                        TextRole::Meta,
                        p.text_primary,
                        TextAlign::End,
                        ls().flex_grow(1.0).min_width(px(0.0)),
                    );
                    (klbl, vlbl)
                };
                open_pair = Some(kv(c, root, tr.text("widget.market_indices.hover.open")));
                prev_pair = Some(kv(
                    c,
                    root,
                    tr.text("widget.market_indices.hover.prev_close"),
                ));
                gap_pair = Some(kv(c, root, tr.text("widget.market_indices.hover.open_gap")));
                hilo_pair = Some(kv(c, root, tr.text("widget.market_indices.high_low")));
                amp_pair = Some(kv(
                    c,
                    root,
                    tr.text("widget.market_indices.hover.amplitude"),
                ));
                range_pair = Some(kv(
                    c,
                    root,
                    tr.text("widget.market_indices.hover.range_pos"),
                ));
                updated_pair = Some(kv(c, root, tr.text("widget.market_indices.hover.updated")));
            });

        let (open_key, open_val) = open_pair.expect("open");
        let (prev_key, prev_val) = prev_pair.expect("prev");
        let (gap_key, gap_val) = gap_pair.expect("gap");
        let (hilo_key, hilo_val) = hilo_pair.expect("hilo");
        let (amp_key, amp_val) = amp_pair.expect("amp");
        let (range_key, range_val) = range_pair.expect("range");
        let (updated_key, updated_val) = updated_pair.expect("updated");

        HoverCardContentDom {
            handle,
            name_label: name_label.expect("name"),
            code_badge: code_badge_opt.expect("code badge"),
            session_badge: session_badge_opt.expect("session badge"),
            countdown_label: countdown_label.expect("countdown"),
            price_label: price_label.expect("price"),
            change_label: change_label.expect("change"),
            open_key,
            open_val,
            prev_key,
            prev_val,
            gap_key,
            gap_val,
            hilo_key,
            hilo_val,
            amp_key,
            amp_val,
            range_key,
            range_val,
            updated_key,
            updated_val,
            last_topic: None,
            last_version: 0,
            last_scheme: None,
            last_locale: Some(lang.current()),
            last_name: SmolStr::new_static(""),
            last_code: SmolStr::new_static(""),
            last_sess: SmolStr::new_static(""),
            last_cd: SmolStr::new_static(""),
            last_price: SmolStr::new_static(""),
            last_change: SmolStr::new_static(""),
            last_open: SmolStr::new_static(""),
            last_prev: SmolStr::new_static(""),
            last_gap: SmolStr::new_static(""),
            last_hilo: SmolStr::new_static(""),
            last_amp: SmolStr::new_static(""),
            last_range: SmolStr::new_static(""),
            last_updated: SmolStr::new_static(""),
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn actions_queue(&self) -> ActionQueue {
        Rc::clone(&self.actions)
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        filter: &crate::engine::MarketIndicesFilter,
        catalog: Option<&MarketIndicesCatalog>,
        flash: &mut IndexFlashTracker,
        scratch: &mut SceneScratch,
        selected_topic: Option<&MarketIndexTopic>,
        session_limit: Option<u32>,
        logged_out: bool,
        offset: UtcOffset,
        force_styles: bool,
    ) {
        let tr = lang.translate();
        let locale = lang.current();
        let body_w = window
            .node_geometry(self.body_root)
            .map_or(920.0, |g| g.world_rect.size.width.0)
            .max(240.0);
        let next_tb_tier = ToolbarWidthTier::from_width(body_w);
        let tb_tier_changed = next_tb_tier != self.toolbar_tier;
        self.toolbar_tier = next_tb_tier;
        self.last_body_w = body_w;

        let active_tab = view_to_tab_idx(config.view);
        if self.header_tabs.active() != active_tab {
            let _ = self.header_tabs.set_active(window, active_tab, theme);
        }
        let insp_open = selected_topic.is_some();
        if force_styles || self.last_inspector_open != Some(insp_open) {
            self.last_inspector_open = Some(insp_open);
            let _ = self
                .inspector_toggle_btn
                .set_active(window, insp_open, theme);
        }

        if self.last_view != config.view {
            self.last_view = config.view;
            self.apply_active_view_visibility(window, config.view);
        }

        self.sync_toolbar(
            window,
            theme,
            tr,
            locale,
            config,
            filter,
            catalog,
            tb_tier_changed || force_styles,
        );
        self.sync_quota_banner(window, theme, tr, engine, session_limit, force_styles);

        let show_empty =
            logged_out || config.selection().is_empty() || engine.projected().is_empty();
        self.sync_empty_state(
            window,
            theme,
            tr,
            config,
            filter,
            show_empty,
            logged_out,
            force_styles,
        );

        if !show_empty {
            match config.view {
                MarketIndicesView::Grid => self.grid.sync(
                    window,
                    theme,
                    tr,
                    locale,
                    engine,
                    config,
                    flash,
                    scratch,
                    selected_topic,
                    offset,
                    force_styles,
                ),
                MarketIndicesView::Table => self.table.sync(
                    window,
                    theme,
                    tr,
                    locale,
                    engine,
                    config,
                    flash,
                    scratch,
                    selected_topic,
                    offset,
                    force_styles,
                ),
                MarketIndicesView::Heatmap => self.heatmap.sync(
                    window,
                    theme,
                    tr,
                    locale,
                    engine,
                    config,
                    scratch,
                    selected_topic,
                    &self.actions,
                    force_styles,
                ),
                MarketIndicesView::Compare => self.compare.sync(
                    window,
                    theme,
                    tr,
                    locale,
                    engine,
                    config,
                    offset,
                    force_styles,
                ),
            }
        }

        self.sync_footer(
            window,
            theme,
            tr,
            engine,
            config,
            session_limit,
            offset,
            force_styles,
        );

        let use_modal_inspector = body_w < INSPECTOR_DOCK_BREAKPOINT_PX;
        self.inspector.sync(
            window,
            theme,
            tr,
            locale,
            engine,
            config,
            selected_topic,
            use_modal_inspector,
            offset,
            &self.actions,
            force_styles,
        );

        if force_styles {
            self.last_shown_hover = None;
            self.hover_card.handle.apply_theme(window, theme);
        }
    }

    pub fn sync_selector(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        catalog: Option<&MarketIndicesCatalog>,
        state: (bool, bool, Option<u32>),
        force_styles: bool,
    ) {
        if !self.selector.is_open() {
            return;
        }
        let (catalog_loading, catalog_failed, session_limit) = state;
        self.selector.sync(
            window,
            theme,
            lang.translate(),
            lang.current(),
            catalog,
            catalog_loading,
            catalog_failed,
            session_limit,
            force_styles,
        );
    }

    fn apply_active_view_visibility(&mut self, window: &mut Window, view: MarketIndicesView) {
        self.grid
            .set_visible(window, view == MarketIndicesView::Grid);
        self.table
            .set_visible(window, view == MarketIndicesView::Table);
        self.heatmap
            .set_visible(window, view == MarketIndicesView::Heatmap);
        self.compare
            .set_visible(window, view == MarketIndicesView::Compare);
    }

    fn sync_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        config: &MarketIndicesConfig,
        filter: &crate::engine::MarketIndicesFilter,
        catalog: Option<&MarketIndicesCatalog>,
        force: bool,
    ) {
        let cat_rev = catalog.map(|c| c.revision);
        let locale_changed = self.last_locale != Some(locale);
        if force || self.last_catalog_rev != cat_rev || locale_changed {
            self.last_catalog_rev = cat_rev;
            self.last_locale = Some(locale);
            let mut opts = Vec::new();
            opts.push(SelectOption::new(
                "all",
                tr.text("widget.market_indices.category_all"),
            ));
            let mut sel_idx = 0usize;
            if let Some(cat) = catalog {
                for (i, c) in cat.categories.iter().enumerate() {
                    if filter.category.as_ref() == Some(&c.code) {
                        sel_idx = i + 1;
                    }
                    opts.push(SelectOption::new(c.code.clone(), c.name.get(locale)));
                }
            }
            self.category_select
                .set_options(window, opts, Some(sel_idx), theme);
        }
        if force || locale_changed {
            let status_opts: Vec<SelectOption> = StatusFilter::ALL
                .iter()
                .map(|s| SelectOption::new(s.label_key(), tr.text(s.label_key())))
                .collect();
            let status_idx = StatusFilter::ALL
                .iter()
                .position(|&s| s == filter.status)
                .unwrap_or(0);
            self.status_select
                .set_options(window, status_opts, Some(status_idx), theme);
            let dir_opts: Vec<SelectOption> = DirectionFilter::ALL
                .iter()
                .map(|d| SelectOption::new(d.label_key(), tr.text(d.label_key())))
                .collect();
            let dir_idx = DirectionFilter::ALL
                .iter()
                .position(|&d| d == filter.direction)
                .unwrap_or(0);
            self.direction_select
                .set_options(window, dir_opts, Some(dir_idx), theme);
            let _ = self
                .group_btn
                .set_label(window, tr.text("widget.market_indices.group_by_category"));
            let _ = self
                .empty_featured_btn
                .set_label(window, tr.text("widget.market_indices.add_featured_cta"));
            let _ = self
                .empty_choose_btn
                .set_label(window, tr.text("widget.market_indices.choose"));
            let _ = self
                .empty_reset_btn
                .set_label(window, tr.text("widget.market_indices.reset_filters"));
        }

        if self.last_group_by_cat != config.group_by_category || force {
            self.last_group_by_cat = config.group_by_category;
            let _ = self
                .group_btn
                .set_active(window, config.group_by_category, theme);
            let _ = window.set_layout_style(
                self.collapse_btn.root(),
                if config.group_by_category {
                    row_c(0.0).flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
        }

        let all_collapsed = !config.collapsed_categories.is_empty();
        if self.last_all_collapsed != all_collapsed || force {
            self.last_all_collapsed = all_collapsed;
            self.collapse_btn.set_icon(
                window,
                if all_collapsed {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                },
                theme,
            );
        }

        if filter.search.is_empty() && !self.search_input.value(window).is_empty() {
            let _ = self.search_input.set_value(window, "", false);
        }
        let filter_active = filter.is_active();
        if self.last_filter_active != filter_active || force {
            self.last_filter_active = filter_active;
            let _ = window.set_layout_style(
                self.reset_filter_btn.root(),
                if filter_active {
                    row_c(0.0).flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
        }

        let wide = self.toolbar_tier == ToolbarWidthTier::Wide;
        let medium = self.toolbar_tier != ToolbarWidthTier::Narrow;
        if self.overflow_filter_requested.replace(false) {
            self.toggle_overflow_popover(window, theme, tr, locale, config, filter, catalog);
        }

        if force {
            let _ = window.set_layout_style(
                self.category_select.root(),
                if medium {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.status_select.root(),
                if wide {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.direction_select.root(),
                if wide {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.group_btn.root(),
                if wide {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.overflow_btn.root(),
                if wide {
                    ls().display_none()
                } else {
                    row_c(0.0).flex_shrink(0.0)
                },
            );
        }

        if force || self.last_toolbar_view != Some(config.view) {
            self.last_toolbar_view = Some(config.view);
            let show_hm = config.view == MarketIndicesView::Heatmap;
            let _ = window.set_layout_style(
                self.heatmap_sizing_seg.root(),
                if show_hm {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let show_cmp = config.view == MarketIndicesView::Compare;
            let _ = window.set_layout_style(
                self.compare_axis_seg.root(),
                if show_cmp {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
        }
        if force || self.last_heatmap_sizing != Some(config.heatmap_sizing) {
            self.last_heatmap_sizing = Some(config.heatmap_sizing);
            let _ = self.heatmap_sizing_seg.set_selected(
                window,
                usize::from(config.heatmap_sizing == HeatmapSizing::VolatilityWeighted),
                theme,
            );
        }
        if force || self.last_compare_axis != Some(config.compare_axis) {
            self.last_compare_axis = Some(config.compare_axis);
            let _ = self.compare_axis_seg.set_selected(
                window,
                usize::from(config.compare_axis == CompareAxis::SessionProgress),
                theme,
            );
        }
    }

    fn sync_quota_banner(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        engine: &MarketIndicesEngine,
        session_limit: Option<u32>,
        force: bool,
    ) {
        let overflow = engine.overflow_count();
        let show = overflow > 0;
        if self.quota_visible != show || self.last_overflow_count != overflow || force {
            self.quota_visible = show;
            self.last_overflow_count = overflow;
            let sp = theme.spacing;
            let _ = window.set_layout_style(
                self.quota_bar,
                if show {
                    row_w(sp.xs.0)
                        .align_center()
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            if show {
                let limit_val = session_limit.unwrap_or(0);
                let title = t!(
                    tr,
                    "widget.market_indices.quota_banner_title",
                    overflow = overflow,
                    limit = limit_val
                );
                let detail = tr.text("widget.market_indices.quota_banner_desc");
                self.quota_banner.set_content(
                    window,
                    AlertTone::Warning,
                    title,
                    Some(detail),
                    theme,
                );
                let trim_lbl = t!(
                    tr,
                    "widget.market_indices.quota_trim_action",
                    limit = limit_val
                );
                let _ = self.quota_trim_btn.set_label(window, trim_lbl);
                let _ = self
                    .quota_adjust_btn
                    .set_label(window, tr.text("widget.market_indices.quota_adjust_action"));
            }
        }
    }

    fn sync_empty_state(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &MarketIndicesConfig,
        filter: &crate::engine::MarketIndicesFilter,
        show: bool,
        logged_out: bool,
        force: bool,
    ) {
        if self.empty_visible != show || force {
            self.empty_visible = show;
            let sp = theme.spacing;
            let _ = window.set_layout_style(
                self.empty_host,
                if show {
                    col_g(sp.sm.0)
                        .width_percent(1.0)
                        .height_percent(1.0)
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.lg))
                } else {
                    ls().display_none()
                },
            );
        }
        if !show {
            return;
        }
        let (title, body, show_featured, show_choose, show_reset) = if logged_out {
            (
                tr.text("widget.market_indices.logged_out"),
                SmolStr::new_static(""),
                false,
                false,
                false,
            )
        } else if config.selection().is_empty() {
            (
                tr.text("widget.market_indices.empty_no_matches"),
                tr.text("widget.market_indices.select_at_least_one"),
                true,
                true,
                false,
            )
        } else {
            (
                tr.text("widget.market_indices.empty_no_matches"),
                SmolStr::new_static(""),
                false,
                false,
                filter.is_active(),
            )
        };
        set_text_if_changed(window, self.empty_title, &mut self.last_empty_title, title);
        set_text_if_changed(window, self.empty_body, &mut self.last_empty_body, body);
        let _ = window.set_layout_style(
            self.empty_featured_btn.root(),
            if show_featured {
                ls()
            } else {
                ls().display_none()
            },
        );
        let _ = window.set_layout_style(
            self.empty_choose_btn.root(),
            if show_choose {
                ls()
            } else {
                ls().display_none()
            },
        );
        let _ = window.set_layout_style(
            self.empty_reset_btn.root(),
            if show_reset {
                ls()
            } else {
                ls().display_none()
            },
        );
    }

    fn sync_footer(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        session_limit: Option<u32>,
        offset: UtcOffset,
        force: bool,
    ) {
        let p = theme.palette;
        let b = engine.breadth();

        let up_txt = format_smolstr!("↑ {}", b.up);
        let flat_txt = format_smolstr!("— {}", b.flat);
        let down_txt = format_smolstr!("↓ {}", b.down);
        set_text_if_changed(window, self.up_count_lbl, &mut self.last_up_txt, up_txt);
        set_text_if_changed(
            window,
            self.flat_count_lbl,
            &mut self.last_flat_txt,
            flat_txt,
        );
        set_text_if_changed(
            window,
            self.down_count_lbl,
            &mut self.last_down_txt,
            down_txt,
        );
        if force {
            window.set_text_color(self.up_count_lbl, p.market_up);
            window.set_text_color(self.flat_count_lbl, p.text_muted);
            window.set_text_color(self.down_count_lbl, p.market_down);
        }

        let up_down_sum = b.up + b.down;
        let ratio = if up_down_sum == 0 {
            0.5
        } else {
            (b.up as f32 / up_down_sum as f32).clamp(0.0, 1.0)
        };
        if force || (self.last_ratio - ratio).abs() > 1e-4 {
            self.last_ratio = ratio;
            let mut chart = ChartContent::default();
            let w = 48.0_f32;
            let up_w = clamp_f32(w * ratio, 0.0, w);
            let down_w = clamp_f32(w - up_w, 0.0, w);
            let mut bars = Vec::with_capacity(2);
            if up_w > 0.25 {
                bars.push(BarInstance::volume_bar(
                    up_w * 0.5,
                    up_w,
                    0.0,
                    4.0,
                    p.market_up,
                ));
            }
            if down_w > 0.25 {
                bars.push(BarInstance::volume_bar(
                    up_w + down_w * 0.5,
                    down_w,
                    0.0,
                    4.0,
                    p.market_down,
                ));
            }
            chart.push_bars(bars);
            window.set_chart(self.ratio_chart, chart);
        }

        let open_txt = if b.total_calendar_markets > 0 {
            t!(
                tr,
                "widget.market_indices.footer.open_markets",
                open = b.open_markets,
                total = b.total_calendar_markets
            )
        } else {
            SmolStr::new_static("")
        };
        set_text_if_changed(
            window,
            self.open_markets_lbl,
            &mut self.last_open_mkts_txt,
            open_txt,
        );

        let gainer_txt = match b.top_gainer {
            Some(id) => {
                *self.gainer_topic.borrow_mut() = Some(engine.topic(id).clone());
                let pct = engine
                    .quote(id)
                    .and_then(|q| q.change_percent())
                    .map_or_else(|| SmolStr::new_static("--"), |v| format_percent(Some(v)));
                format_smolstr!("▲ {} {pct}", engine.topic(id).code())
            }
            None => {
                *self.gainer_topic.borrow_mut() = None;
                SmolStr::new_static("")
            }
        };
        let gainer_show = !gainer_txt.is_empty();
        if force || self.gainer_visible != gainer_show {
            self.gainer_visible = gainer_show;
            let _ = window.set_visual_style(
                self.gainer_box,
                bg_vis(p.market_up_soft, theme.radius.base).with_opacity(if gainer_show {
                    1.0
                } else {
                    0.0
                }),
            );
            window.set_pointer_transparent(self.gainer_box, !gainer_show);
            window.set_a11y_hidden(self.gainer_box, !gainer_show);
        }
        if force {
            window.set_text_color(self.gainer_lbl, p.market_up);
        }
        set_text_if_changed(
            window,
            self.gainer_lbl,
            &mut self.last_gainer_txt,
            gainer_txt,
        );

        let loser_txt = match b.top_loser {
            Some(id) => {
                *self.loser_topic.borrow_mut() = Some(engine.topic(id).clone());
                let pct = engine
                    .quote(id)
                    .and_then(|q| q.change_percent())
                    .map_or_else(|| SmolStr::new_static("--"), |v| format_percent(Some(v)));
                format_smolstr!("▼ {} {pct}", engine.topic(id).code())
            }
            None => {
                *self.loser_topic.borrow_mut() = None;
                SmolStr::new_static("")
            }
        };
        let loser_show = !loser_txt.is_empty();
        if force || self.loser_visible != loser_show {
            self.loser_visible = loser_show;
            let _ = window.set_visual_style(
                self.loser_box,
                bg_vis(p.market_down_soft, theme.radius.base).with_opacity(if loser_show {
                    1.0
                } else {
                    0.0
                }),
            );
            window.set_pointer_transparent(self.loser_box, !loser_show);
            window.set_a11y_hidden(self.loser_box, !loser_show);
        }
        if force {
            window.set_text_color(self.loser_lbl, p.market_down);
        }
        set_text_if_changed(window, self.loser_lbl, &mut self.last_loser_txt, loser_txt);

        let q_txt = match session_limit {
            Some(lim) => format_smolstr!("{}/{}", b.active_count, lim),
            None => format_smolstr!("{}", b.active_count),
        };
        set_text_if_changed(
            window,
            self.quota_footer_lbl,
            &mut self.last_quota_footer_txt,
            q_txt,
        );

        let c_txt = if config.compare_topics.is_empty() {
            SmolStr::new_static("")
        } else {
            format_smolstr!("{}/{}", config.compare_topics.len(), MAX_COMPARE_SERIES)
        };
        set_text_if_changed(
            window,
            self.compare_footer_lbl,
            &mut self.last_compare_footer_txt,
            c_txt,
        );

        let u_txt = b.latest_ts_ms.map_or_else(
            || SmolStr::new_static("--:--:--"),
            |ts| format_clock_hhmmss(ts, offset),
        );
        set_text_if_changed(
            window,
            self.updated_footer_lbl,
            &mut self.last_updated_footer_txt,
            u_txt,
        );
    }

    pub fn sync_countdowns_paint_only(
        &mut self,
        window: &mut Window,
        tr: &Translate,
        engine: &MarketIndicesEngine,
        view: MarketIndicesView,
    ) {
        if view == MarketIndicesView::Grid {
            self.grid.sync_countdowns_paint_only(window, engine);
        }
        if self.inspector.is_open() {
            self.inspector.sync_countdown_paint_only(window, tr, engine);
        }
    }

    pub fn update_hover_target(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        topic: Option<MarketIndexTopic>,
        pos: LogicalPoint,
    ) {
        let suppressed =
            self.inspector.is_open() || self.selector.is_open() || self.context_menu.is_some();
        if suppressed || topic.is_none() {
            self.pending_hover = None;
            self.hide_hover_card(window, theme);
            return;
        }
        let t = topic.expect("checked");
        let now_s = window.clock_s();
        match &mut self.pending_hover {
            Some(p) if p.topic == t => {
                p.pos = pos;
            }
            _ => {
                self.pending_hover = Some(PendingHover {
                    topic: t,
                    pos,
                    entered_at_s: now_s,
                });
            }
        }
    }

    fn hide_hover_card(&mut self, window: &mut Window, theme: &Theme) {
        self.last_shown_hover = None;
        if !self.hover_card.handle.is_visible() {
            return;
        }
        self.hover_card.handle.hide(window, theme);
        let _ = window.merge_inherited_patch(
            self.hover_card.handle.root(),
            InheritedPatch {
                pointer_events: InheritValue::Value(false),
                visible: InheritValue::Value(false),
                ..Default::default()
            },
        );
    }

    pub fn needs_hover_card_flush(&self, now_s: f64, engine: &MarketIndicesEngine) -> bool {
        let suppressed =
            self.inspector.is_open() || self.selector.is_open() || self.context_menu.is_some();
        if suppressed {
            return self.pending_hover.is_some() || self.hover_card.handle.is_visible();
        }
        let Some(ref pending) = self.pending_hover else {
            return self.hover_card.handle.is_visible();
        };
        if now_s - pending.entered_at_s < HOVER_DEBOUNCE_S {
            return false;
        }
        let Some(id) = engine.id_of(&pending.topic) else {
            return true;
        };
        if !self.hover_card.handle.is_visible() {
            return true;
        }
        let ver = engine.item_version(id);
        let pos_q = (
            pending.pos.x.0.round() as i32,
            pending.pos.y.0.round() as i32,
        );
        self.last_shown_hover.as_ref().is_none_or(|(t, v, x, y)| {
            t != &pending.topic || *v != ver || *x != pos_q.0 || *y != pos_q.1
        })
    }

    pub fn flush_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        offset: UtcOffset,
    ) {
        let suppressed =
            self.inspector.is_open() || self.selector.is_open() || self.context_menu.is_some();
        if suppressed {
            self.pending_hover = None;
            self.hide_hover_card(window, theme);
            return;
        }
        let Some(ref pending) = self.pending_hover else {
            self.hide_hover_card(window, theme);
            return;
        };
        let now_s = window.clock_s();
        if now_s - pending.entered_at_s < HOVER_DEBOUNCE_S {
            return;
        }
        let Some(id) = engine.id_of(&pending.topic) else {
            self.pending_hover = None;
            self.hide_hover_card(window, theme);
            return;
        };

        let ver = engine.item_version(id);
        let pos_q = (
            pending.pos.x.0.round() as i32,
            pending.pos.y.0.round() as i32,
        );
        let next_shown = (pending.topic.clone(), ver, pos_q.0, pos_q.1);
        if self.hover_card.handle.is_visible()
            && self.last_shown_hover.as_ref() == Some(&next_shown)
        {
            return;
        }

        let tr = lang.translate();
        let locale = lang.current();
        let scheme = theme.config.market_scheme;
        let topic = engine.topic(id);
        let hc = &mut self.hover_card;

        if hc.last_locale != Some(locale) {
            hc.last_locale = Some(locale);
            window.set_text_paint_only(hc.open_key, tr.text("widget.market_indices.hover.open"));
            window.set_text_paint_only(
                hc.prev_key,
                tr.text("widget.market_indices.hover.prev_close"),
            );
            window.set_text_paint_only(hc.gap_key, tr.text("widget.market_indices.hover.open_gap"));
            window.set_text_paint_only(hc.hilo_key, tr.text("widget.market_indices.high_low"));
            window
                .set_text_paint_only(hc.amp_key, tr.text("widget.market_indices.hover.amplitude"));
            window.set_text_paint_only(
                hc.range_key,
                tr.text("widget.market_indices.hover.range_pos"),
            );
            window.set_text_paint_only(
                hc.updated_key,
                tr.text("widget.market_indices.hover.updated"),
            );
        }

        if hc.last_topic.as_ref() != Some(topic)
            || hc.last_version != ver
            || hc.last_scheme != Some(scheme)
        {
            hc.last_topic = Some(topic.clone());
            hc.last_version = ver;
            hc.last_scheme = Some(scheme);

            let ac = engine.asset_class(id);
            let dec = engine.price_decimals(id);
            let quote = engine.quote(id);
            let sess = engine.session(id);
            let dir = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(ac));

            set_text_if_changed(
                window,
                hc.name_label,
                &mut hc.last_name,
                SmolStr::new(engine.name(id).get(locale)),
            );
            let code = SmolStr::new(topic.code());
            if hc.last_code != code {
                hc.last_code = code.clone();
                hc.code_badge
                    .set_content(window, code, BadgeTone::Neutral, theme);
            }
            let sess_lbl = format_session_badge(sess, tr);
            if hc.last_sess != sess_lbl {
                hc.last_sess = sess_lbl.clone();
                hc.session_badge
                    .set_content(window, sess_lbl, session_badge_tone(sess), theme);
            }
            let cd = sess
                .seconds_until_next
                .map_or_else(|| SmolStr::new_static(""), format_countdown_hms);
            set_text_if_changed(window, hc.countdown_label, &mut hc.last_cd, cd);

            let (p_txt, c_txt, o_txt, pv_txt, g_txt, hl_txt, a_txt, r_txt, u_txt) =
                if engine.quota_status(id) == QuotaStatus::QuotaOverflow {
                    let badge = tr.text("widget.market_indices.quota_overflow_badge");
                    let dash = SmolStr::new_static("--");
                    (
                        badge,
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash,
                    )
                } else if let Some(q) = quote {
                    (
                        format_price(q.last_price, ac, dec),
                        format_smolstr!(
                            "{} ({})",
                            format_signed_change(q, ac, dec),
                            format_percent(q.change_percent())
                        ),
                        format_price(q.open_price, ac, dec),
                        format_price(q.prev_close_price, ac, dec),
                        format_open_gap(q, ac, dec),
                        format_smolstr!(
                            "{} / {}",
                            format_price(q.high_price, ac, dec),
                            format_price(q.low_price, ac, dec)
                        ),
                        format_amplitude(q, ac),
                        format_range_position(q),
                        format_clock_hhmmss(q.timestamp, offset),
                    )
                } else {
                    let dash = SmolStr::new_static("--");
                    (
                        tr.text("widget.market_indices.loading_quote"),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash.clone(),
                        dash,
                    )
                };
            set_text_if_changed(window, hc.price_label, &mut hc.last_price, p_txt);
            set_text_if_changed(window, hc.change_label, &mut hc.last_change, c_txt);
            window.set_text_color(hc.change_label, direction_text_color(dir, theme));
            set_text_if_changed(window, hc.open_val, &mut hc.last_open, o_txt);
            set_text_if_changed(window, hc.prev_val, &mut hc.last_prev, pv_txt);
            set_text_if_changed(window, hc.gap_val, &mut hc.last_gap, g_txt);
            set_text_if_changed(window, hc.hilo_val, &mut hc.last_hilo, hl_txt);
            set_text_if_changed(window, hc.amp_val, &mut hc.last_amp, a_txt);
            set_text_if_changed(window, hc.range_val, &mut hc.last_range, r_txt);
            set_text_if_changed(window, hc.updated_val, &mut hc.last_updated, u_txt);
        }

        let _ = window.merge_inherited_patch(
            hc.handle.root(),
            InheritedPatch {
                pointer_events: InheritValue::Value(false),
                visible: InheritValue::Value(true),
                ..Default::default()
            },
        );
        hc.handle.show_at_point(
            window,
            pending.pos,
            Some(LogicalSize::new(px(HOVER_CARD_W), px(220.0))),
            theme,
        );
        self.last_shown_hover = Some(next_shown);
    }

    pub fn open_context_menu(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        topic: &MarketIndexTopic,
        pos: LogicalPoint,
    ) {
        self.close_context_menu(window);
        self.pending_hover = None;
        self.hide_hover_card(window, theme);

        let is_pinned = engine.id_of(topic).is_some_and(|id| engine.is_pinned(id));
        let is_compared = config.compare_topics.contains(topic);
        let compare_full = !is_compared && config.compare_topics.len() >= MAX_COMPARE_SERIES;

        let pin_lbl = if is_pinned {
            tr.text("widget.market_indices.context.unpin")
        } else {
            tr.text("widget.market_indices.context.pin")
        };
        let cmp_lbl = if is_compared {
            tr.text("widget.market_indices.context.remove_compare")
        } else {
            tr.text("widget.market_indices.context.add_compare")
        };

        let entries = vec![
            MenuEntry::Item(
                MenuItem::new("inspect", tr.text("widget.market_indices.context.inspect"))
                    .icon(IconName::Info),
            ),
            MenuEntry::Item(MenuItem::new("pin", pin_lbl).icon(if is_pinned {
                IconName::PinSlash
            } else {
                IconName::Pin
            })),
            MenuEntry::Item(
                MenuItem::new("compare", cmp_lbl)
                    .icon(IconName::Activity)
                    .disabled(compare_full),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new(
                    "copy_code",
                    tr.text("widget.market_indices.context.copy_code"),
                )
                .icon(IconName::Copy),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "copy_summary",
                    tr.text("widget.market_indices.context.copy_summary"),
                )
                .icon(IconName::Copy),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new("remove", tr.text("widget.market_indices.context.remove"))
                    .icon(IconName::Trash)
                    .danger(true),
            ),
        ];

        let q = Rc::clone(&self.actions);
        let t = topic.clone();
        let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
        let handle = ContextMenu::new(entries).open_at(&mut ctx, pos, move |cmd| {
            let mut list = q.borrow_mut();
            match cmd.as_str() {
                "inspect" => list.push(ViewAction::InspectTopic(t.clone())),
                "pin" => list.push(ViewAction::TogglePin(t.clone())),
                "compare" => list.push(ViewAction::ToggleCompare(t.clone())),
                "copy_code" => list.push(ViewAction::CopyCode(t.clone())),
                "copy_summary" => list.push(ViewAction::CopySummary(t.clone())),
                "remove" => list.push(ViewAction::RemoveTopic(t.clone())),
                _ => {}
            }
        });
        self.context_menu = Some(handle);
    }

    pub fn close_context_menu(&mut self, window: &mut Window) {
        if let Some(m) = self.context_menu.take() {
            let _ = m.close(window);
        }
    }

    pub fn open_selector(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &MarketIndicesConfig,
        catalog: Option<&MarketIndicesCatalog>,
        session_limit: Option<u32>,
    ) {
        self.pending_hover = None;
        self.hide_hover_card(window, theme);
        self.close_context_menu(window);
        self.selector.open(
            window,
            theme,
            tr,
            config,
            catalog,
            session_limit,
            &self.actions,
        );
    }

    pub fn close_selector(&mut self, window: &mut Window) {
        self.selector.close(window);
    }

    pub fn handle_popup_dismissed(&mut self, pid: PopupId, window: &mut Window) -> bool {
        if self.selector.modal_id() == Some(pid) {
            self.selector.close(window);
            return true;
        }
        if self.inspector.modal_id() == Some(pid) {
            self.inspector.close(window);
            return true;
        }
        if self.context_menu.as_ref().is_some_and(|m| m.id() == pid) {
            self.context_menu = None;
            return true;
        }
        if self
            .overflow_popover
            .as_ref()
            .is_some_and(|p| p.id() == pid)
        {
            self.overflow_popover = None;
            return true;
        }
        false
    }

    fn toggle_overflow_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        config: &MarketIndicesConfig,
        filter: &crate::engine::MarketIndicesFilter,
        catalog: Option<&MarketIndicesCatalog>,
    ) {
        if let Some(pop) = self.overflow_popover.take() {
            window.dismiss_overlay(pop.id());
            return;
        }
        let mut cat_opts = vec![SelectOption::new(
            "all",
            tr.text("widget.market_indices.category_all"),
        )];
        let mut cat_sel = 0usize;
        if let Some(cat) = catalog {
            for (i, c) in cat.categories.iter().enumerate() {
                if filter.category.as_ref() == Some(&c.code) {
                    cat_sel = i + 1;
                }
                cat_opts.push(SelectOption::new(c.code.clone(), c.name.get(locale)));
            }
        }
        let status_opts: Vec<SelectOption> = StatusFilter::ALL
            .iter()
            .map(|s| SelectOption::new(s.label_key(), tr.text(s.label_key())))
            .collect();
        let status_sel = StatusFilter::ALL
            .iter()
            .position(|&s| s == filter.status)
            .unwrap_or(0);
        let dir_opts: Vec<SelectOption> = DirectionFilter::ALL
            .iter()
            .map(|d| SelectOption::new(d.label_key(), tr.text(d.label_key())))
            .collect();
        let dir_sel = DirectionFilter::ALL
            .iter()
            .position(|&d| d == filter.direction)
            .unwrap_or(0);
        let grp_lbl = tr.text("widget.market_indices.group_by_category");
        let grouped = config.group_by_category;
        let q_cat = Rc::clone(&self.actions);
        let q_st = Rc::clone(&self.actions);
        let q_dir = Rc::clone(&self.actions);
        let q_grp = Rc::clone(&self.actions);
        let q_dis = Rc::clone(&self.actions);
        let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(8.0)
            .width(px(240.0))
            .a11y_label(tr.text("widget.market_indices.filters"))
            .open_anchored(
                &mut ctx,
                self.overflow_btn.root(),
                move |c, root| {
                    let _ = Select::new(cat_opts, Some(cat_sel))
                        .size(ControlSize::Xs)
                        .mount_with(c, root, move |idx| {
                            let code = if idx == 0 {
                                None
                            } else {
                                Some(SmolStr::from(format!("__idx_{idx}")))
                            };
                            q_cat.borrow_mut().push(ViewAction::SetCategoryFilter(code));
                        });
                    let _ = Select::new(status_opts, Some(status_sel))
                        .size(ControlSize::Xs)
                        .mount_with(c, root, move |idx| {
                            let st = StatusFilter::ALL
                                .get(idx)
                                .copied()
                                .unwrap_or(StatusFilter::All);
                            q_st.borrow_mut().push(ViewAction::SetStatusFilter(st));
                        });
                    let _ = Select::new(dir_opts, Some(dir_sel))
                        .size(ControlSize::Xs)
                        .mount_with(c, root, move |idx| {
                            let df = DirectionFilter::ALL
                                .get(idx)
                                .copied()
                                .unwrap_or(DirectionFilter::All);
                            q_dir.borrow_mut().push(ViewAction::SetDirectionFilter(df));
                        });
                    let _ = Button::new(grp_lbl)
                        .tone(ButtonTone::Default)
                        .size(ControlSize::Xs)
                        .leading_icon(IconName::Layers)
                        .active(grouped)
                        .mount_with(c, root, move || {
                            q_grp.borrow_mut().push(ViewAction::ToggleGroupByCategory);
                        });
                },
                Some(Box::new(move |pid, _| {
                    q_dis.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );
        self.overflow_popover = Some(handle);
    }

    pub fn has_pending_hover_ready(&self, now_s: f64) -> bool {
        self.pending_hover
            .as_ref()
            .is_some_and(|p| now_s - p.entered_at_s >= HOVER_DEBOUNCE_S)
    }

    pub fn has_pending_dirty(&self, window: &Window) -> bool {
        let g = self.grid.take_dirty();
        let t = self.table.take_dirty();
        let c = self.compare.take_dirty(window);
        let i = self.inspector.take_dirty(window);
        let ov = self.overflow_filter_requested.get();
        g || t || c || i || ov
    }

    pub fn has_selector_dirty(&self) -> bool {
        self.selector.has_dirty()
    }

    pub fn category_code_at_select_index(
        catalog: Option<&MarketIndicesCatalog>,
        idx_tag: &str,
    ) -> Option<SmolStr> {
        let suffix = idx_tag.strip_prefix("__idx_")?;
        let idx: usize = suffix.parse().ok()?;
        let cat = catalog?;
        cat.categories
            .get(idx.checked_sub(1)?)
            .map(|c| c.code.clone())
    }

    pub fn grid(&self) -> &GridViewDom {
        &self.grid
    }

    pub fn grid_mut(&mut self) -> &mut GridViewDom {
        &mut self.grid
    }

    pub fn table(&self) -> &TableViewDom {
        &self.table
    }

    pub fn table_mut(&mut self) -> &mut TableViewDom {
        &mut self.table
    }

    pub fn heatmap(&self) -> &HeatmapViewDom {
        &self.heatmap
    }

    pub fn compare(&self) -> &CompareViewDom {
        &self.compare
    }

    pub fn compare_mut(&mut self) -> &mut CompareViewDom {
        &mut self.compare
    }

    pub fn inspector(&self) -> &InspectorDom {
        &self.inspector
    }

    pub fn inspector_mut(&mut self) -> &mut InspectorDom {
        &mut self.inspector
    }

    pub fn selector(&self) -> &SelectorModalDom {
        &self.selector
    }

    pub fn selector_mut(&mut self) -> &mut SelectorModalDom {
        &mut self.selector
    }

    pub fn hover_card_visible(&self) -> bool {
        self.hover_card.handle.is_visible()
    }

    pub fn hover_card_root(&self) -> NodeId {
        self.hover_card.handle.root()
    }

    pub fn quota_bar_visible(&self) -> bool {
        self.quota_visible
    }

    pub fn quota_trim_btn_node(&self) -> NodeId {
        self.quota_trim_btn.root()
    }

    pub fn empty_featured_btn_node(&self) -> NodeId {
        self.empty_featured_btn.root()
    }

    pub fn empty_reset_btn_node(&self) -> NodeId {
        self.empty_reset_btn.root()
    }

    pub fn footer_gainer_node(&self) -> NodeId {
        self.gainer_box
    }

    pub fn footer_loser_node(&self) -> NodeId {
        self.loser_box
    }

    pub fn add_btn_node(&self) -> NodeId {
        self.add_btn.root()
    }

    pub fn inspector_toggle_btn_node(&self) -> NodeId {
        self.inspector_toggle_btn.root()
    }

    pub fn header_tabs(&self) -> &TabBarHandle {
        &self.header_tabs
    }

    pub fn toolbar_tier(&self) -> ToolbarWidthTier {
        self.toolbar_tier
    }

    pub fn toolbar_root_node(&self) -> NodeId {
        self.toolbar_root
    }

    pub fn ratio_chart(&self) -> NodeId {
        self.ratio_chart
    }
}

const fn view_to_tab_idx(v: MarketIndicesView) -> usize {
    match v {
        MarketIndicesView::Grid => 0,
        MarketIndicesView::Table => 1,
        MarketIndicesView::Heatmap => 2,
        MarketIndicesView::Compare => 3,
    }
}

const fn tab_idx_to_view(idx: usize) -> MarketIndicesView {
    match idx {
        0 => MarketIndicesView::Grid,
        1 => MarketIndicesView::Table,
        2 => MarketIndicesView::Heatmap,
        _ => MarketIndicesView::Compare,
    }
}
