use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTintColors, ButtonTone,
            button_tint_state_style,
        },
        menu::{DropdownMenu, MenuEntry, MenuItem},
        overlay::Popover,
        pane::PaneHeader,
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_row_motion, wire_click_handler},
        surface::{EmptyState, GlassPanel},
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    text::shaper::TextWrap,
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    follow::{follow_group_colors, follow_group_icon},
    pane::tree::SplitPlacement,
    persistence::{FollowGroup, PaneId, SplitOrientation},
    services::LanguageState,
    status::clear_children,
};

pub const fn venue_brand_icon(venue: market_model::venue::VenueId) -> IconName {
    match venue {
        market_model::venue::VenueId::Binance => IconName::BrandBinance,
        market_model::venue::VenueId::Okx => IconName::BrandOkx,
        market_model::venue::VenueId::Hyperliquid => IconName::BrandHyperliquid,
        market_model::venue::VenueId::Longbridge => IconName::BrandLongbridge,
        market_model::venue::VenueId::Polymarket => IconName::BrandPolymarket,
        market_model::venue::VenueId::Kalshi => IconName::BrandKalshi,
    }
}

#[derive(Clone, Debug)]
pub enum ChromeAction {
    ToggleFollowPicker {
        pane_id: PaneId,
    },
    SetFollowGroup {
        pane_id: PaneId,
        group: Option<FollowGroup>,
    },
    OpenGallery {
        pane_id: PaneId,
    },
    ToggleSplitMenu {
        pane_id: PaneId,
    },
    SplitPane {
        pane_id: PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
    },
    PopoverDismissed {
        popup_id: PopupId,
    },
    ToggleMaximize {
        pane_id: PaneId,
    },
    ClosePane {
        pane_id: PaneId,
    },
    BeginPaneDrag {
        pane_id: PaneId,
        start_pos: LogicalPoint,
    },
}

pub type ChromeActionQueue = Rc<RefCell<Vec<ChromeAction>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneChromeNodes {
    pub header_row: NodeId,
    pub drag_handle: NodeId,
    pub drag_icon: NodeId,
    pub follow_button: NodeId,
    pub follow_icon: NodeId,
    pub header_slot: NodeId,
    pub chrome_slot: NodeId,
    pub select_widget_button: NodeId,
    pub select_widget_icon: NodeId,
    pub maximize_button: NodeId,
    pub maximize_icon: NodeId,
    pub split_button: NodeId,
    pub split_icon: NodeId,
    pub close_button: NodeId,
    pub close_icon: NodeId,
}

pub struct PaneChrome {
    pub pane_id: PaneId,
    pub container: NodeId,
    pub header_row: NodeId,
    pub drag_handle: NodeId,
    pub drag_icon: NodeId,
    pub header_slot: NodeId,
    pub chrome_slot: NodeId,
    pub divider: NodeId,
    pub body_slot: NodeId,
    pub follow_handle: ButtonHandle,
    select_widget_handle: ButtonHandle,
    maximize_handle: ButtonHandle,
    pub split_handle: ButtonHandle,
    close_handle: ButtonHandle,
    actions: ChromeActionQueue,
    can_close: bool,
    maximized: bool,
    supports_follow: bool,
    follow_group: Option<FollowGroup>,
    follow_menu_open: bool,
    split_menu_open: bool,
    drag_visible: bool,
    follow_visible: bool,
    split_visible: bool,
    close_visible: bool,
}

fn follow_tint_colors(theme: &Theme, group: Option<FollowGroup>, open: bool) -> ButtonTintColors {
    match group {
        Some(g) => {
            let fg = follow_group_colors(theme, g).foreground;
            let bright = blend_over(Color::WHITE.with_opacity(0.22), fg);
            ButtonTintColors {
                rest: if open { bright } else { fg },
                hover: bright,
                pressed: fg.with_opacity(0.75),
            }
        }
        None if open => ButtonTintColors::accent(theme),
        None => ButtonTintColors::muted(theme),
    }
}

fn follow_a11y_label(lang: &LanguageState, group: Option<FollowGroup>) -> SmolStr {
    let prefix = lang.text("window.pane.follow_group");
    match group {
        Some(g) => format_smolstr!("{prefix} {}", g.number()),
        None => format_smolstr!("{prefix} {}", lang.text("window.pane.follow_none")),
    }
}

