use i18n::translate::Translate;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    context::UiContext,
    controls::{key_value::KeyValueRow, plot::hover_card::PlotHoverCardHandle},
    math::{LogicalPoint, px},
    theme::Theme,
    tree::NodeId,
};

use crate::{
    address_book::AddressBookDocument,
    engine::WalletEngine,
    format::{
        format_compact_usd, format_leverage, format_pct, format_short_address,
        format_signed_compact_usd,
    },
    model::DetailTarget,
};

pub const PREVIEW_CARD_WIDTH_PX: f32 = 264.0;
pub const PREVIEW_HOVER_DWELL_S: f64 = 0.18;

pub struct PreviewCardView {
    card: PlotHoverCardHandle,
    active_target: Option<DetailTarget>,
    last_anchor: Option<LogicalPoint>,
    pending: Option<(DetailTarget, LogicalPoint, f64)>,
}

impl PreviewCardView {
    pub fn mount(ctx: &mut UiContext<'_>, anchor_owner: NodeId) -> Self {
        let card = PlotHoverCardHandle::mount(ctx, anchor_owner, px(PREVIEW_CARD_WIDTH_PX), 6);
        Self {
            card,
            active_target: None,
            last_anchor: None,
            pending: None,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.card.root()
    }

    pub const fn is_visible(&self) -> bool {
        self.card.is_visible()
    }

    pub fn active_target(&self) -> Option<&DetailTarget> {
        self.active_target.as_ref()
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn next_dwell_deadline_s(&self) -> Option<f64> {
        self.pending
            .as_ref()
            .map(|(_, _, at)| *at + PREVIEW_HOVER_DWELL_S)
    }

    pub fn on_hover_change(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: Option<DetailTarget>,
        point: Option<LogicalPoint>,
        now_s: f64,
        book: &AddressBookDocument,
        engine: &WalletEngine,
        tr: &Translate,
    ) {
        if window.active_tooltip().is_some() {
            self.hide(window);
            return;
        }
        let Some(target) = target else {
            self.hide(window);
            return;
        };
        let Some(anchor) = point else {
            self.hide(window);
            return;
        };
        if self.active_target.as_ref() == Some(&target) && self.card.is_visible() {
            self.last_anchor = Some(anchor);
            self.card.move_to(window, anchor);
            return;
        }
        if self.card.is_visible() {
            self.present_target(window, theme, target, anchor, book, engine, tr);
        } else {
            self.pending = Some((target, anchor, now_s));
        }
    }

    pub fn on_hover_move(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: &DetailTarget,
        point: LogicalPoint,
        now_s: f64,
        book: &AddressBookDocument,
        engine: &WalletEngine,
        tr: &Translate,
    ) {
        if window.active_tooltip().is_some() {
            self.hide(window);
            return;
        }
        if self.active_target.as_ref() == Some(target) && self.card.is_visible() {
            self.last_anchor = Some(point);
            self.card.move_to(window, point);
            return;
        }
        if let Some((pend_target, pend_pt, started_s)) = &mut self.pending {
            if pend_target == target {
                *pend_pt = point;
                if now_s - *started_s >= PREVIEW_HOVER_DWELL_S {
                    let t = pend_target.clone();
                    self.pending = None;
                    self.present_target(window, theme, t, point, book, engine, tr);
                }
            } else {
                *pend_target = target.clone();
                *pend_pt = point;
                *started_s = now_s;
            }
        } else {
            self.pending = Some((target.clone(), point, now_s));
        }
    }

    pub fn tick_dwell(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        now_s: f64,
        book: &AddressBookDocument,
        engine: &WalletEngine,
        tr: &Translate,
    ) {
        if window.active_tooltip().is_some() {
            self.hide(window);
            return;
        }
        if let Some((target, anchor, started_s)) = self.pending.clone()
            && now_s - started_s >= PREVIEW_HOVER_DWELL_S
        {
            self.pending = None;
            self.present_target(window, theme, target, anchor, book, engine, tr);
        }
    }

    pub fn refresh_if_visible(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        book: &AddressBookDocument,
        engine: &WalletEngine,
        tr: &Translate,
    ) {
        if window.active_tooltip().is_some() {
            self.hide(window);
            return;
        }
        if !self.card.is_visible() {
            return;
        }
        let Some(target) = self.active_target.clone() else {
            return;
        };
        let Some(anchor) = self.last_anchor else {
            return;
        };
        self.present_target(window, theme, target, anchor, book, engine, tr);
    }

    fn present_target(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: DetailTarget,
        anchor: LogicalPoint,
        book: &AddressBookDocument,
        engine: &WalletEngine,
        tr: &Translate,
    ) {
        let p = theme.palette;
        match &target {
            DetailTarget::Bundle(bid) => {
                let Some(bundle) = book.bundle(bid) else {
                    self.hide(window);
                    return;
                };
                let agg = engine.bundle_aggregate(bid).unwrap_or_default();
                let upnl_col = if agg.total_upnl > 0.0 {
                    p.market_up
                } else if agg.total_upnl < 0.0 {
                    p.market_down
                } else {
                    p.text_primary
                };
                let carry_col = if agg.carry_24h_usd > 0.0 {
                    p.market_up
                } else if agg.carry_24h_usd < 0.0 {
                    p.market_down
                } else {
                    p.text_secondary
                };
                let l_eq = tr.text("widget.hyperliquid_wallet.overview.col_equity");
                let l_upnl = tr.text("widget.hyperliquid_wallet.overview.col_upnl");
                let l_margin = tr.text("widget.hyperliquid_wallet.overview.col_margin_risk");
                let l_lev = tr.text("widget.hyperliquid_wallet.overview.preview_eff_leverage");
                let l_pos = tr.text("widget.hyperliquid_wallet.overview.col_positions");
                let l_carry = tr.text("widget.hyperliquid_wallet.positions.funding_carry");

                let v_eq = format_compact_usd(agg.total_equity);
                let v_upnl = format_signed_compact_usd(agg.total_upnl);
                let v_margin = format_pct(agg.margin_usage_pct);
                let v_lev = format_leverage(agg.eff_leverage);
                let v_pos = format_smolstr!("{}", agg.position_count);
                let v_carry = format_signed_compact_usd(agg.carry_24h_usd);

                let member_count = bundle.members.len();
                let footer = if member_count == 1 {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.wallets_count_one",
                        &[("count", &member_count)],
                    )
                } else {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.wallets_count",
                        &[("count", &member_count)],
                    )
                };

                let rows = [
                    KeyValueRow::new(l_eq.as_str(), v_eq.as_str()).mono(true),
                    KeyValueRow::new(l_upnl.as_str(), v_upnl.as_str())
                        .mono(true)
                        .value_color(upnl_col),
                    KeyValueRow::new(l_margin.as_str(), v_margin.as_str()).mono(true),
                    KeyValueRow::new(l_lev.as_str(), v_lev.as_str()).mono(true),
                    KeyValueRow::new(l_pos.as_str(), v_pos.as_str()).mono(true),
                    KeyValueRow::new(l_carry.as_str(), v_carry.as_str())
                        .mono(true)
                        .value_color(carry_col),
                ];
                self.active_target = Some(target);
                self.last_anchor = Some(anchor);
                self.card.present_titled(
                    window,
                    anchor,
                    bundle.name.as_str(),
                    &rows,
                    Some(footer.as_str()),
                );
            }
            DetailTarget::Wallet { address } => {
                let Some(entry) = book.wallet(*address) else {
                    self.hide(window);
                    return;
                };
                let m = engine.account_metrics(*address).unwrap_or_default();
                let upnl_col = if m.total_upnl > 0.0 {
                    p.market_up
                } else if m.total_upnl < 0.0 {
                    p.market_down
                } else {
                    p.text_primary
                };
                let l_eq = tr.text("widget.hyperliquid_wallet.overview.col_equity");
                let l_perp = tr.text("widget.hyperliquid_wallet.overview.preview_perp_equity");
                let l_spot = tr.text("widget.hyperliquid_wallet.overview.preview_spot_equity");
                let l_upnl = tr.text("widget.hyperliquid_wallet.overview.col_upnl");
                let l_margin = tr.text("widget.hyperliquid_wallet.overview.col_margin_risk");
                let l_lev = tr.text("widget.hyperliquid_wallet.overview.preview_eff_leverage");

                let v_eq = format_compact_usd(m.total_equity);
                let v_perp = format_compact_usd(m.perp_equity);
                let v_spot = format_compact_usd(m.spot_equity);
                let v_upnl = format_signed_compact_usd(m.total_upnl);
                let v_margin = format_pct(m.margin_usage_pct);
                let v_lev = format_leverage(m.eff_leverage);

                let short_addr = format_short_address(*address);
                let sub_count = engine.state(*address).map_or(0, |s| s.sub_accounts.len());
                let footer: SmolStr = if sub_count > 0 {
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
                    format_smolstr!("{short_addr} · {sub_txt}")
                } else {
                    short_addr
                };

                let title = entry.display_name();
                let rows = [
                    KeyValueRow::new(l_eq.as_str(), v_eq.as_str()).mono(true),
                    KeyValueRow::new(l_perp.as_str(), v_perp.as_str()).mono(true),
                    KeyValueRow::new(l_spot.as_str(), v_spot.as_str()).mono(true),
                    KeyValueRow::new(l_upnl.as_str(), v_upnl.as_str())
                        .mono(true)
                        .value_color(upnl_col),
                    KeyValueRow::new(l_margin.as_str(), v_margin.as_str()).mono(true),
                    KeyValueRow::new(l_lev.as_str(), v_lev.as_str()).mono(true),
                ];
                self.active_target = Some(target);
                self.last_anchor = Some(anchor);
                self.card.present_titled(
                    window,
                    anchor,
                    title.as_str(),
                    &rows,
                    Some(footer.as_str()),
                );
            }
            DetailTarget::SubAccount { parent, sub } => {
                let m = engine.account_metrics(*sub).unwrap_or_default();
                let upnl_col = if m.total_upnl > 0.0 {
                    p.market_up
                } else if m.total_upnl < 0.0 {
                    p.market_down
                } else {
                    p.text_primary
                };
                let sub_name = engine
                    .state(*parent)
                    .and_then(|st| {
                        st.sub_accounts
                            .iter()
                            .find(|s| s.sub_account_user == *sub)
                            .map(|s| s.name.clone())
                    })
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format_short_address(*sub));
                let parent_name = book
                    .wallet(*parent)
                    .map(|w| w.display_name())
                    .unwrap_or_else(|| format_short_address(*parent));
                let l_eq = tr.text("widget.hyperliquid_wallet.overview.col_equity");
                let l_upnl = tr.text("widget.hyperliquid_wallet.overview.col_upnl");
                let l_margin = tr.text("widget.hyperliquid_wallet.overview.col_margin_risk");
                let l_lev = tr.text("widget.hyperliquid_wallet.overview.preview_eff_leverage");
                let l_pos = tr.text("widget.hyperliquid_wallet.overview.col_positions");
                let l_with = tr.text("widget.hyperliquid_wallet.overview.preview_withdrawable");

                let v_eq = format_compact_usd(m.total_equity);
                let v_upnl = format_signed_compact_usd(m.total_upnl);
                let v_margin = format_pct(m.margin_usage_pct);
                let v_lev = format_leverage(m.eff_leverage);
                let v_pos = format_smolstr!("{}", m.position_count);
                let v_with = format_compact_usd(m.withdrawable);

                let rows = [
                    KeyValueRow::new(l_eq.as_str(), v_eq.as_str()).mono(true),
                    KeyValueRow::new(l_upnl.as_str(), v_upnl.as_str())
                        .mono(true)
                        .value_color(upnl_col),
                    KeyValueRow::new(l_margin.as_str(), v_margin.as_str()).mono(true),
                    KeyValueRow::new(l_lev.as_str(), v_lev.as_str()).mono(true),
                    KeyValueRow::new(l_pos.as_str(), v_pos.as_str()).mono(true),
                    KeyValueRow::new(l_with.as_str(), v_with.as_str()).mono(true),
                ];
                let footer = format_smolstr!("{} · {}", parent_name, format_short_address(*sub));
                self.active_target = Some(target);
                self.last_anchor = Some(anchor);
                self.card.present_titled(
                    window,
                    anchor,
                    sub_name.as_str(),
                    &rows,
                    Some(footer.as_str()),
                );
            }
        }
    }

    pub fn hide(&mut self, window: &mut Window) {
        self.active_target = None;
        self.last_anchor = None;
        self.pending = None;
        self.card.hide(window);
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.card.sync_theme(window, theme);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.active_target = None;
        self.last_anchor = None;
        self.pending = None;
        self.card.unmount(window);
    }
}
