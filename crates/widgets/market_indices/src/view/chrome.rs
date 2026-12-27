use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{AlertBanner, AlertTone, RatioBar, RatioBarHandle},
        forms::SettingRow,
        input::{SearchInput, SearchInputHandle},
        overlay::{Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        select::{Select, SelectHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
        toggle::{Switch, SwitchHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{
        EventPhase, PopupAlign, PopupDismissHandler, PopupSide, Propagation, RoutedEvent,
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::{header::mount_leading_header, services::LanguageState};

use crate::{
    config::{CompareAxis, HeatmapSizing, MarketIndicesConfig, MarketIndicesView},
    engine::{DirectionFilter, MarketIndicesEngine, StatusFilter},
    format::format_compare_value,
    model::TopicIdx,
    view::{
        actions::{ActionSink, ViewAction, push_action},
        text_sync::set_text_content_shape_aware,
    },
};

const WIDE_TOOLBAR_BREAKPOINT_PX: f32 = 740.0;
const NARROW_TOOLBAR_BREAKPOINT_PX: f32 = 460.0;
const ICON_ONLY_CHOOSE_BREAKPOINT_PX: f32 = 420.0;
const GAINER_PILL_BREAKPOINT_PX: f32 = 540.0;
const LOSER_PILL_BREAKPOINT_PX: f32 = 640.0;

const SEARCH_W_WIDE_PX: f32 = 136.0;
const SEARCH_W_MEDIUM_PX: f32 = 112.0;
const SEARCH_W_NARROW_PX: f32 = 88.0;

const CATEGORY_SELECT_W_PX: f32 = 116.0;
const CATEGORY_POPUP_MIN_W_PX: f32 = 156.0;
const STATUS_SELECT_W_PX: f32 = 108.0;
const STATUS_POPUP_MIN_W_PX: f32 = 148.0;
const DIRECTION_SELECT_W_PX: f32 = 84.0;
const DIRECTION_POPUP_MIN_W_PX: f32 = 124.0;

const OVERFLOW_POPOVER_W_PX: f32 = 276.0;
const POPOVER_CONTROL_W_PX: f32 = 124.0;
const POPOVER_SELECT_MIN_W_PX: f32 = 152.0;

const RATIO_BAR_W_PX: f32 = 48.0;
const RATIO_BAR_H_PX: f32 = 4.0;
const MOVER_PILL_W_PX: f32 = 148.0;

struct OverflowPopoverState {
    handle: PopoverHandle,
    nested_selects: Vec<SelectHandle>,
    group_switch: Option<SwitchHandle>,
    group_checked: Rc<Cell<bool>>,
    collapse_btn: Option<ButtonHandle>,
}

pub struct ChromeDom {
    header_slot: NodeId,
    tab_bar: TabBarHandle,
    body_root: NodeId,
    toolbar_root: NodeId,
    choose_btn: ButtonHandle,
    search_input: SearchInputHandle,
    category_slot: NodeId,
    category_select: SelectHandle,
    status_slot: NodeId,
    status_select: SelectHandle,
    direction_slot: NodeId,
    direction_select: SelectHandle,
    reset_filter_slot: NodeId,
    reset_filter_btn: ButtonHandle,
    group_slot: NodeId,
    group_seg: SegmentedControlHandle,
    collapse_slot: NodeId,
    collapse_btn: ButtonHandle,
    heatmap_sizing_slot: NodeId,
    heatmap_sizing_seg: SegmentedControlHandle,
    compare_axis_slot: NodeId,
    compare_axis_seg: SegmentedControlHandle,
    overflow_slot: NodeId,
    overflow_btn: ButtonHandle,
    overflow_popover: Option<OverflowPopoverState>,
    quota_banner_slot: NodeId,
    content_host: NodeId,
    footer_root: NodeId,
    up_icon: NodeId,
    up_lbl: NodeId,
    flat_icon: NodeId,
    flat_lbl: NodeId,
    down_icon: NodeId,
    down_lbl: NodeId,
    ratio_bar: RatioBarHandle,
    top_gainer_pill: NodeId,
    top_gainer_lbl: NodeId,
    top_gainer_topic: Rc<Cell<Option<TopicIdx>>>,
    top_loser_pill: NodeId,
    top_loser_lbl: NodeId,
    top_loser_topic: Rc<Cell<Option<TopicIdx>>>,
    quota_lbl: NodeId,
    actions: ActionSink,
    dispatcher: Dispatcher,
    category_codes: Rc<RefCell<Vec<Option<SmolStr>>>>,
    cached_locale: Locale,
    last_search_w: f32,
    last_choose_icon_only: bool,
    last_overflow_visible: bool,
    last_quota_overflow: usize,
    last_quota_limit: u32,
    last_up_txt: SmolStr,
    last_flat_txt: SmolStr,
    last_down_txt: SmolStr,
    last_up_count: usize,
    last_flat_count: usize,
    last_down_count: usize,
    last_ratio: f32,
    last_gainer_key: Option<(TopicIdx, u64, Locale)>,
    last_loser_key: Option<(TopicIdx, u64, Locale)>,
    last_gainer_txt: SmolStr,
    last_loser_txt: SmolStr,
    last_quota_txt: SmolStr,
    last_quota_active: usize,
    last_quota_footer_limit: u32,
    last_quota_locale: Locale,
    last_gainer_visible: bool,
    last_loser_visible: bool,
    last_view: Option<MarketIndicesView>,
    last_status_idx: Option<usize>,
    last_dir_idx: Option<usize>,
    last_is_wide: Option<bool>,
    last_reset_visible: Option<bool>,
    last_group_visible: Option<bool>,
    last_group_by_category: Option<bool>,
    last_collapse_visible: Option<bool>,
    last_all_collapsed: Option<bool>,
    last_heatmap_visible: Option<bool>,
    last_heatmap_sizing: Option<HeatmapSizing>,
    last_compare_visible: Option<bool>,
    last_compare_axis: Option<CompareAxis>,
    last_overflow_filter_count: Option<usize>,
    last_overflow_active: Option<bool>,
    last_cat_fp: u64,
    last_cat_selected: Option<usize>,
}

impl ChromeDom {
    pub fn mount(
        header_slot: NodeId,
        body_slot: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &MarketIndicesConfig,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let tab_bar =
            mount_header_tab_bar(header_slot, ctx, lang, config.view, actions, dispatcher);

        ctx.clear_children(body_slot);
        let root_id = ctx.root();
        ctx.window.mark_layout_dirty(root_id);

        let sp = ctx.theme.spacing;
        let p = ctx.theme.palette;

        let body_root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let a_bw = Rc::clone(actions);
        let d_bw = dispatcher.clone();
        ctx.window.on_layout_change(body_root, move |geom, _| {
            push_action(
                &a_bw,
                &d_bw,
                ViewAction::BodyResized(geom.world_rect.size.width.0),
            );
        });

        let (toolbar_root, toolbar_row) = PaneToolbar::new()
            .justify_between(true)
            .mount(ctx, body_root);
        ctx.set_a11y(
            toolbar_row,
            accesskit::Role::Toolbar,
            lang.text("widget.market_indices.grid"),
            None,
        );

        let toolbar_left = ctx.mount_box(
            toolbar_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let choose_lbl = lang.text("widget.market_indices.choose");
        let a_ch = Rc::clone(actions);
        let d_ch = dispatcher.clone();
        let choose_btn = Button::icon(IconName::Plus, choose_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .inline_label(Some(choose_lbl.clone()))
            .tooltip(choose_lbl)
            .mount_with(ctx, toolbar_left, move || {
                push_action(&a_ch, &d_ch, ViewAction::OpenSelector);
            });

        let search_ph = lang.text("widget.market_indices.search_placeholder");
        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();
        let a_ss = Rc::clone(actions);
        let d_ss = dispatcher.clone();
        let search_input = SearchInput::new("")
            .placeholder(search_ph.clone())
            .size(ControlSize::Xs)
            .width(px(SEARCH_W_WIDE_PX))
            .a11y_label(search_ph)
            .mount_with(
                ctx,
                toolbar_left,
                move |q| push_action(&a_sc, &d_sc, ViewAction::SearchChanged(q)),
                move |q| push_action(&a_ss, &d_ss, ViewAction::SearchChanged(q)),
            );

        let category_codes: Rc<RefCell<Vec<Option<SmolStr>>>> = Rc::new(RefCell::new(vec![None]));
        let category_slot =
            ctx.mount_box(toolbar_left, slot_row_layout(true), VisualStyle::default());
        let a_cat = Rc::clone(actions);
        let d_cat = dispatcher.clone();
        let cc_ref = Rc::clone(&category_codes);
        let category_select = Select::new(
            vec![SelectOption::new(
                "all",
                lang.text("widget.market_indices.category_all"),
            )],
            Some(0),
        )
        .size(ControlSize::Xs)
        .width(px(CATEGORY_SELECT_W_PX))
        .popup_min_width(px(CATEGORY_POPUP_MIN_W_PX))
        .tooltip(lang.text("widget.market_indices.category"))
        .mount_with(ctx, category_slot, move |idx| {
            let code = cc_ref.borrow().get(idx).cloned().flatten();
            push_action(&a_cat, &d_cat, ViewAction::SetCategoryFilter(code));
        });

        let status_slot =
            ctx.mount_box(toolbar_left, slot_row_layout(true), VisualStyle::default());
        let a_st = Rc::clone(actions);
        let d_st = dispatcher.clone();
        let status_select = Select::new(build_status_options(lang), Some(0))
            .size(ControlSize::Xs)
            .width(px(STATUS_SELECT_W_PX))
            .popup_min_width(px(STATUS_POPUP_MIN_W_PX))
            .tooltip(lang.text("widget.market_indices.filter_status"))
            .mount_with(ctx, status_slot, move |idx| {
                let f = StatusFilter::ALL
                    .get(idx)
                    .copied()
                    .unwrap_or(StatusFilter::All);
                push_action(&a_st, &d_st, ViewAction::SetStatusFilter(f));
            });

        let direction_slot =
            ctx.mount_box(toolbar_left, slot_row_layout(true), VisualStyle::default());
        let a_dir = Rc::clone(actions);
        let d_dir = dispatcher.clone();
        let direction_select = Select::new(build_direction_options(lang), Some(0))
            .size(ControlSize::Xs)
            .width(px(DIRECTION_SELECT_W_PX))
            .popup_min_width(px(DIRECTION_POPUP_MIN_W_PX))
            .tooltip(lang.text("widget.market_indices.filter_direction"))
            .mount_with(ctx, direction_slot, move |idx| {
                let f = DirectionFilter::ALL
                    .get(idx)
                    .copied()
                    .unwrap_or(DirectionFilter::All);
                push_action(&a_dir, &d_dir, ViewAction::SetDirectionFilter(f));
            });

        let reset_filter_slot =
            ctx.mount_box(toolbar_left, slot_row_layout(false), VisualStyle::default());
        let reset_lbl = lang.text("widget.market_indices.reset_filters");
        let a_rst = Rc::clone(actions);
        let d_rst = dispatcher.clone();
        let reset_filter_btn = Button::icon(IconName::FilterOff, reset_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(reset_lbl)
            .mount_with(ctx, reset_filter_slot, move || {
                push_action(&a_rst, &d_rst, ViewAction::ResetFilters);
            });

        let group_slot = ctx.mount_box(
            toolbar_left,
            slot_row_layout(config.view != MarketIndicesView::Compare),
            VisualStyle::default(),
        );
        let group_seg = mount_group_seg(
            ctx,
            group_slot,
            lang,
            config.group_by_category,
            actions,
            dispatcher,
        );

        let collapse_visible = matches!(
            config.view,
            MarketIndicesView::Grid | MarketIndicesView::Table
        ) && config.group_by_category;
        let collapse_slot = ctx.mount_box(
            toolbar_left,
            slot_row_layout(collapse_visible),
            VisualStyle::default(),
        );
        let collapse_lbl = lang.text("widget.market_indices.collapse_all");
        let a_col = Rc::clone(actions);
        let d_col = dispatcher.clone();
        let collapse_btn = Button::icon(IconName::ArrowsInLineVertical, collapse_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(collapse_lbl)
            .mount_with(ctx, collapse_slot, move || {
                push_action(&a_col, &d_col, ViewAction::ToggleCollapseAll);
            });

        let heatmap_sizing_slot = ctx.mount_box(
            toolbar_left,
            slot_row_layout(config.view == MarketIndicesView::Heatmap),
            VisualStyle::default(),
        );
        let a_hm = Rc::clone(actions);
        let d_hm = dispatcher.clone();
        let heatmap_sizing_seg = SegmentedControl::new(
            build_heatmap_sizing_options(lang),
            heatmap_sizing_index(config.heatmap_sizing),
        )
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.market_indices.heatmap_sizing_label"))
        .mount_with(ctx, heatmap_sizing_slot, move |idx| {
            let s = HeatmapSizing::ALL
                .get(idx)
                .copied()
                .unwrap_or(HeatmapSizing::Equal);
            push_action(&a_hm, &d_hm, ViewAction::SetHeatmapSizing(s));
        });

        let compare_axis_slot = ctx.mount_box(
            toolbar_left,
            slot_row_layout(config.view == MarketIndicesView::Compare),
            VisualStyle::default(),
        );
        let a_cmp = Rc::clone(actions);
        let d_cmp = dispatcher.clone();
        let compare_axis_seg = SegmentedControl::new(
            build_compare_axis_options(lang),
            compare_axis_index(config.compare_axis),
        )
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.market_indices.compare_axis_label"))
        .mount_with(ctx, compare_axis_slot, move |idx| {
            let axis = CompareAxis::ALL
                .get(idx)
                .copied()
                .unwrap_or(CompareAxis::Clock);
            push_action(&a_cmp, &d_cmp, ViewAction::SetCompareAxis(axis));
        });

        let toolbar_right = ctx.mount_box(
            toolbar_row,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let overflow_slot = ctx.mount_box(
            toolbar_right,
            slot_row_layout(false),
            VisualStyle::default(),
        );
        let filters_lbl = lang.text("widget.market_indices.filters");
        let a_ov = Rc::clone(actions);
        let d_ov = dispatcher.clone();
        let overflow_btn = Button::icon(IconName::Sliders, filters_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .inline_label(None)
            .tabular(true)
            .tooltip(filters_lbl)
            .mount_with(ctx, overflow_slot, move || {
                push_action(&a_ov, &d_ov, ViewAction::ToggleOverflowPopover);
            });
        ctx.window
            .set_a11y_expanded(overflow_btn.root(), Some(false));

        let quota_banner_slot = ctx.mount_box(
            body_root,
            quota_banner_slot_layout(false),
            VisualStyle::default(),
        );

        let content_host = ctx.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let (footer_root, footer_left, footer_right) = PaneFooter::new().mount(ctx, body_root);
        ctx.set_layout_style(
            footer_left,
            LayoutStyle::default()
                .row()
                .height_percent(1.0)
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
        );
        ctx.set_layout_style(
            footer_right,
            LayoutStyle::default()
                .row()
                .height_percent(1.0)
                .align_center()
                .gap(sp.sm, px(0.0))
                .flex_shrink(0.0),
        );

        let group_lay = LayoutStyle::default()
            .row()
            .height_percent(1.0)
            .align_center()
            .gap(sp.xxs, px(0.0))
            .flex_shrink(0.0);

        let up_group = ctx.mount_box(footer_left, group_lay.clone(), VisualStyle::default());
        let up_icon = Icon::new(IconName::ArrowUp)
            .icon_size(IconSize::Xs)
            .color(p.market_up)
            .mount(ctx, up_group);
        ctx.window.set_pointer_transparent(up_icon, true);
        ctx.set_a11y_hidden(up_icon, true);
        let up_lbl = ctx.mount_text_styled(
            up_group,
            SmolStr::new_static("0"),
            footer_meta_style(&ctx.theme, p.market_up),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let flat_group = ctx.mount_box(footer_left, group_lay.clone(), VisualStyle::default());
        let flat_icon = Icon::new(IconName::Minus)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .mount(ctx, flat_group);
        ctx.window.set_pointer_transparent(flat_icon, true);
        ctx.set_a11y_hidden(flat_icon, true);
        let flat_lbl = ctx.mount_text_styled(
            flat_group,
            SmolStr::new_static("0"),
            footer_meta_style(&ctx.theme, p.text_muted),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let down_group = ctx.mount_box(footer_left, group_lay, VisualStyle::default());
        let down_icon = Icon::new(IconName::ArrowDown)
            .icon_size(IconSize::Xs)
            .color(p.market_down)
            .mount(ctx, down_group);
        ctx.window.set_pointer_transparent(down_icon, true);
        ctx.set_a11y_hidden(down_icon, true);
        let down_lbl = ctx.mount_text_styled(
            down_group,
            SmolStr::new_static("0"),
            footer_meta_style(&ctx.theme, p.market_down),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let ratio_wrap = ctx.mount_box(
            footer_left,
            LayoutStyle::default()
                .row()
                .width(px(RATIO_BAR_W_PX))
                .height_percent(1.0)
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let ratio_bar = RatioBar::new(0.5)
            .height(px(RATIO_BAR_H_PX))
            .mount(ctx, ratio_wrap);

        let top_gainer_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
        let top_loser_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));

        let (top_gainer_pill, top_gainer_lbl) = mount_mover_pill(
            ctx,
            footer_left,
            p.market_up,
            p.market_up_soft,
            Rc::clone(&top_gainer_topic),
            actions,
            dispatcher,
        );
        let (top_loser_pill, top_loser_lbl) = mount_mover_pill(
            ctx,
            footer_left,
            p.market_down,
            p.market_down_soft,
            Rc::clone(&top_loser_topic),
            actions,
            dispatcher,
        );

        let quota_lbl = ctx.mount_text_styled(
            footer_right,
            SmolStr::new_static(""),
            footer_meta_style(&ctx.theme, p.text_muted),
            LayoutStyle::default().flex_shrink(0.0),
        );

        Self {
            header_slot,
            tab_bar,
            body_root,
            toolbar_root,
            choose_btn,
            search_input,
            category_slot,
            category_select,
            status_slot,
            status_select,
            direction_slot,
            direction_select,
            reset_filter_slot,
            reset_filter_btn,
            group_slot,
            group_seg,
            collapse_slot,
            collapse_btn,
            heatmap_sizing_slot,
            heatmap_sizing_seg,
            compare_axis_slot,
            compare_axis_seg,
            overflow_slot,
            overflow_btn,
            overflow_popover: None,
            quota_banner_slot,
            content_host,
            footer_root,
            up_icon,
            up_lbl,
            flat_icon,
            flat_lbl,
            down_icon,
            down_lbl,
            ratio_bar,
            top_gainer_pill,
            top_gainer_lbl,
            top_gainer_topic,
            top_loser_pill,
            top_loser_lbl,
            top_loser_topic,
            quota_lbl,
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
            category_codes,
            cached_locale: lang.current(),
            last_search_w: SEARCH_W_WIDE_PX,
            last_choose_icon_only: false,
            last_overflow_visible: false,
            last_quota_overflow: 0,
            last_quota_limit: u32::MAX,
            last_up_txt: SmolStr::new_static("0"),
            last_flat_txt: SmolStr::new_static("0"),
            last_down_txt: SmolStr::new_static("0"),
            last_up_count: usize::MAX,
            last_flat_count: usize::MAX,
            last_down_count: usize::MAX,
            last_ratio: -1.0,
            last_gainer_key: None,
            last_loser_key: None,
            last_gainer_txt: SmolStr::new_static(""),
            last_loser_txt: SmolStr::new_static(""),
            last_quota_txt: SmolStr::new_static(""),
            last_quota_active: usize::MAX,
            last_quota_footer_limit: u32::MAX,
            last_quota_locale: lang.current(),
            last_gainer_visible: false,
            last_loser_visible: false,
            last_view: None,
            last_status_idx: None,
            last_dir_idx: None,
            last_is_wide: None,
            last_reset_visible: None,
            last_group_visible: None,
            last_group_by_category: None,
            last_collapse_visible: None,
            last_all_collapsed: None,
            last_heatmap_visible: None,
            last_heatmap_sizing: None,
            last_compare_visible: None,
            last_compare_axis: None,
            last_overflow_filter_count: None,
            last_overflow_active: None,
            last_cat_fp: 0,
            last_cat_selected: None,
        }
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn content_host(&self) -> NodeId {
        self.content_host
    }

    pub fn choose_btn_node(&self) -> NodeId {
        self.choose_btn.root()
    }

    pub const fn tab_bar(&self) -> &TabBarHandle {
        &self.tab_bar
    }

    pub const fn search_input(&self) -> &SearchInputHandle {
        &self.search_input
    }

    pub fn overflow_btn_node(&self) -> NodeId {
        self.overflow_btn.root()
    }

    pub const fn is_overflow_open(&self) -> bool {
        self.overflow_popover.is_some()
    }

    pub const fn toolbar_root(&self) -> NodeId {
        self.toolbar_root
    }

    pub const fn footer_root(&self) -> NodeId {
        self.footer_root
    }

    pub fn needs_width_sync(&self, prev_w: f32, next_w: f32) -> bool {
        if next_w >= WIDE_TOOLBAR_BREAKPOINT_PX && self.overflow_popover.is_some() {
            return true;
        }
        let prev_wide = prev_w <= 1.0 || prev_w >= WIDE_TOOLBAR_BREAKPOINT_PX;
        let next_wide = next_w <= 1.0 || next_w >= WIDE_TOOLBAR_BREAKPOINT_PX;
        let prev_narrow = prev_w > 1.0 && prev_w < NARROW_TOOLBAR_BREAKPOINT_PX;
        let next_narrow = next_w > 1.0 && next_w < NARROW_TOOLBAR_BREAKPOINT_PX;
        let prev_icon_only = prev_w > 1.0 && prev_w < ICON_ONLY_CHOOSE_BREAKPOINT_PX;
        let next_icon_only = next_w > 1.0 && next_w < ICON_ONLY_CHOOSE_BREAKPOINT_PX;
        let prev_gainer = prev_w <= 1.0 || prev_w >= GAINER_PILL_BREAKPOINT_PX;
        let next_gainer = next_w <= 1.0 || next_w >= GAINER_PILL_BREAKPOINT_PX;
        let prev_loser = prev_w <= 1.0 || prev_w >= LOSER_PILL_BREAKPOINT_PX;
        let next_loser = next_w <= 1.0 || next_w >= LOSER_PILL_BREAKPOINT_PX;
        prev_wide != next_wide
            || prev_narrow != next_narrow
            || prev_icon_only != next_icon_only
            || prev_gainer != next_gainer
            || prev_loser != next_loser
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        body_w: f32,
    ) {
        let locale = lang.current();
        let locale_changed = self.cached_locale != locale;
        let view = engine.config.view;

        if self.last_view != Some(view) {
            self.last_view = Some(view);
            self.tab_bar
                .set_active(ctx.window, view_index(view), &ctx.theme);
        }

        if body_w >= WIDE_TOOLBAR_BREAKPOINT_PX && self.overflow_popover.is_some() {
            self.dismiss_overflow_popover(ctx.window, &ctx.theme);
        }

        let is_wide = body_w <= 1.0 || body_w >= WIDE_TOOLBAR_BREAKPOINT_PX;
        let is_narrow = body_w > 1.0 && body_w < NARROW_TOOLBAR_BREAKPOINT_PX;
        let icon_only_choose = body_w > 1.0 && body_w < ICON_ONLY_CHOOSE_BREAKPOINT_PX;

        if self.last_choose_icon_only != icon_only_choose || locale_changed {
            self.last_choose_icon_only = icon_only_choose;
            let choose_lbl = lang.text("widget.market_indices.choose");
            let next_inline = (!icon_only_choose).then(|| choose_lbl.clone());
            self.choose_btn
                .set_inline_label(ctx.window, next_inline, &ctx.theme);
            ctx.window
                .set_a11y_label(self.choose_btn.root(), choose_lbl.clone());
            ctx.window
                .set_tooltip(self.choose_btn.root(), Some(choose_lbl));
        }

        let want_search_w = if is_wide {
            SEARCH_W_WIDE_PX
        } else if is_narrow {
            SEARCH_W_NARROW_PX
        } else {
            SEARCH_W_MEDIUM_PX
        };
        if (self.last_search_w - want_search_w).abs() > 0.5
            && let Some(mut lay) = ctx.window.layout_style(self.search_input.root())
        {
            lay = lay.width(px(want_search_w));
            let _ = ctx.window.set_layout_style(self.search_input.root(), lay);
            self.last_search_w = want_search_w;
        }
        if self.search_input.value(ctx.window).as_str() != engine.search_query() {
            self.search_input
                .set_value(ctx.window, engine.search_query(), false);
        }

        self.sync_category_options(ctx.window, &ctx.theme, lang, engine, locale_changed);

        let status_idx = StatusFilter::ALL
            .iter()
            .position(|&s| s == engine.status_filter())
            .unwrap_or(0);
        if self.last_status_idx != Some(status_idx) {
            self.last_status_idx = Some(status_idx);
            self.status_select
                .set_selected(ctx.window, Some(status_idx), &ctx.theme);
        }

        let dir_idx = DirectionFilter::ALL
            .iter()
            .position(|&d| d == engine.direction_filter())
            .unwrap_or(0);
        if self.last_dir_idx != Some(dir_idx) {
            self.last_dir_idx = Some(dir_idx);
            self.direction_select
                .set_selected(ctx.window, Some(dir_idx), &ctx.theme);
        }

        let has_active_filter = engine.has_active_filter();
        if self.last_is_wide != Some(is_wide) {
            self.last_is_wide = Some(is_wide);
            let _ = ctx
                .window
                .set_layout_style(self.category_slot, slot_row_layout(is_wide));
            let _ = ctx
                .window
                .set_layout_style(self.status_slot, slot_row_layout(is_wide));
            let _ = ctx
                .window
                .set_layout_style(self.direction_slot, slot_row_layout(is_wide));
        }
        let show_reset = is_wide && has_active_filter;
        if self.last_reset_visible != Some(show_reset) {
            self.last_reset_visible = Some(show_reset);
            let _ = ctx
                .window
                .set_layout_style(self.reset_filter_slot, slot_row_layout(show_reset));
        }

        let show_group_inline = !is_narrow && view != MarketIndicesView::Compare;
        if self.last_group_visible != Some(show_group_inline) {
            self.last_group_visible = Some(show_group_inline);
            let _ = ctx
                .window
                .set_layout_style(self.group_slot, slot_row_layout(show_group_inline));
        }
        if self.last_group_by_category != Some(engine.config.group_by_category) {
            self.last_group_by_category = Some(engine.config.group_by_category);
            self.group_seg.set_selected(
                ctx.window,
                usize::from(!engine.config.group_by_category),
                &ctx.theme,
            );
        }

        let show_collapse_inline = !is_narrow
            && matches!(view, MarketIndicesView::Grid | MarketIndicesView::Table)
            && engine.config.group_by_category;
        if self.last_collapse_visible != Some(show_collapse_inline) {
            self.last_collapse_visible = Some(show_collapse_inline);
            let _ = ctx
                .window
                .set_layout_style(self.collapse_slot, slot_row_layout(show_collapse_inline));
        }
        let all_collapsed = engine.are_all_categories_collapsed();
        let collapse_icon = if all_collapsed {
            IconName::ArrowsOutLineVertical
        } else {
            IconName::ArrowsInLineVertical
        };
        let collapse_changed = self.last_all_collapsed != Some(all_collapsed) || locale_changed;
        let mut collapse_tip_cache = None;
        if collapse_changed {
            self.last_all_collapsed = Some(all_collapsed);
            let collapse_tip = lang.text(if all_collapsed {
                "widget.market_indices.expand_all"
            } else {
                "widget.market_indices.collapse_all"
            });
            self.collapse_btn
                .set_icon(ctx.window, collapse_icon, &ctx.theme);
            ctx.window
                .set_a11y_label(self.collapse_btn.root(), collapse_tip.clone());
            ctx.window
                .set_tooltip(self.collapse_btn.root(), Some(collapse_tip.clone()));
            collapse_tip_cache = Some(collapse_tip);
        }

        let show_heatmap = view == MarketIndicesView::Heatmap;
        if self.last_heatmap_visible != Some(show_heatmap) {
            self.last_heatmap_visible = Some(show_heatmap);
            let _ = ctx
                .window
                .set_layout_style(self.heatmap_sizing_slot, slot_row_layout(show_heatmap));
        }
        if self.last_heatmap_sizing != Some(engine.config.heatmap_sizing) {
            self.last_heatmap_sizing = Some(engine.config.heatmap_sizing);
            self.heatmap_sizing_seg.set_selected(
                ctx.window,
                heatmap_sizing_index(engine.config.heatmap_sizing),
                &ctx.theme,
            );
        }

        let show_compare = view == MarketIndicesView::Compare;
        if self.last_compare_visible != Some(show_compare) {
            self.last_compare_visible = Some(show_compare);
            let _ = ctx
                .window
                .set_layout_style(self.compare_axis_slot, slot_row_layout(show_compare));
        }
        if self.last_compare_axis != Some(engine.config.compare_axis) {
            self.last_compare_axis = Some(engine.config.compare_axis);
            self.compare_axis_seg.set_selected(
                ctx.window,
                compare_axis_index(engine.config.compare_axis),
                &ctx.theme,
            );
        }

        let show_overflow = !is_wide;
        if self.last_overflow_visible != show_overflow {
            self.last_overflow_visible = show_overflow;
            let _ = ctx
                .window
                .set_layout_style(self.overflow_slot, slot_row_layout(show_overflow));
        }
        let filter_count = engine.active_filter_count();
        if self.last_overflow_filter_count != Some(filter_count) {
            self.last_overflow_filter_count = Some(filter_count);
            let badge_lbl = (filter_count > 0).then(|| format_smolstr!("{filter_count}"));
            self.overflow_btn
                .set_inline_label(ctx.window, badge_lbl, &ctx.theme);
        }
        let overflow_active = self.overflow_popover.is_some() || filter_count > 0;
        if self.last_overflow_active != Some(overflow_active) {
            self.last_overflow_active = Some(overflow_active);
            self.overflow_btn
                .set_active(ctx.window, overflow_active, &ctx.theme);
        }

        if let Some(pop) = self.overflow_popover.as_mut() {
            if let Some(cat_sel) = pop.nested_selects.first_mut() {
                let cat_idx = engine.category_filter().map_or(0, |c| usize::from(c.0) + 1);
                cat_sel.set_selected(ctx.window, Some(cat_idx), &ctx.theme);
            }
            if let Some(st_sel) = pop.nested_selects.get_mut(1) {
                st_sel.set_selected(ctx.window, Some(status_idx), &ctx.theme);
            }
            if let Some(dir_sel) = pop.nested_selects.get_mut(2) {
                dir_sel.set_selected(ctx.window, Some(dir_idx), &ctx.theme);
            }
            if let Some(sw) = pop.group_switch.as_mut() {
                pop.group_checked.set(engine.config.group_by_category);
                sw.set_checked(ctx.window, engine.config.group_by_category, &ctx.theme);
            }
            if let Some(btn) = pop.collapse_btn.as_mut() {
                let tip = collapse_tip_cache.unwrap_or_else(|| {
                    lang.text(if all_collapsed {
                        "widget.market_indices.expand_all"
                    } else {
                        "widget.market_indices.collapse_all"
                    })
                });
                btn.set_label(ctx.window, tip);
                btn.set_icon(ctx.window, collapse_icon, &ctx.theme);
            }
        }

        self.sync_quota_banner(ctx, lang, engine, locale_changed);
        self.sync_footer_only(ctx.window, &ctx.theme, lang, engine, body_w);
        self.cached_locale = locale;
    }

    pub fn sync_footer_only(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        body_w: f32,
    ) {
        let breadth = engine.breadth();
        let p = theme.palette;
        let locale = lang.current();

        if self.last_up_count != breadth.up {
            self.last_up_count = breadth.up;
            let up_txt = format_smolstr!("{}", breadth.up);
            set_text_content_shape_aware(
                window,
                self.up_lbl,
                &mut self.last_up_txt,
                up_txt,
                footer_meta_style(theme, p.market_up),
                false,
            );
        }

        if self.last_flat_count != breadth.flat {
            self.last_flat_count = breadth.flat;
            let flat_txt = format_smolstr!("{}", breadth.flat);
            set_text_content_shape_aware(
                window,
                self.flat_lbl,
                &mut self.last_flat_txt,
                flat_txt,
                footer_meta_style(theme, p.text_muted),
                false,
            );
        }

        if self.last_down_count != breadth.down {
            self.last_down_count = breadth.down;
            let down_txt = format_smolstr!("{}", breadth.down);
            set_text_content_shape_aware(
                window,
                self.down_lbl,
                &mut self.last_down_txt,
                down_txt,
                footer_meta_style(theme, p.market_down),
                false,
            );
        }

        if (breadth.up_ratio - self.last_ratio).abs() > 1e-5 {
            self.last_ratio = breadth.up_ratio;
            self.ratio_bar.set_ratio(window, breadth.up_ratio);
        }

        let show_gainer =
            breadth.top_gainer.is_some() && (body_w <= 1.0 || body_w >= GAINER_PILL_BREAKPOINT_PX);
        self.top_gainer_topic
            .set(breadth.top_gainer.map(|(t, _)| t));
        if show_gainer && let Some((topic, val)) = breadth.top_gainer {
            if !self.last_gainer_visible {
                self.last_gainer_visible = true;
                let _ = window.set_layout_style(
                    self.top_gainer_pill,
                    mover_pill_layout(true, theme.spacing.xs),
                );
            }
            let key = (topic, val.to_bits(), locale);
            if self.last_gainer_key != Some(key)
                && let Some(rec) = engine.topic(topic)
            {
                self.last_gainer_key = Some(key);
                let change_s = format_compare_value(val, rec.asset_class);
                let txt = lang.translate().format(
                    "widget.market_indices.footer.top_gainer",
                    &[("code", &rec.code), ("change", &change_s)],
                );
                if self.last_gainer_txt != txt {
                    self.last_gainer_txt = txt.clone();
                    window.set_text_paint_only(self.top_gainer_lbl, txt.clone());
                    window.set_a11y_label(self.top_gainer_pill, txt);
                }
            }
        } else if self.last_gainer_visible {
            self.last_gainer_visible = false;
            let _ = window.set_layout_style(
                self.top_gainer_pill,
                mover_pill_layout(false, theme.spacing.xs),
            );
        }

        let show_loser =
            breadth.top_loser.is_some() && (body_w <= 1.0 || body_w >= LOSER_PILL_BREAKPOINT_PX);
        self.top_loser_topic.set(breadth.top_loser.map(|(t, _)| t));
        if show_loser && let Some((topic, val)) = breadth.top_loser {
            if !self.last_loser_visible {
                self.last_loser_visible = true;
                let _ = window.set_layout_style(
                    self.top_loser_pill,
                    mover_pill_layout(true, theme.spacing.xs),
                );
            }
            let key = (topic, val.to_bits(), locale);
            if self.last_loser_key != Some(key)
                && let Some(rec) = engine.topic(topic)
            {
                self.last_loser_key = Some(key);
                let change_s = format_compare_value(val, rec.asset_class);
                let txt = lang.translate().format(
                    "widget.market_indices.footer.top_loser",
                    &[("code", &rec.code), ("change", &change_s)],
                );
                if self.last_loser_txt != txt {
                    self.last_loser_txt = txt.clone();
                    window.set_text_paint_only(self.top_loser_lbl, txt.clone());
                    window.set_a11y_label(self.top_loser_pill, txt);
                }
            }
        } else if self.last_loser_visible {
            self.last_loser_visible = false;
            let _ = window.set_layout_style(
                self.top_loser_pill,
                mover_pill_layout(false, theme.spacing.xs),
            );
        }

        if self.last_quota_active != breadth.active_count
            || self.last_quota_footer_limit != breadth.session_limit
            || self.last_quota_locale != locale
        {
            self.last_quota_active = breadth.active_count;
            self.last_quota_footer_limit = breadth.session_limit;
            self.last_quota_locale = locale;
            let active_s = format_smolstr!("{}", breadth.active_count);
            let limit_s = format_smolstr!("{}", breadth.session_limit);
            let quota_txt = lang.translate().format(
                "widget.market_indices.footer.active_quota",
                &[("active", &active_s), ("limit", &limit_s)],
            );
            if self.last_quota_txt != quota_txt {
                self.last_quota_txt = quota_txt.clone();
                let _ = window.set_text(self.quota_lbl, quota_txt);
            }
        }
    }

    pub fn toggle_overflow_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        body_w: f32,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) {
        if self.overflow_popover.is_some() {
            self.dismiss_overflow_popover(ctx.window, &ctx.theme);
            return;
        }

        let a_dis = Rc::clone(actions);
        let d_dis = dispatcher.clone();
        let on_dismiss: PopupDismissHandler = Box::new(move |_pid, _win| {
            push_action(&a_dis, &d_dis, ViewAction::OverflowPopoverDismissed);
        });

        let sp = ctx.theme.spacing;
        let p = ctx.theme.palette;
        let mut nested_selects = Vec::with_capacity(3);
        let mut group_switch = None;
        let group_checked = Rc::new(Cell::new(engine.config.group_by_category));
        let mut collapse_btn_out = None;

        let is_narrow = body_w > 1.0 && body_w < NARROW_TOOLBAR_BREAKPOINT_PX;
        let view = engine.config.view;
        let anchor = self.overflow_btn.root();

        let (cat_opts, cat_codes) = build_category_options(lang, engine);
        *self.category_codes.borrow_mut() = cat_codes;
        let cat_selected = engine.category_filter().map_or(0, |c| usize::from(c.0) + 1);
        let status_selected = StatusFilter::ALL
            .iter()
            .position(|&s| s == engine.status_filter())
            .unwrap_or(0);
        let dir_selected = DirectionFilter::ALL
            .iter()
            .position(|&d| d == engine.direction_filter())
            .unwrap_or(0);

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(OVERFLOW_POPOVER_W_PX))
            .a11y_label(lang.text("widget.market_indices.filters"))
            .open_anchored(
                ctx,
                anchor,
                |c, panel| {
                    c.mount_text(
                        panel,
                        lang.text("widget.market_indices.filters"),
                        TextRole::SectionTitle,
                        p.text_primary,
                        LayoutStyle::default(),
                    );

                    let cc_ref = Rc::clone(&self.category_codes);
                    let a_cat = Rc::clone(actions);
                    let d_cat = dispatcher.clone();
                    let (_, cat_sel) = SettingRow::new(lang.text("widget.market_indices.category"))
                        .control_width(px(POPOVER_CONTROL_W_PX))
                        .mount_with(c, panel, |c2, slot| {
                            Select::new(cat_opts, Some(cat_selected))
                                .size(ControlSize::Xs)
                                .width(px(POPOVER_CONTROL_W_PX))
                                .popup_min_width(px(POPOVER_SELECT_MIN_W_PX))
                                .mount_with(c2, slot, move |idx| {
                                    let code = cc_ref.borrow().get(idx).cloned().flatten();
                                    push_action(
                                        &a_cat,
                                        &d_cat,
                                        ViewAction::SetCategoryFilter(code),
                                    );
                                })
                        });
                    nested_selects.push(cat_sel);

                    let a_st = Rc::clone(actions);
                    let d_st = dispatcher.clone();
                    let (_, st_sel) =
                        SettingRow::new(lang.text("widget.market_indices.filter_status"))
                            .control_width(px(POPOVER_CONTROL_W_PX))
                            .mount_with(c, panel, |c2, slot| {
                                Select::new(build_status_options(lang), Some(status_selected))
                                    .size(ControlSize::Xs)
                                    .width(px(POPOVER_CONTROL_W_PX))
                                    .popup_min_width(px(POPOVER_SELECT_MIN_W_PX))
                                    .mount_with(c2, slot, move |idx| {
                                        let f = StatusFilter::ALL
                                            .get(idx)
                                            .copied()
                                            .unwrap_or(StatusFilter::All);
                                        push_action(&a_st, &d_st, ViewAction::SetStatusFilter(f));
                                    })
                            });
                    nested_selects.push(st_sel);

                    let a_dir = Rc::clone(actions);
                    let d_dir = dispatcher.clone();
                    let (_, dir_sel) =
                        SettingRow::new(lang.text("widget.market_indices.filter_direction"))
                            .control_width(px(POPOVER_CONTROL_W_PX))
                            .mount_with(c, panel, |c2, slot| {
                                Select::new(build_direction_options(lang), Some(dir_selected))
                                    .size(ControlSize::Xs)
                                    .width(px(POPOVER_CONTROL_W_PX))
                                    .popup_min_width(px(POPOVER_SELECT_MIN_W_PX))
                                    .mount_with(c2, slot, move |idx| {
                                        let f = DirectionFilter::ALL
                                            .get(idx)
                                            .copied()
                                            .unwrap_or(DirectionFilter::All);
                                        push_action(
                                            &a_dir,
                                            &d_dir,
                                            ViewAction::SetDirectionFilter(f),
                                        );
                                    })
                            });
                    nested_selects.push(dir_sel);

                    if engine.has_active_filter() {
                        let a_rst = Rc::clone(actions);
                        let d_rst = dispatcher.clone();
                        Button::new(lang.text("widget.market_indices.reset_filters"))
                            .leading_icon(IconName::FilterOff)
                            .tone(ButtonTone::Default)
                            .size(ControlSize::Xs)
                            .full_width(true)
                            .mount_with(c, panel, move || {
                                push_action(&a_rst, &d_rst, ViewAction::ResetFilters);
                            });
                    }

                    if is_narrow && view != MarketIndicesView::Compare {
                        Separator::horizontal().margin(sp.xxs).mount(c, panel);
                        let grp_lbl = lang.text("widget.market_indices.group_by_category");
                        let a_grp = Rc::clone(actions);
                        let d_grp = dispatcher.clone();
                        let grp_chk = Rc::clone(&group_checked);
                        let (_, sw) =
                            SettingRow::new(grp_lbl.clone()).mount_with(c, panel, |c2, slot| {
                                let s = Switch::new(engine.config.group_by_category)
                                    .size(ControlSize::Sm)
                                    .mount_with(c2, slot, move || {
                                        let next = !grp_chk.get();
                                        grp_chk.set(next);
                                        push_action(
                                            &a_grp,
                                            &d_grp,
                                            ViewAction::SetGroupByCategory(next),
                                        );
                                    });
                                c2.window.set_a11y_label(s.root(), grp_lbl);
                                s
                            });
                        group_switch = Some(sw);

                        if matches!(view, MarketIndicesView::Grid | MarketIndicesView::Table)
                            && engine.config.group_by_category
                        {
                            let all_collapsed = engine.are_all_categories_collapsed();
                            let icon = if all_collapsed {
                                IconName::ArrowsOutLineVertical
                            } else {
                                IconName::ArrowsInLineVertical
                            };
                            let lbl = lang.text(if all_collapsed {
                                "widget.market_indices.expand_all"
                            } else {
                                "widget.market_indices.collapse_all"
                            });
                            let a_col = Rc::clone(actions);
                            let d_col = dispatcher.clone();
                            let col_btn = Button::new(lbl)
                                .leading_icon(icon)
                                .tone(ButtonTone::Default)
                                .size(ControlSize::Xs)
                                .full_width(true)
                                .mount_with(c, panel, move || {
                                    push_action(&a_col, &d_col, ViewAction::ToggleCollapseAll);
                                });
                            collapse_btn_out = Some(col_btn);
                        }
                    }
                },
                Some(on_dismiss),
            );

        self.overflow_popover = Some(OverflowPopoverState {
            handle,
            nested_selects,
            group_switch,
            group_checked,
            collapse_btn: collapse_btn_out,
        });
        ctx.window
            .set_a11y_expanded(self.overflow_btn.root(), Some(true));
        self.overflow_btn.set_active(ctx.window, true, &ctx.theme);
    }

    pub fn handle_overflow_dismissed(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        engine: &MarketIndicesEngine,
    ) {
        if let Some(mut state) = self.overflow_popover.take() {
            for sel in &mut state.nested_selects {
                sel.close(window);
            }
        }
        window.set_a11y_expanded(self.overflow_btn.root(), Some(false));
        let active = engine.active_filter_count() > 0;
        self.overflow_btn.set_active(window, active, theme);
    }

    pub fn dismiss_overflow_popover(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(mut state) = self.overflow_popover.take() {
            for sel in &mut state.nested_selects {
                sel.close(window);
            }
            state.handle.dismiss(window);
        }
        window.set_a11y_expanded(self.overflow_btn.root(), Some(false));
        self.overflow_btn.set_active(window, false, theme);
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        body_w: f32,
    ) {
        self.dismiss_overflow_popover(ctx.window, &ctx.theme);

        self.tab_bar = mount_header_tab_bar(
            self.header_slot,
            ctx,
            lang,
            engine.config.view,
            &self.actions,
            &self.dispatcher,
        );

        let choose_lbl = lang.text("widget.market_indices.choose");
        self.choose_btn.set_label(ctx.window, choose_lbl.clone());
        self.choose_btn.sync_theme(ctx.window, &ctx.theme);
        ctx.window
            .set_tooltip(self.choose_btn.root(), Some(choose_lbl));

        let search_ph = lang.text("widget.market_indices.search_placeholder");
        self.search_input
            .set_placeholder(ctx.window, search_ph.as_str(), &ctx.theme);
        ctx.window
            .set_a11y_label(self.search_input.root(), search_ph);

        self.sync_category_options(ctx.window, &ctx.theme, lang, engine, true);

        let status_idx = StatusFilter::ALL
            .iter()
            .position(|&s| s == engine.status_filter())
            .unwrap_or(0);
        self.status_select.set_options(
            ctx.window,
            build_status_options(lang),
            Some(status_idx),
            &ctx.theme,
        );
        ctx.window.set_tooltip(
            self.status_select.root(),
            Some(lang.text("widget.market_indices.filter_status")),
        );

        let dir_idx = DirectionFilter::ALL
            .iter()
            .position(|&d| d == engine.direction_filter())
            .unwrap_or(0);
        self.direction_select.set_options(
            ctx.window,
            build_direction_options(lang),
            Some(dir_idx),
            &ctx.theme,
        );
        ctx.window.set_tooltip(
            self.direction_select.root(),
            Some(lang.text("widget.market_indices.filter_direction")),
        );

        let reset_lbl = lang.text("widget.market_indices.reset_filters");
        self.reset_filter_btn
            .set_label(ctx.window, reset_lbl.clone());
        self.reset_filter_btn.sync_theme(ctx.window, &ctx.theme);
        ctx.window
            .set_tooltip(self.reset_filter_btn.root(), Some(reset_lbl));

        self.group_seg = mount_group_seg(
            ctx,
            self.group_slot,
            lang,
            engine.config.group_by_category,
            &self.actions,
            &self.dispatcher,
        );

        self.collapse_btn.sync_theme(ctx.window, &ctx.theme);

        let hm_labels: Vec<SmolStr> = HeatmapSizing::ALL
            .iter()
            .map(|s| lang.text(s.i18n_key()))
            .collect();
        self.heatmap_sizing_seg.set_labels(ctx.window, &hm_labels);
        self.heatmap_sizing_seg.sync_theme(ctx.window, &ctx.theme);

        let cmp_labels: Vec<SmolStr> = CompareAxis::ALL
            .iter()
            .map(|a| lang.text(a.i18n_key()))
            .collect();
        self.compare_axis_seg.set_labels(ctx.window, &cmp_labels);
        self.compare_axis_seg.sync_theme(ctx.window, &ctx.theme);

        let filters_lbl = lang.text("widget.market_indices.filters");
        self.overflow_btn.set_label(ctx.window, filters_lbl.clone());
        self.overflow_btn.sync_theme(ctx.window, &ctx.theme);
        ctx.window
            .set_tooltip(self.overflow_btn.root(), Some(filters_lbl));

        let p = ctx.theme.palette;
        let ratio_children = ctx.window.children(self.ratio_bar.root());
        if let (Some(&up_bar), Some(&down_bar)) = (ratio_children.first(), ratio_children.get(1)) {
            let _ = ctx
                .window
                .set_visual_style(up_bar, VisualStyle::default().with_background(p.market_up));
            let _ = ctx.window.set_visual_style(
                down_bar,
                VisualStyle::default().with_background(p.market_down),
            );
        }

        Icon::new(IconName::ArrowUp)
            .icon_size(IconSize::Xs)
            .color(p.market_up)
            .update_node(ctx.window, self.up_icon, p.market_up);
        Icon::new(IconName::Minus)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(ctx.window, self.flat_icon, p.text_muted);
        Icon::new(IconName::ArrowDown)
            .icon_size(IconSize::Xs)
            .color(p.market_down)
            .update_node(ctx.window, self.down_icon, p.market_down);

        ctx.window.set_text_content(
            self.up_lbl,
            TextContent::styled(
                self.last_up_txt.clone(),
                footer_meta_style(&ctx.theme, p.market_up),
            ),
        );
        ctx.window.set_text_content(
            self.flat_lbl,
            TextContent::styled(
                self.last_flat_txt.clone(),
                footer_meta_style(&ctx.theme, p.text_muted),
            ),
        );
        ctx.window.set_text_content(
            self.down_lbl,
            TextContent::styled(
                self.last_down_txt.clone(),
                footer_meta_style(&ctx.theme, p.market_down),
            ),
        );

        let r = ctx.theme.radius.base;
        let _ = ctx.window.set_visual_style(
            self.top_gainer_pill,
            VisualStyle::default()
                .with_background(p.market_up_soft)
                .with_radius(r),
        );
        ctx.window.set_text_content(
            self.top_gainer_lbl,
            TextContent::styled(
                self.last_gainer_txt.clone(),
                footer_pill_style(&ctx.theme, p.market_up),
            ),
        );
        let _ = ctx.window.set_visual_style(
            self.top_loser_pill,
            VisualStyle::default()
                .with_background(p.market_down_soft)
                .with_radius(r),
        );
        ctx.window.set_text_content(
            self.top_loser_lbl,
            TextContent::styled(
                self.last_loser_txt.clone(),
                footer_pill_style(&ctx.theme, p.market_down),
            ),
        );
        ctx.window.set_text_content(
            self.quota_lbl,
            TextContent::styled(
                self.last_quota_txt.clone(),
                footer_meta_style(&ctx.theme, p.text_muted),
            ),
        );

        self.last_up_txt = SmolStr::new_static("");
        self.last_flat_txt = SmolStr::new_static("");
        self.last_down_txt = SmolStr::new_static("");
        self.last_up_count = usize::MAX;
        self.last_flat_count = usize::MAX;
        self.last_down_count = usize::MAX;
        self.last_ratio = -1.0;
        self.last_gainer_key = None;
        self.last_loser_key = None;
        self.last_gainer_txt = SmolStr::new_static("");
        self.last_loser_txt = SmolStr::new_static("");
        self.last_quota_txt = SmolStr::new_static("");
        self.last_quota_active = usize::MAX;
        self.last_quota_footer_limit = u32::MAX;
        self.last_quota_overflow = usize::MAX;
        self.last_view = None;
        self.last_status_idx = None;
        self.last_dir_idx = None;
        self.last_is_wide = None;
        self.last_reset_visible = None;
        self.last_group_visible = None;
        self.last_group_by_category = None;
        self.last_collapse_visible = None;
        self.last_all_collapsed = None;
        self.last_heatmap_visible = None;
        self.last_heatmap_sizing = None;
        self.last_compare_visible = None;
        self.last_compare_axis = None;
        self.last_overflow_filter_count = None;
        self.last_overflow_active = None;
        self.last_cat_fp = 0;
        self.last_cat_selected = None;
        self.sync(ctx, lang, engine, body_w);
    }

    fn sync_category_options(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        force_options: bool,
    ) {
        let fp = category_options_fingerprint(lang.current(), engine);
        let selected = engine.category_filter().map_or(0, |c| usize::from(c.0) + 1);
        if force_options || self.last_cat_fp != fp {
            self.last_cat_fp = fp;
            self.last_cat_selected = Some(selected);
            let (opts, codes) = build_category_options(lang, engine);
            *self.category_codes.borrow_mut() = codes;
            self.category_select
                .set_options(window, opts, Some(selected), theme);
            window.set_tooltip(
                self.category_select.root(),
                Some(lang.text("widget.market_indices.category")),
            );
        } else if self.last_cat_selected != Some(selected) {
            self.last_cat_selected = Some(selected);
            self.category_select
                .set_selected(window, Some(selected), theme);
        }
    }

    fn sync_quota_banner(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        force: bool,
    ) {
        let overflow = engine.breadth().overflow_count;
        let limit = engine.session_limit();
        if !force && self.last_quota_overflow == overflow && self.last_quota_limit == limit {
            return;
        }
        self.last_quota_overflow = overflow;
        self.last_quota_limit = limit;
        ctx.clear_children(self.quota_banner_slot);
        if overflow == 0 {
            let _ = ctx
                .window
                .set_layout_style(self.quota_banner_slot, quota_banner_slot_layout(false));
            return;
        }
        let _ = ctx
            .window
            .set_layout_style(self.quota_banner_slot, quota_banner_slot_layout(true));

        let ov_s = format_smolstr!("{overflow}");
        let lim_s = format_smolstr!("{limit}");
        let title = lang.translate().format(
            "widget.market_indices.quota_banner_title",
            &[("overflow", &ov_s), ("limit", &lim_s)],
        );
        let desc = lang.text("widget.market_indices.quota_banner_desc");
        let banner = AlertBanner::new(title, AlertTone::Warning)
            .detail(desc)
            .mount(ctx, self.quota_banner_slot);

        let trim_lbl = lang.translate().format(
            "widget.market_indices.quota_trim_action",
            &[("limit", &lim_s)],
        );
        let a_trim = Rc::clone(&self.actions);
        let d_trim = self.dispatcher.clone();
        Button::new(trim_lbl)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, banner.root(), move || {
                push_action(&a_trim, &d_trim, ViewAction::TrimToLimit);
            });

        let adj_lbl = lang.text("widget.market_indices.quota_adjust_action");
        let a_adj = Rc::clone(&self.actions);
        let d_adj = self.dispatcher.clone();
        Button::new(adj_lbl)
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, banner.root(), move || {
                push_action(&a_adj, &d_adj, ViewAction::OpenSelector);
            });
    }
}

fn mount_group_seg(
    ctx: &mut UiContext<'_>,
    group_slot: NodeId,
    lang: &LanguageState,
    group_by_category: bool,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> SegmentedControlHandle {
    ctx.clear_children(group_slot);
    let root_id = ctx.root();
    ctx.window.mark_layout_dirty(root_id);

    let grouped_lbl = lang.text("widget.market_indices.group_by_category");
    let flat_lbl = lang.text("widget.market_indices.ungrouped");
    let a_grp = Rc::clone(actions);
    let d_grp = dispatcher.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::icon("grouped", IconName::ListDashes, grouped_lbl.clone())
                .tooltip(grouped_lbl.clone()),
            SegmentedOption::icon("flat", IconName::List, flat_lbl.clone()).tooltip(flat_lbl),
        ],
        usize::from(!group_by_category),
    )
    .size(ControlSize::Xs)
    .a11y_label(grouped_lbl)
    .mount_with(ctx, group_slot, move |idx| {
        push_action(&a_grp, &d_grp, ViewAction::SetGroupByCategory(idx == 0));
    })
}

fn mount_header_tab_bar(
    header_slot: NodeId,
    ctx: &mut UiContext<'_>,
    lang: &LanguageState,
    active_view: MarketIndicesView,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TabBarHandle {
    ctx.clear_children(header_slot);
    let root_id = ctx.root();
    ctx.window.mark_layout_dirty(root_id);

    let leading = mount_leading_header(ctx, header_slot);
    let items: Vec<TabItem> = MarketIndicesView::ALL
        .iter()
        .map(|v| TabItem::new(v.i18n_key(), lang.text(v.i18n_key())))
        .collect();
    let a_tab = Rc::clone(actions);
    let d_tab = dispatcher.clone();
    TabBar::new(items, view_index(active_view))
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .mount_with(ctx, leading, move |idx| {
            let v = MarketIndicesView::ALL
                .get(idx)
                .copied()
                .unwrap_or(MarketIndicesView::Grid);
            push_action(&a_tab, &d_tab, ViewAction::SwitchView(v));
        })
}

fn mount_mover_pill(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    fg: Color,
    bg: Color,
    topic_cell: Rc<Cell<Option<TopicIdx>>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> (NodeId, NodeId) {
    let sp = ctx.theme.spacing;
    let m = ctx.theme.motion;
    let pill = ctx.mount_box(
        parent,
        mover_pill_layout(false, sp.xs),
        VisualStyle::default()
            .with_background(bg)
            .with_radius(ctx.theme.radius.base),
    );
    ctx.set_cursor(pill, Cursor::Pointer);
    ctx.set_focusable(pill, FocusPolicy::TabStop);
    ctx.set_a11y(pill, accesskit::Role::Button, "", None);
    ctx.window.set_state_style(
        pill,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(bg))
            .with_hover(StateStyleTarget::default().with_fill(bg.with_opacity(0.18)))
            .with_pressed(StateStyleTarget::default().with_fill(bg.with_opacity(0.10)))
            .with_focus_ring(ctx.theme.focus_ring())
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
    let lbl = ctx.mount_text_styled(
        pill,
        SmolStr::new_static(""),
        footer_pill_style(&ctx.theme, fg),
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(lbl, true);

    let a_click = Rc::clone(actions);
    let d_click = dispatcher.clone();
    ctx.window.on_event(pill, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            }
        ) && let Some(topic) = topic_cell.get()
        {
            push_action(&a_click, &d_click, ViewAction::InspectTopic(topic));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    (pill, lbl)
}

fn slot_row_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default().row().align_center().flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn quota_banner_slot_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(px(6.0), px(4.0)))
    } else {
        LayoutStyle::default().display_none()
    }
}

fn mover_pill_layout(visible: bool, pad_x: ui::math::LogicalPx) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .width(px(MOVER_PILL_W_PX))
            .height(px(20.0))
            .padding(LogicalEdges::xy(pad_x, px(0.0)))
            .align_center()
            .flex_shrink(0.0)
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn footer_meta_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color).tabular();
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn footer_pill_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color).tabular();
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn category_options_fingerprint(locale: Locale, engine: &MarketIndicesEngine) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x100000001b3);
    h = mix(h, u64::from(locale == Locale::ZhCn));
    let cats = engine.categories();
    h = mix(h, cats.len() as u64);
    let is_zh = locale == Locale::ZhCn;
    for cat in cats {
        for &b in cat.code.as_bytes() {
            h = mix(h, u64::from(b));
        }
        h = mix(h, 0xff);
        let label = if is_zh && !cat.name.zh.is_empty() {
            cat.name.zh.as_str()
        } else {
            cat.name.en.as_str()
        };
        for &b in label.as_bytes() {
            h = mix(h, u64::from(b));
        }
        h = mix(h, 0xfe);
    }
    h.max(1)
}

fn build_category_options(
    lang: &LanguageState,
    engine: &MarketIndicesEngine,
) -> (Vec<SelectOption>, Vec<Option<SmolStr>>) {
    let is_zh = lang.current() == Locale::ZhCn;
    let cats = engine.categories();
    let mut opts = Vec::with_capacity(cats.len() + 1);
    let mut codes = Vec::with_capacity(cats.len() + 1);
    opts.push(SelectOption::new(
        "all",
        lang.text("widget.market_indices.category_all"),
    ));
    codes.push(None);
    for cat in cats {
        let label = if is_zh && !cat.name.zh.is_empty() {
            cat.name.zh.clone()
        } else {
            cat.name.en.clone()
        };
        opts.push(SelectOption::new(cat.code.clone(), label));
        codes.push(Some(cat.code.clone()));
    }
    (opts, codes)
}

fn build_status_options(lang: &LanguageState) -> Vec<SelectOption> {
    StatusFilter::ALL
        .iter()
        .map(|s| SelectOption::new(s.i18n_key(), lang.text(s.i18n_key())))
        .collect()
}

fn build_direction_options(lang: &LanguageState) -> Vec<SelectOption> {
    DirectionFilter::ALL
        .iter()
        .map(|d| SelectOption::new(d.i18n_key(), lang.text(d.i18n_key())))
        .collect()
}

fn build_heatmap_sizing_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    HeatmapSizing::ALL
        .iter()
        .map(|s| SegmentedOption::new(s.i18n_key(), lang.text(s.i18n_key())))
        .collect()
}

fn build_compare_axis_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    CompareAxis::ALL
        .iter()
        .map(|a| SegmentedOption::new(a.i18n_key(), lang.text(a.i18n_key())))
        .collect()
}

const fn view_index(view: MarketIndicesView) -> usize {
    match view {
        MarketIndicesView::Grid => 0,
        MarketIndicesView::Table => 1,
        MarketIndicesView::Heatmap => 2,
        MarketIndicesView::Compare => 3,
    }
}

const fn heatmap_sizing_index(sizing: HeatmapSizing) -> usize {
    match sizing {
        HeatmapSizing::Equal => 0,
        HeatmapSizing::VolatilityWeighted => 1,
    }
}

const fn compare_axis_index(axis: CompareAxis) -> usize {
    match axis {
        CompareAxis::Clock => 0,
        CompareAxis::SessionProgress => 1,
    }
}
