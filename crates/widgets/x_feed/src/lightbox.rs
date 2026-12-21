use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, OnceLock},
};

use bytes::Bytes;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone, IconButton, IconButtonHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
        tooltip::Tooltip,
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId},
    style::VisualStyle,
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    engine::{TweetMediaItem, TweetMediaKind},
    media::{MediaCache, MediaEntry},
    view::counters::{self, box_bg, col_g, ls, mount_box_plain, mount_text_plain, row_c},
};

const LIGHTBOX_PLACEHOLDER_ID: ResourceId = ResourceId { 0: 0xFEFF_FFFC };

fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click {
            button: PointerButton::Primary,
            ..
        } | RoutedEvent::KeyDown {
            key: KeyCode::Enter | KeyCode::Space,
            repeat: false,
            ..
        }
    )
}

fn placeholder_content() -> ImageContent {
    static IMG: OnceLock<Arc<DecodedImage>> = OnceLock::new();
    let img = Arc::clone(IMG.get_or_init(|| {
        Arc::new(DecodedImage {
            width: 1,
            height: 1,
            pixels: Bytes::from_static(&[0, 0, 0, 0]),
        })
    }));
    ImageContent::new(LIGHTBOX_PLACEHOLDER_ID, img).with_fit(ImageFit::Contain)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LightboxAction {
    Prev,
    Next,
    Retry(SmolStr),
    CopyUrl(SmolStr),
    OpenUrl(SmolStr),
    Dismissed,
}

pub struct MediaLightbox {
    modal: ModalHandle,
    prev_focus: Option<NodeId>,
    tweet_url: SmolStr,
    items: Vec<TweetMediaItem>,
    index: usize,
    cur_idx: Rc<Cell<usize>>,
    image_node: NodeId,
    status_slot: NodeId,
    status_label: NodeId,
    retry_btn: ButtonHandle,
    prev_btn: IconButtonHandle,
    next_btn: IconButtonHandle,
    counter_label: NodeId,
    dims_label: NodeId,
    copy_url_btn: ButtonHandle,
    open_orig_btn: ButtonHandle,
    open_gif_slot: NodeId,
    open_gif_btn: ButtonHandle,
    open_tweet_btn: ButtonHandle,
    actions: Rc<RefCell<Vec<LightboxAction>>>,
}

impl MediaLightbox {
    pub fn open(
        window: &mut Window,
        items: Vec<TweetMediaItem>,
        start_index: usize,
        tweet_url: SmolStr,
        media_cache: &MediaCache,
        lang: &LanguageState,
        theme: &Arc<Theme>,
    ) -> Self {
        counters::bump_lightbox_rebuild();
        let prev_focus = window.focused_node();
        let p = theme.palette;
        let sp = theme.spacing;
        let rad = theme.radius;
        let actions: Rc<RefCell<Vec<LightboxAction>>> = Rc::new(RefCell::new(Vec::new()));
        let act_dismiss = Rc::clone(&actions);

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let modal = ModalShell::new(lang.text("widget.x_feed.lightbox_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(840.0))
            .max_height(px(640.0))
            .show_footer(true)
            .dismissible(true)
            .mount(
                &mut ctx,
                Some(Box::new(move |_, _| {
                    act_dismiss.borrow_mut().push(LightboxAction::Dismissed);
                })),
            );

        let body = modal.body();
        let stage = box_bg(
            &mut ctx,
            body,
            ls().width_percent(1.0)
                .height(px(420.0))
                .relative()
                .align_center()
                .justify_center()
                .overflow_hidden(),
            p.input_well,
            rad.base,
        );

        let image_node = ctx.mount_image(
            stage,
            placeholder_content(),
            ls().width_percent(1.0).height_percent(1.0),
            rad.base,
        );

        let status_slot = mount_box_plain(
            &mut ctx,
            stage,
            col_g(sp.sm.0)
                .absolute()
                .align_center()
                .justify_center()
                .display_none(),
        );
        let status_label = mount_text_plain(
            &mut ctx,
            status_slot,
            lang.text("common.loading"),
            TextRole::Body,
            p.text_secondary,
        );
        let retry_btn = Button::new(lang.text("common.retry"))
            .size(ControlSize::Sm)
            .tone(ButtonTone::Default)
            .mount(&mut ctx, status_slot);

        let nav_overlay = mount_box_plain(
            &mut ctx,
            stage,
            ls().absolute()
                .inset_all(px(0.0))
                .row()
                .align_center()
                .justify_between()
                .padding(LogicalEdges::xy(sp.sm, px(0.0))),
        );
        crate::view::counters::set_pointer_transparent(&mut ctx, nav_overlay);
        let act_prev = Rc::clone(&actions);
        let prev_tip = lang.text("widget.x_feed.lightbox_prev");
        let prev_btn = IconButton::new(IconName::ChevronLeft, prev_tip.clone())
            .size(ControlSize::Md)
            .tone(ButtonTone::Default)
            .mount_with(&mut ctx, nav_overlay, move || {
                act_prev.borrow_mut().push(LightboxAction::Prev);
            });
        Tooltip::plain(prev_tip).attach(&mut ctx, prev_btn.root());

        let act_next = Rc::clone(&actions);
        let next_tip = lang.text("widget.x_feed.lightbox_next");
        let next_btn = IconButton::new(IconName::ChevronRight, next_tip.clone())
            .size(ControlSize::Md)
            .tone(ButtonTone::Default)
            .mount_with(&mut ctx, nav_overlay, move || {
                act_next.borrow_mut().push(LightboxAction::Next);
            });
        Tooltip::plain(next_tip).attach(&mut ctx, next_btn.root());

        let info_row = mount_box_plain(
            &mut ctx,
            body,
            row_c(sp.md.0)
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(0.0), sp.xs))
                .justify_between(),
        );
        let counter_style = ctx
            .theme
            .text_style(TextRole::Meta, p.text_primary)
            .tabular();
        let counter_label = ctx.mount_text_styled(info_row, "", counter_style, ls());
        let dims_style = ctx.theme.text_style(TextRole::Meta, p.text_muted).tabular();
        let dims_label = ctx.mount_text_styled(info_row, "", dims_style, ls());

        let footer = modal.footer().expect("lightbox footer");
        let left_actions = mount_box_plain(&mut ctx, footer, row_c(sp.xs.0));
        let copy_url_btn = Button::new(lang.text("widget.x_feed.lightbox_copy_url"))
            .size(ControlSize::Sm)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Copy)
            .mount(&mut ctx, left_actions);
        let open_orig_btn = Button::new(lang.text("widget.x_feed.lightbox_open_original"))
            .size(ControlSize::Sm)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::ExternalLink)
            .mount(&mut ctx, left_actions);
        let open_gif_slot = mount_box_plain(&mut ctx, left_actions, ls().display_none());
        let open_gif_btn = Button::new(lang.text("widget.x_feed.lightbox_open_gif"))
            .size(ControlSize::Sm)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Play)
            .mount(&mut ctx, open_gif_slot);

        let act_tweet = Rc::clone(&actions);
        let t_url_open = tweet_url.clone();
        let open_tweet_btn = Button::new(lang.text("widget.x_feed.lightbox_open_tweet"))
            .size(ControlSize::Sm)
            .tone(ButtonTone::Primary)
            .leading_icon(IconName::ExternalLink)
            .mount_with(&mut ctx, footer, move || {
                act_tweet
                    .borrow_mut()
                    .push(LightboxAction::OpenUrl(t_url_open.clone()));
            });

        let act_kbd = Rc::clone(&actions);
        ctx.window
            .on_event(modal.panel(), EventPhase::Capture, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key, repeat: false, ..
                } = ev.event
                {
                    match key {
                        KeyCode::ArrowLeft => {
                            act_kbd.borrow_mut().push(LightboxAction::Prev);
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowRight => {
                            act_kbd.borrow_mut().push(LightboxAction::Next);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });

        let index = if items.is_empty() {
            0
        } else {
            start_index.min(items.len() - 1)
        };

        let mut lb = Self {
            modal,
            prev_focus,
            tweet_url,
            items,
            index,
            cur_idx: Rc::new(Cell::new(index)),
            image_node,
            status_slot,
            status_label,
            retry_btn,
            prev_btn,
            next_btn,
            counter_label,
            dims_label,
            copy_url_btn,
            open_orig_btn,
            open_gif_slot,
            open_gif_btn,
            open_tweet_btn,
            actions,
        };
        lb.wire_dynamic_buttons(window);
        lb.sync_current(window, media_cache, lang, theme);
        lb
    }

    pub const fn panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn index(&self) -> usize {
        self.index
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn current_item(&self) -> Option<&TweetMediaItem> {
        self.items.get(self.index)
    }

    pub const fn prev_focus(&self) -> Option<NodeId> {
        self.prev_focus
    }

    pub const fn prev_button_node(&self) -> NodeId {
        self.prev_btn.root()
    }

    pub const fn next_button_node(&self) -> NodeId {
        self.next_btn.root()
    }

    pub const fn copy_url_button_node(&self) -> NodeId {
        self.copy_url_btn.root()
    }

    pub const fn open_original_button_node(&self) -> NodeId {
        self.open_orig_btn.root()
    }

    pub const fn open_gif_button_node(&self) -> NodeId {
        self.open_gif_btn.root()
    }

    pub const fn open_tweet_button_node(&self) -> NodeId {
        self.open_tweet_btn.root()
    }

    pub const fn retry_button_node(&self) -> NodeId {
        self.retry_btn.root()
    }

    pub fn step(
        &mut self,
        window: &mut Window,
        delta: isize,
        media_cache: &MediaCache,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        if self.items.len() <= 1 {
            return;
        }
        let n = self.items.len() as isize;
        let next = (self.index as isize + delta).rem_euclid(n) as usize;
        if next != self.index {
            self.index = next;
            self.cur_idx.set(next);
            self.sync_current(window, media_cache, lang, theme);
        }
    }

    pub fn swap_media_url(
        &mut self,
        window: &mut Window,
        url: &str,
        _entry: &MediaEntry,
        media_cache: &MediaCache,
        lang: &LanguageState,
        theme: &Theme,
    ) -> bool {
        let Some(item) = self.items.get(self.index) else {
            return false;
        };
        if item.preview_url.as_str() == url || item.action_url.as_deref() == Some(url) {
            self.sync_current(window, media_cache, lang, theme);
            return true;
        }
        false
    }

    pub fn close(self, window: &mut Window) {
        let _ = self.modal.dismiss(window);
        if let Some(prev) = self.prev_focus
            && window.is_alive(prev)
        {
            window.focus_node(prev, true);
        }
    }

    pub fn restore_focus(&self, window: &mut Window) {
        if let Some(prev) = self.prev_focus
            && window.is_alive(prev)
        {
            window.focus_node(prev, true);
        }
    }

    pub fn drain_actions(&self) -> Vec<LightboxAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub fn tweet_url(&self) -> &str {
        self.tweet_url.as_str()
    }

    pub fn sync_current(
        &mut self,
        window: &mut Window,
        media_cache: &MediaCache,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let total = self.items.len();
        let has_nav = total > 1;
        let _ = self.prev_btn.set_disabled(window, !has_nav, theme);
        let _ = self.next_btn.set_disabled(window, !has_nav, theme);

        let counter_txt = format_smolstr!(
            "{} / {}",
            if total == 0 { 0 } else { self.index + 1 },
            total
        );
        let _ = window.set_text(self.counter_label, counter_txt);

        let Some(item) = self.items.get(self.index) else {
            let _ = window.set_text(self.dims_label, "");
            window.set_image(self.image_node, placeholder_content());
            return;
        };

        let target_url = (!item.preview_url.is_empty()).then_some(item.preview_url.as_str());
        let entry = target_url.and_then(|u| media_cache.get(u));

        let mut dims_txt = if item.width > 0 && item.height > 0 {
            format_smolstr!("{} × {}", item.width, item.height)
        } else {
            SmolStr::new_static("")
        };

        match entry {
            Some(MediaEntry::Ready { resource_id, image }) => {
                window.set_image(
                    self.image_node,
                    ImageContent::new(*resource_id, Arc::clone(image)).with_fit(ImageFit::Contain),
                );
                let _ = window.set_visual_style(
                    self.image_node,
                    VisualStyle::default()
                        .with_radius(theme.radius.base)
                        .with_opacity(1.0),
                );
                let _ = window.set_layout_style(self.status_slot, ls().display_none());
                if dims_txt.is_empty() && image.width > 1 {
                    dims_txt = format_smolstr!("{} × {}", image.width, image.height);
                }
            }
            Some(MediaEntry::Failed) => {
                window.set_image(self.image_node, placeholder_content());
                let _ = window.set_visual_style(
                    self.image_node,
                    VisualStyle::default()
                        .with_radius(theme.radius.base)
                        .with_opacity(0.0),
                );
                let _ = window.set_layout_style(
                    self.status_slot,
                    col_g(theme.spacing.sm.0)
                        .absolute()
                        .align_center()
                        .justify_center(),
                );
                let _ = window.set_text(
                    self.status_label,
                    lang.text("widget.x_feed.media_load_failed"),
                );
                let _ = window.set_layout_style(self.retry_btn.root(), ls());
            }
            Some(MediaEntry::Loading) | None => {
                window.set_image(self.image_node, placeholder_content());
                let _ = window.set_visual_style(
                    self.image_node,
                    VisualStyle::default()
                        .with_radius(theme.radius.base)
                        .with_opacity(0.0),
                );
                let _ = window.set_layout_style(
                    self.status_slot,
                    col_g(theme.spacing.sm.0)
                        .absolute()
                        .align_center()
                        .justify_center(),
                );
                let _ = window.set_text(self.status_label, lang.text("common.loading"));
                let _ = window.set_layout_style(self.retry_btn.root(), ls().display_none());
            }
        }

        let _ = window.set_text(self.dims_label, dims_txt);

        let has_url = target_url.is_some();
        let _ = self.copy_url_btn.set_disabled(window, !has_url, theme);
        let _ = self.open_orig_btn.set_disabled(window, !has_url, theme);

        let has_gif = item.kind == TweetMediaKind::Gif
            && item.action_url.as_ref().is_some_and(|u| !u.is_empty());
        let gif_lay = if has_gif { ls() } else { ls().display_none() };
        let _ = window.set_layout_style(self.open_gif_slot, gif_lay);
    }

    fn wire_dynamic_buttons(&self, window: &mut Window) {
        let items_ref = Rc::new(self.items.clone());

        let act_copy = Rc::clone(&self.actions);
        let items_copy = Rc::clone(&items_ref);
        let idx_copy = Rc::clone(&self.cur_idx);
        window.on_event(
            self.copy_url_btn.root(),
            EventPhase::Target,
            move |ev, _| {
                if is_activate(&ev.event) {
                    if let Some(item) = items_copy.get(idx_copy.get())
                        && !item.preview_url.is_empty()
                    {
                        act_copy
                            .borrow_mut()
                            .push(LightboxAction::CopyUrl(item.preview_url.clone()));
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            },
        );

        let act_orig = Rc::clone(&self.actions);
        let items_orig = Rc::clone(&items_ref);
        let idx_orig = Rc::clone(&self.cur_idx);
        window.on_event(
            self.open_orig_btn.root(),
            EventPhase::Target,
            move |ev, _| {
                if is_activate(&ev.event) {
                    if let Some(item) = items_orig.get(idx_orig.get())
                        && !item.preview_url.is_empty()
                    {
                        act_orig
                            .borrow_mut()
                            .push(LightboxAction::OpenUrl(item.preview_url.clone()));
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            },
        );

        let act_gif = Rc::clone(&self.actions);
        let items_gif = Rc::clone(&items_ref);
        let idx_gif = Rc::clone(&self.cur_idx);
        window.on_event(
            self.open_gif_btn.root(),
            EventPhase::Target,
            move |ev, _| {
                if is_activate(&ev.event) {
                    if let Some(item) = items_gif.get(idx_gif.get())
                        && let Some(u) = item.action_url.as_ref()
                    {
                        act_gif
                            .borrow_mut()
                            .push(LightboxAction::OpenUrl(u.clone()));
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            },
        );

        let act_ret = Rc::clone(&self.actions);
        let items_ret = Rc::clone(&items_ref);
        let idx_ret = Rc::clone(&self.cur_idx);
        window.on_event(self.retry_btn.root(), EventPhase::Target, move |ev, _| {
            if is_activate(&ev.event) {
                if let Some(item) = items_ret.get(idx_ret.get())
                    && !item.preview_url.is_empty()
                {
                    act_ret
                        .borrow_mut()
                        .push(LightboxAction::Retry(item.preview_url.clone()));
                }
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}
