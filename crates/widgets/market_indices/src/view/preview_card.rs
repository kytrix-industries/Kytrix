use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use i18n::locale::Locale;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::runtime::Handle;
use ui::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        overlay::{HoverCard, PersistentHoverCardHandle},
        surface::Separator,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    },
    interaction::{PopupAlign, PopupSide},
    math::{LogicalPoint, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    clock::format_hhmmss,
    engine::MarketIndicesEngine,
    format::{
        format_change_pct, format_compare_value, format_countdown_localized, format_price,
        format_range_pos, format_session_state,
    },
    model::{MoveDirection, TopicIdx, session_status_color},
};

const CARD_WIDTH_PX: f32 = 264.0;
const DEBOUNCE_S: f64 = 0.180;
const KV_COUNT: usize = 9;

struct KvRowDom {
    root: NodeId,
    lbl: NodeId,
    val: RetainedTextHandle,
}

pub struct PreviewCardDom {
    handle: PersistentHoverCardHandle,
    name_lbl: RetainedTextHandle,
    code_lbl: RetainedTextHandle,
    price_lbl: RetainedTextHandle,
    pct_lbl: RetainedTextHandle,
    session_lbl: NodeId,
    session_val: RetainedTextHandle,
    countdown_val: RetainedTextHandle,
    kv_rows: [KvRowDom; KV_COUNT],
    pending_topic: Option<TopicIdx>,
    pending_anchor: Option<NodeId>,
    pending_point: Option<LogicalPoint>,
    hover_entered_at_s: Option<f64>,
    active_topic: Option<TopicIdx>,
    last_countdown_vis: bool,
    last_currency_vis: Option<bool>,
    debounce_gen: Arc<AtomicU64>,
}

impl PreviewCardDom {
    pub fn mount(ctx: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;

        let mut built = None;
        let handle = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(CARD_WIDTH_PX))
            .animate_enter(false)
            .mount_persistent(ctx, |c, root| {
                let hdr = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(18.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(hdr, true);
                let name_lbl = RetainedText::new(
                    RetainedTextMode::FixedBox,
                    TextRole::PanelTitle,
                    p.text_primary,
                )
                .tabular(true)
                .align(TextAlign::Start)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0)),
                )
                .mount(c, hdr, "");
                let code_lbl = RetainedText::new(
                    RetainedTextMode::IntrinsicTabularSans,
                    TextRole::NumericCompact,
                    p.text_muted,
                )
                .tabular(true)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(LayoutStyle::default().flex_shrink(0.0))
                .mount(c, hdr, "");