fn header_button_layout(dim: LogicalPx) -> LayoutStyle {
    Button::square_layout(dim)
}

fn make_follow_button_spec(
    theme: &Theme,
    lang: &LanguageState,
    group: Option<FollowGroup>,
    open: bool,
) -> Button {
    let label = follow_a11y_label(lang, group);
    Button::icon(follow_group_icon(group), label.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .icon_size(IconSize::Sm.px())
        .tint_colors(follow_tint_colors(theme, group, open))
        .tooltip(label)
}

fn make_select_widget_spec(lang: &LanguageState) -> Button {
    let label = lang.text("window.pane.select_widget");
    Button::icon(IconName::CirclesThreePlus, label.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(label)
}

fn make_maximize_button_spec(lang: &LanguageState, maximized: bool) -> Button {
    let (icon, label) = if maximized {
        (IconName::CornersIn, lang.text("window.system.restore"))
    } else {
        (IconName::CornersOut, lang.text("window.system.maximize"))
    };
    Button::icon(icon, label.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .active(false)
        .tooltip(label)
}

fn make_split_button_spec(lang: &LanguageState, open: bool) -> Button {
    let label = lang.text("window.pane.split");
    Button::icon(IconName::SquareSplitHorizontal, label.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .active(open)
        .tooltip(label)
}

fn make_close_button_spec(lang: &LanguageState) -> Button {
    let label = lang.text("window.pane.close");
    Button::icon(IconName::Close, label.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(label)
}

fn sync_follow_button(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    handle: &mut ButtonHandle,
    group: Option<FollowGroup>,
    open: bool,
) {
    let icon = follow_group_icon(group);
    let label = follow_a11y_label(lang, group);
    let colors = follow_tint_colors(theme, group, open);
    let _ = handle.set_icon(window, icon, theme);
    let _ = handle.set_tint_colors(window, Some(colors), theme);
    window.set_a11y_label(handle.root(), label.clone());
    window.set_tooltip(handle.root(), Some(label));
}

impl PaneChrome {
    #[allow(clippy::too_many_arguments)]
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        pane_id: PaneId,
        actions: ChromeActionQueue,
        lang: &LanguageState,
        supports_follow: bool,
        follow_group: Option<FollowGroup>,
        can_close: bool,
    ) -> Self {
        let container = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0)),
            )
            .mount(ctx, parent);

        let dim = ControlSize::Xs.height();
        let (header_row, header_left, chrome_slot) = PaneHeader::new().mount(ctx, container);
        let divider = ctx
            .window
            .children(header_row)
            .into_iter()
            .last()
            .unwrap_or(header_row);

        let drag_visible = can_close;
        let drag_label = lang.text("window.pane.drag_handle");
        let drag_handle = ctx.mount_box(
            header_left,
            if drag_visible {
                header_button_layout(dim)
            } else {
                LayoutStyle::default().display_none()
            },
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.set_a11y(
            drag_handle,
            accesskit::Role::Button,
            drag_label.clone(),
            None,
        );
        ctx.set_tooltip(drag_handle, drag_label);
        ctx.set_cursor(drag_handle, Cursor::Grab);
        let motion = ctx.theme.motion;
        ctx.window.set_state_style(
            drag_handle,
            NodeStateStyle::default()
                .with_focus_ring(ctx.theme.focus_ring())
                .with_durations(motion.hover_duration_s, motion.press_duration_s),
        );
        let drag_colors = ButtonTintColors::muted(&ctx.theme);
        let drag_icon = Icon::new(IconName::DotsSixVertical)
            .size(IconSize::Sm.px())
            .color(drag_colors.rest)
            .mount(ctx, drag_handle);
        ctx.window.set_pointer_transparent(drag_icon, true);
        ctx.window.set_state_style(
            drag_icon,
            button_tint_state_style(&ctx.theme, drag_handle, drag_colors),
        );
        wire_pane_drag_handle(ctx, drag_handle, pane_id.clone(), Rc::clone(&actions));

        let q_follow = Rc::clone(&actions);
        let pid_follow = pane_id.clone();
        let follow_handle = make_follow_button_spec(&ctx.theme, lang, follow_group, false)
            .mount_with(ctx, header_left, move || {
                q_follow
                    .borrow_mut()
                    .push(ChromeAction::ToggleFollowPicker {
                        pane_id: pid_follow.clone(),
                    });
            });
        ctx.window
            .set_a11y_expanded(follow_handle.root(), Some(false));
        if !supports_follow {
            ctx.set_layout_style(follow_handle.root(), LayoutStyle::default().display_none());
        }

        let header_slot = ctx.mount_box(
            header_left,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .align_center()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let q_gal = Rc::clone(&actions);
        let pid_gal = pane_id.clone();
        let select_widget_handle =
            make_select_widget_spec(lang).mount_with(ctx, chrome_slot, move || {
                q_gal.borrow_mut().push(ChromeAction::OpenGallery {
                    pane_id: pid_gal.clone(),
                });
            });

        let q_max = Rc::clone(&actions);
        let pid_max = pane_id.clone();
        let maximize_handle =
            make_maximize_button_spec(lang, false).mount_with(ctx, chrome_slot, move || {
                q_max.borrow_mut().push(ChromeAction::ToggleMaximize {
                    pane_id: pid_max.clone(),
                });
            });

        let q_split = Rc::clone(&actions);
        let pid_split = pane_id.clone();
        let split_handle =
            make_split_button_spec(lang, false).mount_with(ctx, chrome_slot, move || {
                q_split.borrow_mut().push(ChromeAction::ToggleSplitMenu {
                    pane_id: pid_split.clone(),
                });
            });
        ctx.window
            .set_a11y_expanded(split_handle.root(), Some(false));

        let q_close = Rc::clone(&actions);
        let pid_close = pane_id.clone();
        let close_handle = make_close_button_spec(lang).mount_with(ctx, chrome_slot, move || {
            q_close.borrow_mut().push(ChromeAction::ClosePane {
                pane_id: pid_close.clone(),
            });
        });
        if !can_close {
            ctx.set_layout_style(close_handle.root(), LayoutStyle::default().display_none());
        }

        let body_slot = ctx.mount_box(
            container,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        Self {
            pane_id,
            container,
            header_row,
            drag_handle,
            drag_icon,
            header_slot,
            chrome_slot,
            divider,
            body_slot,
            follow_handle,
            select_widget_handle,
            maximize_handle,
            split_handle,
            close_handle,
            actions,
            can_close,
            maximized: false,
            supports_follow,
            follow_group,
            follow_menu_open: false,
            split_menu_open: false,
            drag_visible,
            follow_visible: supports_follow,
            split_visible: true,
            close_visible: can_close,
        }
    }

    pub fn nodes(&self) -> PaneChromeNodes {
        PaneChromeNodes {
            header_row: self.header_row,
            drag_handle: self.drag_handle,
            drag_icon: self.drag_icon,
            follow_button: self.follow_handle.root(),
            follow_icon: self.follow_handle.icon_node().expect("follow icon"),
            header_slot: self.header_slot,
            chrome_slot: self.chrome_slot,
            select_widget_button: self.select_widget_handle.root(),
            select_widget_icon: self
                .select_widget_handle
                .icon_node()
                .expect("select widget icon"),
            maximize_button: self.maximize_handle.root(),
            maximize_icon: self.maximize_handle.icon_node().expect("maximize icon"),
            split_button: self.split_handle.root(),
            split_icon: self.split_handle.icon_node().expect("split icon"),
            close_button: self.close_handle.root(),
            close_icon: self.close_handle.icon_node().expect("close icon"),
        }
    }

    pub fn set_morph_surface(&self, ctx: &mut UiContext<'_>, stripped: bool) {
        let visual = if stripped {
            VisualStyle::default()
        } else {
            ctx.theme.surface_visual(SurfaceRole::GlassPanel)
        };
        ctx.set_visual_style(self.container, visual);
    }

    pub fn set_floating_drag_surface(&self, ctx: &mut UiContext<'_>, floating: bool) {
        let visual = if floating {
            let p = ctx.theme.palette;
            let solid_glass = blend_over(p.glass_panel, p.canvas);
            VisualStyle::default()
                .with_background(solid_glass)
                .with_border(px(1.0), p.accent_border)
                .with_radius(ctx.theme.radius.base)
                .with_shadow(p.shadow_floating)
        } else {
            ctx.theme.surface_visual(SurfaceRole::GlassPanel)
        };
        ctx.set_visual_style(self.container, visual);
    }

    pub fn set_transition_surface(&self, ctx: &mut UiContext<'_>, transitioning: bool) {
        let visual = if transitioning {
            let p = ctx.theme.palette;
            let solid_glass = blend_over(p.glass_panel, p.canvas);
            VisualStyle::default()
                .with_background(solid_glass)
                .with_radius(ctx.theme.radius.base)
        } else {
            ctx.theme.surface_visual(SurfaceRole::GlassPanel)
        };
        ctx.set_visual_style(self.container, visual);
    }

    pub fn refresh_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = Arc::clone(&ctx.theme);
        let dim = ControlSize::Xs.height();
        ctx.set_visual_style(
            self.container,
            theme.surface_visual(SurfaceRole::GlassPanel),
        );
        ctx.set_visual_style(
            self.divider,
            VisualStyle::default().with_background(theme.palette.divider),
        );

        ctx.set_visual_style(
            self.drag_handle,
            VisualStyle::default().with_radius(theme.radius.base),
        );
        let drag_label = lang.text("window.pane.drag_handle");
        ctx.window
            .set_a11y_label(self.drag_handle, drag_label.clone());
        ctx.window.set_tooltip(self.drag_handle, Some(drag_label));
        let motion = theme.motion;
        ctx.window.set_state_style(
            self.drag_handle,
            NodeStateStyle::default()
                .with_focus_ring(theme.focus_ring())
                .with_durations(motion.hover_duration_s, motion.press_duration_s),
        );
        if self.drag_visible {
            ctx.set_layout_style(self.drag_handle, header_button_layout(dim));
        }
        let drag_icon_sz = IconSize::Sm.px();
        let _ = ctx.window.set_layout_style(
            self.drag_icon,
            LayoutStyle::default()
                .size(drag_icon_sz, drag_icon_sz)
                .flex_shrink(0.0),
        );
        let drag_colors = ButtonTintColors::muted(&theme);
        Icon::new(IconName::DotsSixVertical)
            .size(drag_icon_sz)
            .color(drag_colors.rest)
            .update_node(ctx.window, self.drag_icon, drag_colors.rest);
        ctx.window.set_state_style(
            self.drag_icon,
            button_tint_state_style(&theme, self.drag_handle, drag_colors),
        );

        sync_follow_button(
            ctx.window,
            &theme,
            lang,
            &mut self.follow_handle,
            self.follow_group,
            self.follow_menu_open,
        );

        let sel_lbl = lang.text("window.pane.select_widget");
        ctx.window
            .set_a11y_label(self.select_widget_handle.root(), sel_lbl.clone());
        ctx.window
            .set_tooltip(self.select_widget_handle.root(), Some(sel_lbl));

        let (max_icon, max_lbl) = if self.maximized {
            (IconName::CornersIn, lang.text("window.system.restore"))
        } else {
            (IconName::CornersOut, lang.text("window.system.maximize"))
        };
        let _ = self.maximize_handle.set_icon(ctx.window, max_icon, &theme);
        ctx.window
            .set_a11y_label(self.maximize_handle.root(), max_lbl.clone());
        ctx.window
            .set_tooltip(self.maximize_handle.root(), Some(max_lbl));

        let _ = self
            .split_handle
            .set_active(ctx.window, self.split_menu_open, &theme);
        let split_lbl = lang.text("window.pane.split");
        ctx.window
            .set_a11y_label(self.split_handle.root(), split_lbl.clone());
        ctx.window
            .set_tooltip(self.split_handle.root(), Some(split_lbl));

        let close_lbl = lang.text("window.pane.close");
        ctx.window
            .set_a11y_label(self.close_handle.root(), close_lbl.clone());
        ctx.window
            .set_tooltip(self.close_handle.root(), Some(close_lbl));
    }

    pub fn set_can_close(&mut self, ctx: &mut UiContext<'_>, can_close: bool) {
        if self.can_close == can_close {
            return;
        }
        self.can_close = can_close;
        self.sync_action_buttons(ctx);
    }

    pub fn set_maximized(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        maximized: bool,
    ) {
        if self.maximized == maximized {
            return;
        }
        self.maximized = maximized;
        let (max_icon, max_lbl) = if maximized {
            (IconName::CornersIn, lang.text("window.system.restore"))
        } else {
            (IconName::CornersOut, lang.text("window.system.maximize"))
        };
        let _ = self
            .maximize_handle
            .set_icon(ctx.window, max_icon, &ctx.theme);
        ctx.window
            .set_a11y_label(self.maximize_handle.root(), max_lbl.clone());
        ctx.window
            .set_tooltip(self.maximize_handle.root(), Some(max_lbl));
        self.sync_action_buttons(ctx);
    }

    pub fn set_follow_state(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        supports_follow: bool,
        follow_group: Option<FollowGroup>,
    ) {
        let group = if supports_follow { follow_group } else { None };
        if self.supports_follow == supports_follow && self.follow_group == group {
            return;
        }
        self.supports_follow = supports_follow;
        self.follow_group = group;
        if !supports_follow {
            self.follow_menu_open = false;
            ctx.window
                .set_a11y_expanded(self.follow_handle.root(), Some(false));
        }
        self.sync_action_buttons(ctx);
        if supports_follow {
            sync_follow_button(
                ctx.window,
                &ctx.theme,
                lang,
                &mut self.follow_handle,
                group,
                self.follow_menu_open,
            );
        }
    }

    pub fn set_follow_menu_open(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        open: bool,
    ) {
        if self.follow_menu_open == open {
            return;
        }
        self.follow_menu_open = open;
        ctx.window
            .set_a11y_expanded(self.follow_handle.root(), Some(open));
        if self.supports_follow {
            sync_follow_button(
                ctx.window,
                &ctx.theme,
                lang,
                &mut self.follow_handle,
                self.follow_group,
                open,
            );
        }
    }

    pub fn set_split_menu_open(
        &mut self,
        ctx: &mut UiContext<'_>,
        _lang: &LanguageState,
        open: bool,
    ) {
        if self.split_menu_open == open {
            return;
        }
        self.split_menu_open = open;
        ctx.window
            .set_a11y_expanded(self.split_handle.root(), Some(open));
        let _ = self.split_handle.set_active(ctx.window, open, &ctx.theme);
    }

    pub fn mark_follow_menu_closed_state(&mut self) {
        self.follow_menu_open = false;
    }

    pub fn mark_split_menu_closed_state(&mut self) {
        self.split_menu_open = false;
    }

    fn sync_action_buttons(&mut self, ctx: &mut UiContext<'_>) {
        let dim = ControlSize::Xs.height();
        let show_drag = !self.maximized && self.can_close;
        let show_follow = self.supports_follow;
        let show_split = !self.maximized;
        let show_close = !self.maximized && self.can_close;

        if self.drag_visible != show_drag {
            self.drag_visible = show_drag;
            ctx.set_layout_style(
                self.drag_handle,
                if show_drag {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if self.follow_visible != show_follow {
            self.follow_visible = show_follow;
            ctx.set_layout_style(
                self.follow_handle.root(),
                if show_follow {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if self.split_visible != show_split {
            self.split_visible = show_split;
            ctx.set_layout_style(
                self.split_handle.root(),
                if show_split {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if self.close_visible != show_close {
            self.close_visible = show_close;
            ctx.set_layout_style(
                self.close_handle.root(),
                if show_close {
                    header_button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
    }

    pub fn render_empty_body(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        clear_children(ctx, self.header_slot);
        clear_children(ctx, self.body_slot);
        let empty_box = EmptyState::new(lang.text("widget.empty.title"))
            .description(lang.text("widget.empty.hint"))
            .icon(Some(IconName::Grid))
            .mount(ctx, self.body_slot);
        let q = Rc::clone(&self.actions);
        let pid = self.pane_id.clone();
        Button::new(lang.text("widget.empty.choose"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Grid)
            .mount_with(ctx, empty_box, move || {
                q.borrow_mut().push(ChromeAction::OpenGallery {
                    pane_id: pid.clone(),
                });
            });
    }
}

fn wire_pane_drag_handle(
    ctx: &mut UiContext<'_>,
    handle: NodeId,
    pane_id: PaneId,
    actions: ChromeActionQueue,
) {
    ctx.window
        .on_event(handle, EventPhase::Target, move |ev, win| {
            if let RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } = ev.event
            {
                win.capture_pointer_with_cursor(handle, Cursor::Grabbing);
                actions.borrow_mut().push(ChromeAction::BeginPaneDrag {
                    pane_id: pane_id.clone(),
                    start_pos: position,
                });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
}

pub fn mount_follow_picker_popover(
    ctx: &mut UiContext<'_>,
    trigger: ButtonHandle,
    pane_id: PaneId,
    current: Option<FollowGroup>,
    lang: &LanguageState,
    actions: ChromeActionQueue,
) -> (NodeId, PopupId) {
    let dismiss_theme = Arc::clone(&ctx.theme);
    let dismiss_colors = follow_tint_colors(&ctx.theme, current, false);
    let dismiss_actions = Rc::clone(&actions);
    let trigger_root = trigger.root();
    let mut dismiss_trigger = trigger;
    let handle = Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::Start)
        .offset(4.0)
        .margin(6.0)
        .width(px(144.0))
        .padding(LogicalEdges::all(ctx.theme.spacing.xs))
        .a11y_label(lang.text("window.pane.follow_group"))
        .open_anchored(
            ctx,
            trigger_root,
            move |ctx, overlay| {
                ctx.set_a11y(
                    overlay,
                    accesskit::Role::Menu,
                    lang.text("window.pane.follow_group"),
                    None,
                );
                let header = ctx.mount_box(
                    overlay,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(ctx.theme.spacing.xs, px(2.0)))
                        .align_center(),
                    VisualStyle::default(),
                );
                ctx.mount_text(
                    header,
                    lang.text("window.pane.follow_group"),
                    TextRole::Meta,
                    ctx.theme.palette.text_muted,
                    LayoutStyle::default(),
                );

                let none_active = current.is_none();
                let none_bg = if none_active {
                    ctx.theme.palette.accent_soft
                } else {
                    Color::TRANSPARENT
                };
                let none_vis = VisualStyle::default()
                    .with_background(none_bg)
                    .with_radius(ctx.theme.radius.base);
                let none_row = ctx.mount_box(
                    overlay,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(ctx.theme.chrome.compact_row_height)
                        .padding(LogicalEdges::xy(ctx.theme.spacing.sm, px(0.0)))
                        .align_center()
                        .gap(ctx.theme.spacing.xs, px(0.0)),
                    none_vis,
                );
                ctx.set_cursor(none_row, Cursor::Pointer);
                ctx.set_focusable(none_row, FocusPolicy::TabStop);
                ctx.set_a11y(
                    none_row,
                    accesskit::Role::MenuItem,
                    lang.text("window.pane.follow_none"),
                    None,
                );
                attach_row_motion(ctx, none_row, none_bg, false);
                let none_icon = Icon::new(IconName::SquareLogo)
                    .size(IconSize::Sm.px())
                    .color(if none_active {
                        ctx.theme.palette.accent
                    } else {
                        ctx.theme.palette.text_muted
                    })
                    .mount(ctx, none_row);
                ctx.window.set_pointer_transparent(none_icon, true);
                let mut none_ts = ctx.theme.text_style(
                    TextRole::ControlLabel,
                    if none_active {
                        ctx.theme.palette.accent
                    } else {
                        ctx.theme.palette.text_primary
                    },
                );
                none_ts.wrap = TextWrap::NoWrap;
                let none_txt = ctx.mount_text_styled(
                    none_row,
                    lang.text("window.pane.follow_none"),
                    none_ts,
                    LayoutStyle::default().flex_shrink(0.0),
                );
                ctx.window.set_pointer_transparent(none_txt, true);
                let q_none = Rc::clone(&actions);
                let pid_none = pane_id.clone();
                wire_click_handler(ctx, none_row, false, move || {
                    q_none.borrow_mut().push(ChromeAction::SetFollowGroup {
                        pane_id: pid_none.clone(),
                        group: None,
                    });
                });

                for chunk in FollowGroup::ALL.chunks(3) {
                    let row = ctx.mount_box(
                        overlay,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .justify_between()
                            .gap(ctx.theme.spacing.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    for &group in chunk {
                        let colors = follow_group_colors(&ctx.theme, group);
                        let active = current == Some(group);
                        let rest_bg = if active {
                            colors.dot.with_opacity(0.22)
                        } else {
                            Color::TRANSPARENT
                        };
                        let vis = VisualStyle::default()
                            .with_background(rest_bg)
                            .with_radius(ctx.theme.radius.base);
                        let tile = ctx.mount_box(
                            row,
                            LayoutStyle::default()
                                .row()
                                .flex_grow(1.0)
                                .height(ctx.theme.chrome.row_height)
                                .align_center()
                                .justify_center(),
                            vis,
                        );
                        ctx.set_cursor(tile, Cursor::Pointer);
                        ctx.set_focusable(tile, FocusPolicy::TabStop);
                        ctx.set_a11y(
                            tile,
                            accesskit::Role::MenuItem,
                            follow_a11y_label(lang, Some(group)),
                            None,
                        );
                        attach_row_motion(ctx, tile, rest_bg, false);
                        let tile_icon = Icon::new(follow_group_icon(Some(group)))
                            .size(IconSize::Sm.px())
                            .color(colors.foreground)
                            .mount(ctx, tile);
                        ctx.window.set_pointer_transparent(tile_icon, true);

                        let q = Rc::clone(&actions);
                        let pid = pane_id.clone();
                        wire_click_handler(ctx, tile, false, move || {
                            q.borrow_mut().push(ChromeAction::SetFollowGroup {
                                pane_id: pid.clone(),
                                group: Some(group),
                            });
                        });
                    }
                }
            },
            Some(Box::new(move |pid, win: &mut Window| {
                let _ = dismiss_trigger.set_icon(win, follow_group_icon(current), &dismiss_theme);
                let _ = dismiss_trigger.set_tint_colors(win, Some(dismiss_colors), &dismiss_theme);
                win.set_a11y_expanded(dismiss_trigger.root(), Some(false));
                dismiss_actions
                    .borrow_mut()
                    .push(ChromeAction::PopoverDismissed { popup_id: pid });
            })),
        );
    (handle.panel(), handle.id())
}

pub fn mount_split_menu_popover(
    ctx: &mut UiContext<'_>,
    trigger: NodeId,
    pane_id: PaneId,
    lang: &LanguageState,
    actions: ChromeActionQueue,
) -> (NodeId, PopupId) {
    let entries = vec![
        MenuEntry::Item(
            MenuItem::new("h_after", lang.text("window.pane.split_keep_left"))
                .icon(IconName::ColumnsPlusRight),
        ),
        MenuEntry::Item(
            MenuItem::new("h_before", lang.text("window.pane.split_keep_right"))
                .icon(IconName::ColumnsPlusLeft),
        ),
        MenuEntry::Item(
            MenuItem::new("v_after", lang.text("window.pane.split_keep_top"))
                .icon(IconName::RowsPlusBottom),
        ),
        MenuEntry::Item(
            MenuItem::new("v_before", lang.text("window.pane.split_keep_bottom"))
                .icon(IconName::RowsPlusTop),
        ),
    ];
    let q = Rc::clone(&actions);
    let pid = pane_id;
    let handle = DropdownMenu::new(entries)
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .min_width(px(176.0))
        .open(ctx, trigger, move |id| {
            let spec = match id.as_str() {
                "h_after" => Some((SplitOrientation::Horizontal, SplitPlacement::After)),
                "h_before" => Some((SplitOrientation::Horizontal, SplitPlacement::Before)),
                "v_after" => Some((SplitOrientation::Vertical, SplitPlacement::After)),
                "v_before" => Some((SplitOrientation::Vertical, SplitPlacement::Before)),
                _ => None,
            };
            if let Some((orientation, placement)) = spec {
                q.borrow_mut().push(ChromeAction::SplitPane {
                    pane_id: pid.clone(),
                    orientation,
                    placement,
                });
            }
        });
    (handle.panel(), handle.id())
}
