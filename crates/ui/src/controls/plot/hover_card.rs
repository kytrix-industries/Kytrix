use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    animation::PropertyKind,
    app::Window,
    context::UiContext,
    controls::{
        key_value::{KeyValueList, KeyValueListHandle, KeyValueRow},
        overlay::{HoverCard, PersistentHoverCardHandle},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    },
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    internal::layout_helpers::ls,
    math::{LogicalPoint, LogicalPx, LogicalRect, fin_f32, px},
    text::shaper::{TextOverflow, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

pub struct PlotHoverCardHandle {
    anchor_owner: NodeId,
    card: PersistentHoverCardHandle,
    title: RetainedTextHandle,
    title_visible: bool,
    kv: KeyValueListHandle,
    theme: Arc<Theme>,
    last_anchor: Rc<Cell<Option<LogicalPoint>>>,
    visible_flag: Rc<Cell<bool>>,
}

impl PlotHoverCardHandle {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        anchor_owner: NodeId,
        width: LogicalPx,
        max_rows: usize,
    ) -> Self {
        let theme = Arc::clone(&ctx.theme);
        let p = theme.palette;
        let mut title_slot: Option<RetainedTextHandle> = None;
        let mut kv_slot: Option<KeyValueListHandle> = None;
        let card = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(width)
            .animate_enter(false)
            .mount_persistent(ctx, |c, root| {
                let title = RetainedText::new(
                    RetainedTextMode::FixedBox,
                    TextRole::CompactLabel,
                    p.text_secondary,
                )
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .tabular(true)
                .layout(ls().display_none())
                .pointer_transparent(true)
                .a11y_hidden(true)
                .mount(c, root, "");
                let kv = KeyValueList::new()
                    .initial_capacity(max_rows)
                    .mount(c, root);
                title_slot = Some(title);
                kv_slot = Some(kv);
            });
        let last_anchor: Rc<Cell<Option<LogicalPoint>>> = Rc::new(Cell::new(None));
        let visible_flag = Rc::new(Cell::new(false));
        let card_root = card.root();
        let anchor_obs = Rc::clone(&last_anchor);
        let vis_obs = Rc::clone(&visible_flag);
        ctx.window.on_layout_change(card_root, move |geom, win| {
            if !vis_obs.get() {
                return;
            }
            let Some(pt) = anchor_obs.get() else {
                return;
            };
            let size = geom.local_rect.size;
            if !(size.width.0.is_finite()
                && size.height.0.is_finite()
                && size.width.0 > 0.0
                && size.height.0 > 0.0)
            {
                return;
            }
            let origin = PopupPlacement {
                anchor: LogicalRect::new(pt.x, pt.y, px(0.0), px(0.0)),
                side: PopupSide::Right,
                align: PopupAlign::Start,
                offset: 12.0,
                margin: 8.0,
            }
            .compute_origin(size, win.viewport());
            let dpr = win.scale().value().max(1.0);
            let sx = fin_f32((origin.x.0 * dpr).round() / dpr, 0.0);
            let sy = fin_f32((origin.y.0 * dpr).round() / dpr, 0.0);
            win.set_motion_scalar(card_root, PropertyKind::TranslateX, sx);
            win.set_motion_scalar(card_root, PropertyKind::TranslateY, sy);
        });
        Self {
            anchor_owner,
            card,
            title: title_slot.expect("hover card title"),
            title_visible: false,
            kv: kv_slot.expect("hover card kv"),
            theme,
            last_anchor,
            visible_flag,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.card.root()
    }

    pub const fn is_visible(&self) -> bool {
        self.card.is_visible()
    }

    fn present_inner(
        &mut self,
        window: &mut Window,
        anchor: LogicalPoint,
        title: Option<&str>,
        rows: &[KeyValueRow<'_>],
        footer: Option<&str>,
    ) {
        if !window.is_alive(self.anchor_owner) {
            self.hide(window);
            return;
        }
        let next_title = title.filter(|s| !s.is_empty());
        let want_title = next_title.is_some();
        if self.title_visible != want_title {
            self.title_visible = want_title;
            let lay = if want_title {
                ls().width_percent(1.0).flex_shrink(0.0).min_width(px(0.0))
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(self.title.node(), lay);
        }
        if let Some(t) = next_title {
            let _ = self.title.set_text(window, t);
        }
        self.kv.sync(window, &self.theme, rows, footer);
        self.last_anchor.set(Some(anchor));
        self.visible_flag.set(true);
        self.card.show_at_point(window, anchor, None, &self.theme);
    }

    pub fn present(
        &mut self,
        window: &mut Window,
        anchor: LogicalPoint,
        rows: &[KeyValueRow<'_>],
        footer: Option<&str>,
    ) {
        self.present_inner(window, anchor, None, rows, footer);
    }

    pub fn present_titled(
        &mut self,
        window: &mut Window,
        anchor: LogicalPoint,
        title: &str,
        rows: &[KeyValueRow<'_>],
        footer: Option<&str>,
    ) {
        self.present_inner(window, anchor, Some(title), rows, footer);
    }

    pub fn move_to(&mut self, window: &mut Window, anchor: LogicalPoint) {
        if !self.card.is_visible() {
            return;
        }
        if !window.is_alive(self.anchor_owner) {
            self.hide(window);
            return;
        }
        self.last_anchor.set(Some(anchor));
        self.card.move_to(window, anchor, &self.theme);
    }

    pub fn hide(&mut self, window: &mut Window) {
        self.visible_flag.set(false);
        self.last_anchor.set(None);
        self.card.hide(window, &self.theme);
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.theme = Arc::new(theme.clone());
        self.card.apply_theme(window, theme);
        self.title
            .sync_theme(window, theme, theme.palette.text_secondary);
        self.kv.sync_theme(window, theme);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.visible_flag.set(false);
        self.last_anchor.set(None);
        self.card.unmount(window);
    }
}
