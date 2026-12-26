use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
};

use i18n::{t, translate::Translate};
use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        feedback::Spinner,
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, clamp_f32, px},
    resources::{ImageContent, ImageFit, ResourceId},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};

use crate::{
    media::{MediaController, MediaTier},
    ui_types::{LightboxAction, LightboxMediaKind, LightboxState},
};

const LIGHTBOX_MODAL_WIDTH_PX: f32 = 840.0;
const LIGHTBOX_MIN_WIDTH_PX: f32 = 240.0;
const LIGHTBOX_MIN_STAGE_H_PX: f32 = 160.0;
const LIGHTBOX_MAX_STAGE_H_PX: f32 = 640.0;
const LIGHTBOX_CHROME_RESERVE_H_PX: f32 = 148.0;

fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

fn col_w(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap)).width_percent(1.0)
}

fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}

fn mount_box_plain(ui: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ui.mount_box(parent, layout, VisualStyle::default())
}

#[derive(Clone, Debug, Default)]
struct ActiveLightboxUrls {
    media_url: SmolStr,
    post_url: SmolStr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LightboxSyncSig {
    post_id: u64,
    active_index: usize,
    total_items: usize,
    kind: LightboxMediaKind,
    full_url: SmolStr,
    preview_url: SmolStr,
    res_id: Option<ResourceId>,
    failed: bool,
    open_media_label: SmolStr,
}

pub struct XFeedLightboxDom {
    modal: ModalHandle,
    stage_box: NodeId,
    img_slot: NodeId,
    img_node: Option<NodeId>,
    loading_box: NodeId,
    loading_text: NodeId,
    error_box: NodeId,
    error_text: NodeId,
    kind_badge: NodeId,
    kind_badge_text: NodeId,
    open_media_cta_wrap: NodeId,
    open_media_cta_btn: ButtonHandle,
    nav_row: NodeId,
    prev_btn: ButtonHandle,
    counter_text: NodeId,
    next_btn: ButtonHandle,
    copy_media_url_btn: ButtonHandle,
    open_media_btn: ButtonHandle,
    open_on_x_btn: ButtonHandle,
    active_urls: Rc<RefCell<ActiveLightboxUrls>>,
    dismissed: Rc<Cell<bool>>,
    suppress_close: Rc<Cell<bool>>,
    last_sig: Option<LightboxSyncSig>,
}

impl XFeedLightboxDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        tr: &Translate,
        state: &LightboxState,
        media: &MediaController,
        emit: &Rc<dyn Fn(LightboxAction)>,
        on_modal_dismiss: impl Fn() + 'static,
    ) -> Self {
        let p = ui.theme.palette;
        let sp = ui.theme.spacing;
        let r = ui.theme.radius;
        let dismissed = Rc::new(Cell::new(false));
        let suppress_close = Rc::new(Cell::new(false));
        let dismissed_cb = Rc::clone(&dismissed);
        let suppress_cb = Rc::clone(&suppress_close);
        let dismiss_weak: Weak<dyn Fn(LightboxAction)> = Rc::downgrade(emit);

        let modal = ModalShell::new(tr.text("widget.x_feed.lightbox_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(LIGHTBOX_MODAL_WIDTH_PX))
            .dismissible(true)
            .show_footer(true)
            .mount(
                ui,
                Some(Box::new(move |_pid, _win| {
                    dismissed_cb.set(true);
                    if !suppress_cb.get() {
                        on_modal_dismiss();
                        if let Some(cb) = dismiss_weak.upgrade() {
                            cb(LightboxAction::Close);
                        }
                    }
                })),
            );

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let emit_kb = Rc::clone(emit);
            ui.window.on_event(modal.panel(), phase, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key, repeat: false, ..
                } = ev.event
                {
                    match key {
                        KeyCode::ArrowLeft => {
                            emit_kb(LightboxAction::Prev);
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowRight => {
                            emit_kb(LightboxAction::Next);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });
        }

        let _ = ui.window.set_layout_style(
            modal.body(),
            col_w(sp.sm.0)
                .padding(LogicalEdges::all(sp.md))
                .flex_grow(1.0)
                .min_height(px(0.0)),
        );

        let stage_box = ui.mount_surface(
            modal.body(),
            SurfaceRole::SectionCard,
            ls().column()
                .relative()
                .width_percent(1.0)
                .height(px(360.0))
                .align_center()
                .justify_center()
                .overflow_hidden(),
        );
        let img_slot = mount_box_plain(ui, stage_box, ls().display_none());

        let loading_box = mount_box_plain(
            ui,
            stage_box,
            ls().column()
                .align_center()
                .justify_center()
                .gap(px(0.0), sp.xs),
        );
        let _ = Spinner::new(px(20.0)).mount(ui, loading_box);
        let loading_text = ui.mount_text(
            loading_box,
            tr.text("widget.x_feed.loading"),
            TextRole::Meta,
            p.text_muted,
            ls(),
        );

        let error_box = mount_box_plain(ui, stage_box, ls().display_none());
        let _ = Icon::new(IconName::AlertTriangle)
            .icon_size(IconSize::Md)
            .color(p.warning)
            .mount(ui, error_box);
        let error_text = ui.mount_text(
            error_box,
            tr.text("widget.x_feed.media_load_failed"),
            TextRole::Body,
            p.text_secondary,
            ls(),
        );

        let kind_badge = ui.mount_box(
            stage_box,
            ls().display_none(),
            VisualStyle::default()
                .with_background(p.media_badge_bg)
                .with_border(px(1.0), p.media_badge_border)
                .with_radius(r.base),
        );
        let play_ic = Icon::new(IconName::Play)
            .icon_size(IconSize::Xs)
            .color(p.text_primary)
            .mount(ui, kind_badge);
        ui.window.set_pointer_transparent(play_ic, true);
        let kind_badge_text =
            ui.mount_text(kind_badge, "", TextRole::CompactLabel, p.text_primary, ls());

        let active_urls = Rc::new(RefCell::new(ActiveLightboxUrls {
            media_url: state
                .active_item()
                .map(|i| SmolStr::new(i.copy_target_url()))
                .unwrap_or_default(),
            post_url: state.post_url.clone(),
        }));

        let open_media_cta_wrap = mount_box_plain(ui, stage_box, ls().display_none());
        let urls_cta = Rc::clone(&active_urls);
        let emit_cta = Rc::clone(emit);
        let open_media_cta_btn = Button::new(tr.text("widget.x_feed.open_media"))
            .leading_icon(IconName::ExternalLink)
            .size(ControlSize::Sm)
            .tone(ButtonTone::Primary)
            .mount_with(ui, open_media_cta_wrap, move || {
                let u = urls_cta.borrow().media_url.clone();
                if !u.is_empty() {
                    emit_cta(LightboxAction::OpenMediaUrl(u));
                }
            });

        let nav_row = mount_box_plain(
            ui,
            modal.body(),
            row_c(sp.sm.0)
                .width_percent(1.0)
                .justify_center()
                .flex_shrink(0.0),
        );
        let emit_prev = Rc::clone(emit);
        let prev_lbl = tr.text("widget.x_feed.prev_media");
        let prev_btn = Button::icon(IconName::ChevronLeft, prev_lbl.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(prev_lbl)
            .mount_with(ui, nav_row, move || {
                emit_prev(LightboxAction::Prev);
            });
        let counter_ts = ui
            .theme
            .text_style(TextRole::NumericCompact, p.text_secondary)
            .tabular();
        let counter_text = ui.mount_text_styled(nav_row, "", counter_ts, ls().flex_shrink(0.0));
        let emit_next = Rc::clone(emit);
        let next_lbl = tr.text("widget.x_feed.next_media");
        let next_btn = Button::icon(IconName::ChevronRight, next_lbl.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(next_lbl)
            .mount_with(ui, nav_row, move || {
                emit_next(LightboxAction::Next);
            });

        let footer = modal.footer().expect("lightbox modal footer");
        let urls_cp = Rc::clone(&active_urls);
        let emit_cp = Rc::clone(emit);
        let copy_media_url_btn = Button::new(tr.text("widget.x_feed.copy_media_url"))
            .leading_icon(IconName::Copy)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, footer, move || {
                let u = urls_cp.borrow().media_url.clone();
                if !u.is_empty() {
                    emit_cp(LightboxAction::CopyMediaUrl(u));
                }
            });

        let urls_om = Rc::clone(&active_urls);
        let emit_om = Rc::clone(emit);
        let open_media_btn = Button::new(tr.text("widget.x_feed.open_media"))
            .leading_icon(IconName::ExternalLink)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, footer, move || {
                let u = urls_om.borrow().media_url.clone();
                if !u.is_empty() {
                    emit_om(LightboxAction::OpenMediaUrl(u));
                }
            });

        let urls_ox = Rc::clone(&active_urls);
        let emit_ox = Rc::clone(emit);
        let open_on_x_btn = Button::new(tr.text("widget.x_feed.open_on_x"))
            .leading_icon(IconName::BrandX)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, footer, move || {
                let u = urls_ox.borrow().post_url.clone();
                if !u.is_empty() {
                    emit_ox(LightboxAction::OpenOnX(u));
                }
            });

        let theme_arc = Arc::clone(&ui.theme);
        let mut dom = Self {
            modal,
            stage_box,
            img_slot,
            img_node: None,
            loading_box,
            loading_text,
            error_box,
            error_text,
            kind_badge,
            kind_badge_text,
            open_media_cta_wrap,
            open_media_cta_btn,
            nav_row,
            prev_btn,
            counter_text,
            next_btn,
            copy_media_url_btn,
            open_media_btn,
            open_on_x_btn,
            active_urls,
            dismissed,
            suppress_close,
            last_sig: None,
        };
        dom.sync(ui.window, &theme_arc, tr, state, media);
        dom
    }

    pub fn sync_viewport_bounds(&self, window: &mut Window) {
        if !window.is_alive(self.modal.panel()) {
            return;
        }
        let vp = window.viewport();
        let vp_w = if vp.width.0.is_finite() && vp.width.0 > 0.0 {
            vp.width.0
        } else {
            LIGHTBOX_MODAL_WIDTH_PX + 32.0
        };
        let vp_h = if vp.height.0.is_finite() && vp.height.0 > 0.0 {
            vp.height.0
        } else {
            680.0
        };
        let max_w = (vp_w - 32.0).max(LIGHTBOX_MIN_WIDTH_PX);
        let max_h = (vp_h - 48.0).max(240.0);
        let w = clamp_f32(LIGHTBOX_MODAL_WIDTH_PX, LIGHTBOX_MIN_WIDTH_PX, max_w);
        let stage_h = clamp_f32(
            max_h - LIGHTBOX_CHROME_RESERVE_H_PX,
            LIGHTBOX_MIN_STAGE_H_PX,
            LIGHTBOX_MAX_STAGE_H_PX,
        );
        let _ = window.set_layout_style(
            self.modal.panel(),
            ls().column()
                .width(px(w))
                .max_size(px(w), px(max_h))
                .overflow_hidden(),
        );
        let _ = window.set_layout_style(
            self.stage_box,
            ls().column()
                .relative()
                .width_percent(1.0)
                .height(px(stage_h))
                .align_center()
                .justify_center()
                .overflow_hidden(),
        );
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        state: &LightboxState,
        media: &MediaController,
    ) {
        self.sync_viewport_bounds(window);
        let Some(item) = state.active_item() else {
            return;
        };

        let media_url = SmolStr::new(item.copy_target_url());
        *self.active_urls.borrow_mut() = ActiveLightboxUrls {
            media_url,
            post_url: state.post_url.clone(),
        };

        let cached = media
            .peek(MediaTier::Lightbox, item.full_url.as_str())
            .or_else(|| media.peek(MediaTier::Thumbnail, item.preview_url.as_str()));
        let res_id = cached.as_ref().map(|c| c.resource_id);
        let failed = cached.is_none()
            && media.is_failed(item.full_url.as_str())
            && media.is_failed(item.preview_url.as_str());

        let sig = LightboxSyncSig {
            post_id: state.post_id,
            active_index: state.active_index,
            total_items: state.len(),
            kind: item.kind,
            full_url: item.full_url.clone(),
            preview_url: item.preview_url.clone(),
            res_id,
            failed,
            open_media_label: tr.text("widget.x_feed.open_media"),
        };
        if self.last_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_sig = Some(sig);

        let sp = theme.spacing;
        let r = theme.radius;

        if let Some(img) = cached {
            let _ = window.set_layout_style(self.loading_box, ls().display_none());
            let _ = window.set_layout_style(self.error_box, ls().display_none());
            let _ = window.set_layout_style(self.img_slot, ls().fill().overflow_hidden());
            let content = ImageContent::new(img.resource_id, img.image).with_fit(ImageFit::Contain);
            if let Some(img_n) = self.img_node
                && window.is_alive(img_n)
            {
                window.set_image(img_n, content);
            } else {
                let mut ui = UiContext::new(window, Arc::clone(theme));
                let img_n = ui.mount_image(self.img_slot, content, ls().fill(), r.base);
                self.img_node = Some(img_n);
            }
        } else if failed {
            let _ = window.set_layout_style(self.img_slot, ls().display_none());
            let _ = window.set_layout_style(self.loading_box, ls().display_none());
            let _ = window.set_layout_style(
                self.error_box,
                ls().column()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), sp.xs),
            );
            let _ = window.set_text(self.error_text, tr.text("widget.x_feed.media_load_failed"));
        } else {
            let _ = window.set_layout_style(self.img_slot, ls().display_none());
            let _ = window.set_layout_style(self.error_box, ls().display_none());
            let _ = window.set_layout_style(
                self.loading_box,
                ls().column()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), sp.xs),
            );
            let _ = window.set_text(self.loading_text, tr.text("widget.x_feed.loading"));
        }

        let is_video_or_gif =
            matches!(item.kind, LightboxMediaKind::Video | LightboxMediaKind::Gif);
        if is_video_or_gif {
            let badge_lbl = match item.kind {
                LightboxMediaKind::Video => tr.text("widget.x_feed.media_video"),
                LightboxMediaKind::Gif => tr.text("widget.x_feed.media_gif"),
                LightboxMediaKind::Image => SmolStr::default(),
            };
            let _ = window.set_layout_style(
                self.kind_badge,
                row_c(sp.xs.0)
                    .absolute()
                    .inset_xy(sp.sm, sp.sm)
                    .height(px(22.0))
                    .padding(LogicalEdges::xy(sp.sm, px(0.0))),
            );
            let _ = window.set_text(self.kind_badge_text, badge_lbl);
            let _ = window.set_layout_style(
                self.open_media_cta_wrap,
                ls().row().absolute().inset_right_top(sp.sm, sp.sm),
            );
            self.open_media_cta_btn
                .set_label(window, tr.text("widget.x_feed.open_media"));
        } else {
            let _ = window.set_layout_style(self.kind_badge, ls().display_none());
            let _ = window.set_layout_style(self.open_media_cta_wrap, ls().display_none());
        }

        if state.len() > 1 {
            let _ = window.set_layout_style(
                self.nav_row,
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .justify_center()
                    .flex_shrink(0.0),
            );
            let counter = t!(
                tr,
                "widget.x_feed.media_counter",
                current = state.active_index + 1,
                total = state.len()
            );
            let _ = window.set_text(self.counter_text, counter);
            let prev_lbl = tr.text("widget.x_feed.prev_media");
            window.set_a11y_label(self.prev_btn.root(), prev_lbl.clone());
            window.set_tooltip(self.prev_btn.root(), Some(prev_lbl));
            let next_lbl = tr.text("widget.x_feed.next_media");
            window.set_a11y_label(self.next_btn.root(), next_lbl.clone());
            window.set_tooltip(self.next_btn.root(), Some(next_lbl));
        } else {
            let _ = window.set_layout_style(self.nav_row, ls().display_none());
        }

        self.copy_media_url_btn
            .set_label(window, tr.text("widget.x_feed.copy_media_url"));
        self.open_media_btn
            .set_label(window, tr.text("widget.x_feed.open_media"));
        self.open_on_x_btn
            .set_label(window, tr.text("widget.x_feed.open_on_x"));
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.open_media_cta_btn.sync_theme(window, theme);
        self.prev_btn.sync_theme(window, theme);
        self.next_btn.sync_theme(window, theme);
        self.copy_media_url_btn.sync_theme(window, theme);
        self.open_media_btn.sync_theme(window, theme);
        self.open_on_x_btn.sync_theme(window, theme);
    }

    pub const fn panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn prev_btn_node(&self) -> NodeId {
        self.prev_btn.root()
    }

    pub const fn next_btn_node(&self) -> NodeId {
        self.next_btn.root()
    }

    pub const fn open_media_cta_btn_node(&self) -> NodeId {
        self.open_media_cta_btn.root()
    }

    pub const fn copy_media_url_btn_node(&self) -> NodeId {
        self.copy_media_url_btn.root()
    }

    pub const fn open_media_btn_node(&self) -> NodeId {
        self.open_media_btn.root()
    }

    pub const fn open_on_x_btn_node(&self) -> NodeId {
        self.open_on_x_btn.root()
    }

    pub fn is_externally_dismissed(&self, window: &Window) -> bool {
        self.dismissed.get() || !window.is_alive(self.modal.panel())
    }

    pub fn close(self, window: &mut Window) {
        self.suppress_close.set(true);
        if !self.dismissed.get() {
            self.dismissed.set(true);
            window.close_overlay_immediately(self.modal.id());
        }
    }
}