                let quote_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(18.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(quote_row, true);
                let price_lbl = RetainedText::new(
                    RetainedTextMode::IntrinsicTabularSans,
                    TextRole::Numeric,
                    p.text_primary,
                )
                .tabular(true)
                .align(TextAlign::Start)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0)),
                )
                .mount(c, quote_row, "--");
                let pct_lbl = RetainedText::new(
                    RetainedTextMode::IntrinsicTabularSans,
                    TextRole::Numeric,
                    p.text_muted,
                )
                .tabular(true)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(LayoutStyle::default().flex_shrink(0.0))
                .mount(c, quote_row, "--");

                let div = Separator::horizontal().mount(c, root);
                c.window.set_pointer_transparent(div, true);

                let sess_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(16.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(sess_row, true);
                let session_lbl = c.mount_text_styled(
                    sess_row,
                    lang.text("widget.market_indices.hover.session"),
                    single_line_style(&c.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                    LayoutStyle::default().flex_shrink(0.0),
                );
                c.window.set_pointer_transparent(session_lbl, true);
                let sess_right = c.mount_box(
                    sess_row,
                    LayoutStyle::default()
                        .row()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .align_center()
                        .justify_end()
                        .gap(px(6.0), px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(sess_right, true);
                let session_val = RetainedText::new(
                    RetainedTextMode::IntrinsicTabularSans,
                    TextRole::Meta,
                    p.text_primary,
                )
                .tabular(true)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(LayoutStyle::default().flex_shrink(0.0))
                .mount(c, sess_right, "");
                let countdown_val = RetainedText::new(
                    RetainedTextMode::IntrinsicTabularSans,
                    TextRole::Meta,
                    p.text_muted,
                )
                .tabular(true)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(LayoutStyle::default().display_none())
                .mount(c, sess_right, "");

                let keys = kv_label_keys();
                let kv_rows = std::array::from_fn(|i| {
                    let r = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(16.0))
                            .flex_shrink(0.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.sm, px(0.0))
                            .overflow_hidden(),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(r, true);
                    let lbl = c.mount_text_styled(
                        r,
                        lang.text(keys[i]),
                        single_line_style(&c.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                        LayoutStyle::default().width(px(88.0)).flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(lbl, true);
                    let val = RetainedText::new(
                        RetainedTextMode::IntrinsicTabularSans,
                        TextRole::NumericCompact,
                        p.text_secondary,
                    )
                    .tabular(true)
                    .align(TextAlign::End)
                    .wrap(TextWrap::NoWrap)
                    .overflow(TextOverflow::Ellipsis)
                    .max_lines(Some(1))
                    .pointer_transparent(true)
                    .layout(
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_basis(px(0.0))
                            .min_width(px(0.0)),
                    )
                    .mount(c, r, "--");
                    KvRowDom { root: r, lbl, val }
                });

                built = Some((
                    name_lbl,
                    code_lbl,
                    price_lbl,
                    pct_lbl,
                    session_lbl,
                    session_val,
                    countdown_val,
                    kv_rows,
                ));
            });

        let (
            name_lbl,
            code_lbl,
            price_lbl,
            pct_lbl,
            session_lbl,
            session_val,
            countdown_val,
            kv_rows,
        ) = built.expect("preview card nodes");

        Self {
            handle,
            name_lbl,
            code_lbl,
            price_lbl,
            pct_lbl,
            session_lbl,
            session_val,
            countdown_val,
            kv_rows,
            pending_topic: None,
            pending_anchor: None,
            pending_point: None,
            hover_entered_at_s: None,
            active_topic: None,
            last_countdown_vis: false,
            last_currency_vis: None,
            debounce_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub const fn is_visible(&self) -> bool {
        self.handle.is_visible()
    }

    pub const fn root(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.handle.root())
        } else {
            None
        }
    }

    pub const fn active_topic(&self) -> Option<TopicIdx> {
        self.active_topic
    }

    pub const fn pending_topic(&self) -> Option<TopicIdx> {
        self.pending_topic
    }

    pub fn has_visible_countdown(&self, engine: &MarketIndicesEngine) -> bool {
        if !self.handle.is_visible() {
            return false;
        }
        self.active_topic
            .and_then(|t| engine.topic(t))
            .is_some_and(|rec| {
                rec.session.next_status.is_some() && rec.session.next_transition_ts.is_some()
            })
    }

    pub fn set_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        offset: UtcOffset,
        now_sec: i64,
        topic: Option<TopicIdx>,
        anchor: Option<NodeId>,
        point: Option<LogicalPoint>,
        enable_preview: bool,
        suppressed: bool,
        runtime: &Handle,
        dispatcher: &Dispatcher,
    ) {
        if !enable_preview || suppressed {
            self.hide(window, theme);
            return;
        }
        let Some(t) = topic else {
            self.hide(window, theme);
            return;
        };

        if self.handle.is_visible() && self.active_topic == Some(t) {
            self.pending_topic = Some(t);
            self.pending_anchor = anchor;
            self.pending_point = point;
            self.reposition(window, theme);
            return;
        }

        if self.pending_topic == Some(t) {
            self.pending_anchor = anchor;
            self.pending_point = point;
            if self
                .hover_entered_at_s
                .is_some_and(|s| window.clock_s() - s >= DEBOUNCE_S)
            {
                self.show_topic(window, theme, lang, engine, t, offset, now_sec);
            }
            return;
        }

        if self.handle.is_visible() {
            self.handle.hide(window, theme);
            self.active_topic = None;
        }

        self.pending_topic = Some(t);
        self.pending_anchor = anchor;
        self.pending_point = point;
        self.hover_entered_at_s = Some(window.clock_s());

        let token_gen = self.debounce_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let gen_ref = Arc::clone(&self.debounce_gen);
        let disp = dispatcher.clone();
        runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(185)).await;
            if gen_ref.load(Ordering::Acquire) == token_gen {
                disp.wake();
            }
        });
    }

    pub fn poll_debounce(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        offset: UtcOffset,
        now_sec: i64,
        suppressed: bool,
    ) -> bool {
        if suppressed {
            let was_open = self.handle.is_visible() || self.pending_topic.is_some();
            if was_open || self.active_topic.is_some() {
                self.hide(window, theme);
            }
            return was_open;
        }
        if self.handle.is_visible() {
            return false;
        }
        let (Some(t), Some(entered_s)) = (self.pending_topic, self.hover_entered_at_s) else {
            return false;
        };
        if window.clock_s() - entered_s >= DEBOUNCE_S {
            self.show_topic(window, theme, lang, engine, t, offset, now_sec);
            return self.handle.is_visible();
        }
        false
    }

    pub fn refresh_if_visible(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        offset: UtcOffset,
        now_sec: i64,
    ) {
        if self.handle.is_visible()
            && let Some(t) = self.active_topic
        {
            self.sync_content(window, theme, lang, engine, t, offset, now_sec);
        }
    }

    pub fn sync_countdown_only(
        &mut self,
        window: &mut Window,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        now_sec: i64,
    ) {
        if !self.handle.is_visible() {
            return;
        }
        let Some(t) = self.active_topic else {
            return;
        };
        self.sync_countdown_inner(window, lang, engine, t, now_sec);
    }

    fn sync_countdown_inner(
        &mut self,
        window: &mut Window,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        now_sec: i64,
    ) {
        let next = engine.topic(topic).and_then(|rec| {
            rec.session
                .next_status
                .zip(rec.session.countdown_seconds(now_sec))
                .map(|(ns, secs)| format_countdown_localized(lang, ns, secs))
        });
        match next {
            Some(txt) => {
                if !self.last_countdown_vis {
                    self.last_countdown_vis = true;
                    let _ = window.set_layout_style(
                        self.countdown_val.node(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                }
                let _ = self.countdown_val.set_text(window, txt.as_str());
            }
            None => {
                if self.last_countdown_vis {
                    self.last_countdown_vis = false;
                    let _ = window.set_layout_style(
                        self.countdown_val.node(),
                        LayoutStyle::default().display_none(),
                    );
                }
                let _ = self.countdown_val.set_text(window, "");
            }
        }
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.pending_topic = None;
        self.pending_anchor = None;
        self.pending_point = None;
        self.hover_entered_at_s = None;
        self.active_topic = None;
        self.debounce_gen.fetch_add(1, Ordering::AcqRel);
        if self.handle.is_visible() {
            self.handle.hide(window, theme);
        }
    }

    pub fn on_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        offset: UtcOffset,
        now_sec: i64,
    ) {
        let p = theme.palette;
        self.handle.apply_theme(window, theme);
        let _ = window.set_text(
            self.session_lbl,
            lang.text("widget.market_indices.hover.session"),
        );
        window.set_text_color(self.session_lbl, p.text_muted);
        self.name_lbl.sync_theme(window, theme, p.text_primary);
        self.code_lbl.sync_theme(window, theme, p.text_muted);
        self.price_lbl.sync_theme(window, theme, p.text_primary);
        self.pct_lbl.sync_theme(window, theme, p.text_muted);
        self.session_val.sync_theme(window, theme, p.text_primary);
        self.countdown_val.sync_theme(window, theme, p.text_muted);
        for (row, key) in self.kv_rows.iter_mut().zip(kv_label_keys()) {
            let _ = window.set_text(row.lbl, lang.text(key));
            window.set_text_color(row.lbl, p.text_muted);
            row.val.sync_theme(window, theme, p.text_secondary);
        }
        self.last_currency_vis = None;
        if self.handle.is_visible()
            && let Some(t) = self.active_topic
        {
            self.sync_content(window, theme, lang, engine, t, offset, now_sec);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.debounce_gen.fetch_add(1, Ordering::AcqRel);
        self.pending_topic = None;
        self.active_topic = None;
        self.handle.unmount(window);
    }

    fn show_topic(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        offset: UtcOffset,
        now_sec: i64,
    ) {
        if engine.topic(topic).is_none() {
            return;
        }
        self.active_topic = Some(topic);
        self.sync_content(window, theme, lang, engine, topic, offset, now_sec);
        self.reposition(window, theme);
    }

    fn reposition(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(pt) = self.pending_point {
            self.handle.show_at_point(window, pt, None, theme);
        } else if let Some(anchor) = self.pending_anchor
            && window.is_alive(anchor)
        {
            self.handle.show_anchored(window, anchor, theme);
        } else {
            let vp = window.viewport();
            let center = LogicalPoint::new(px(vp.width.0 * 0.5), px(vp.height.0 * 0.5));
            self.handle.show_at_point(window, center, None, theme);
        }
    }

    fn sync_content(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        offset: UtcOffset,
        now_sec: i64,
    ) {
        let Some(rec) = engine.topic(topic) else {
            return;
        };
        let p = theme.palette;
        let is_zh = lang.current() == Locale::ZhCn;

        let _ = self.name_lbl.set_text(window, rec.localized_name(is_zh));
        let _ = self.code_lbl.set_text(window, rec.code.as_str());

        let sess_col = session_status_color(rec.session.status, &p);
        let sess_txt = format_session_state(lang, rec.session.status);
        let _ = self
            .session_val
            .set_text_and_color(window, sess_txt.as_str(), sess_col);
        self.sync_countdown_inner(window, lang, engine, topic, now_sec);

        let dec = rec.clamped_decimals();
        let (price_txt, pct_txt, price_col, delta_col, vals) = if let Some(q) = rec.quote {
            let p_col = match q.direction {
                MoveDirection::Up => p.market_up,
                MoveDirection::Down => p.market_down,
                MoveDirection::Flat => p.text_primary,
            };
            let d_col = match q.direction {
                MoveDirection::Up => p.market_up,
                MoveDirection::Down => p.market_down,
                MoveDirection::Flat => p.text_secondary,
            };
            (
                format_price(q.last_price, dec, rec.asset_class),
                format_change_pct(q.change_pct),
                p_col,
                d_col,
                [
                    format_price(q.open_price, dec, rec.asset_class),
                    format_price(q.high_price, dec, rec.asset_class),
                    format_price(q.low_price, dec, rec.asset_class),
                    format_price(q.prev_close_price, dec, rec.asset_class),
                    format_compare_value(q.open_gap, rec.asset_class),
                    format_compare_value(q.amplitude, rec.asset_class),
                    format_range_pos(q.range_pos),
                    format_hhmmss(q.timestamp_ms, offset),
                    rec.currency.clone().unwrap_or_default(),
                ],
            )
        } else {
            (
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                p.text_muted,
                p.text_muted,
                [
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--:--:--"),
                    rec.currency.clone().unwrap_or_default(),
                ],
            )
        };

        let _ = self
            .price_lbl
            .set_text_and_color(window, price_txt.as_str(), price_col);
        let _ = self
            .pct_lbl
            .set_text_and_color(window, pct_txt.as_str(), delta_col);

        for (idx, (row, val_txt)) in self.kv_rows.iter_mut().zip(vals).enumerate() {
            if idx == KV_COUNT - 1 {
                let show_cur = !val_txt.is_empty();
                if self.last_currency_vis != Some(show_cur) {
                    self.last_currency_vis = Some(show_cur);
                    let _ = window.set_layout_style(
                        row.root,
                        if show_cur {
                            LayoutStyle::default()
                                .row()
                                .width_percent(1.0)
                                .height(px(16.0))
                                .flex_shrink(0.0)
                                .align_center()
                                .justify_between()
                                .gap(theme.spacing.sm, px(0.0))
                                .overflow_hidden()
                        } else {
                            LayoutStyle::default().display_none()
                        },
                    );
                }
                if show_cur {
                    let _ = row.val.set_text(window, val_txt.as_str());
                }
            } else {
                let _ = row.val.set_text(window, val_txt.as_str());
            }
        }
    }
}

fn kv_label_keys() -> [&'static str; KV_COUNT] {
    [
        "widget.market_indices.hover.open",
        "widget.market_indices.hover.high",
        "widget.market_indices.hover.low",
        "widget.market_indices.hover.prev_close",
        "widget.market_indices.hover.open_gap",
        "widget.market_indices.hover.amplitude",
        "widget.market_indices.hover.range_pos",
        "widget.market_indices.hover.updated",
        "widget.market_indices.hover.currency",
    ]
}

fn single_line_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color).tabular();
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}
