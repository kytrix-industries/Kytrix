use std::{
    borrow::Cow,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use data_core::stream::{
    DataStream, PushOutcome, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
    data_stream_channel,
};
use http::HeaderMap;
use market_model::{
    error::MarketError, instrument::ListingKey, market::OrderBookUpdate, venue::VenueId,
};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{WsConnKey, WsMessageFilter, WsSession, WsSubscribeOptions, WsSubscription},
};
use serde::{
    Deserialize, Deserializer,
    de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::ws::{Utf8Bytes, WsMessage};

use crate::{
    dto::{BorrowedCowStr, OkxBookAction, OkxWsArgRef, OkxWsBookWire},
    endpoints::{OKX_ROUTE_KEY, OkxEndpoints, okx_heartbeat},
    parse::parse_ws_book,
};

pub(crate) const WS_SUB_CAPACITY: usize = 256;

#[derive(Clone, Copy)]
pub(crate) enum OkxWsTarget {
    Public,
    Business,
}

#[derive(Clone)]
pub enum OkxWsFilter {
    Instrument {
        channel: SmolStr,
        inst_id: SmolStr,
    },
    InstType {
        channel: SmolStr,
        inst_type: &'static str,
    },
}

fn push_json_escaped(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn format_u64_stack(mut val: u64, buf: &mut [u8; 20]) -> &str {
    if val == 0 {
        buf[19] = b'0';
        return std::str::from_utf8(&buf[19..]).unwrap_or("0");
    }
    let mut pos = 20;
    while val > 0 {
        pos -= 1;
        buf[pos] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    std::str::from_utf8(&buf[pos..]).unwrap_or("0")
}

impl OkxWsFilter {
    pub fn topic_key(&self) -> SmolStr {
        match self {
            Self::Instrument { channel, inst_id } => format_smolstr!("inst:{channel}:{inst_id}"),
            Self::InstType { channel, inst_type } => format_smolstr!("type:{channel}:{inst_type}"),
        }
    }

    pub(crate) fn matches_parts(
        &self,
        channel: &str,
        inst_id: Option<&str>,
        inst_type: Option<&str>,
    ) -> bool {
        match self {
            Self::Instrument {
                channel: expected_ch,
                inst_id: expected_id,
            } => channel == expected_ch.as_str() && inst_id == Some(expected_id.as_str()),
            Self::InstType {
                channel: expected_ch,
                inst_type: expected_type,
            } => channel == expected_ch.as_str() && inst_type == Some(*expected_type),
        }
    }

    pub(crate) fn matches_ref(&self, arg: &OkxWsArgRef<'_>) -> bool {
        self.matches_parts(
            arg.channel.as_ref(),
            arg.inst_id.as_deref(),
            arg.inst_type.as_deref(),
        )
    }

    pub fn to_request(&self, id: u64, op: &'static str) -> WsMessage {
        let mut id_buf = [0u8; 20];
        let id_str = format_u64_stack(id, &mut id_buf);
        let mut out = String::with_capacity(96);
        out.push_str("{\"id\":");
        push_json_escaped(&mut out, id_str);
        out.push_str(",\"op\":\"");
        out.push_str(op);
        out.push_str("\",\"args\":[{\"channel\":");
        match self {
            Self::Instrument { channel, inst_id } => {
                push_json_escaped(&mut out, channel.as_str());
                out.push_str(",\"instId\":");
                push_json_escaped(&mut out, inst_id.as_str());
            }
            Self::InstType { channel, inst_type } => {
                push_json_escaped(&mut out, channel.as_str());
                out.push_str(",\"instType\":");
                push_json_escaped(&mut out, inst_type);
            }
        }
        out.push_str("}]}");
        WsMessage::Text(Utf8Bytes::from(out))
    }

    fn into_ws_filter(self, active_sub_id: Arc<AtomicU64>) -> WsMessageFilter {
        Arc::new(move |msg| match msg {
            WsMessage::Text(text) => {
                let sub_id = active_sub_id.load(Ordering::Acquire);
                okx_ws_matches_filter(text.as_str(), sub_id, &self)
            }
            _ => false,
        })
    }
}

pub fn okx_ws_matches_filter(text: &str, sub_id: u64, filter: &OkxWsFilter) -> bool {
    if text == "pong" {
        return false;
    }
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return false;
    }
    i += 1;

    let mut id_buf = [0u8; 20];
    let sub_id_str = format_u64_stack(sub_id, &mut id_buf);
    let mut saw_error_event = false;
    let mut saw_id: Option<&str> = None;

    loop {
        i = skip_ws(bytes, i);
        match bytes.get(i) {
            Some(&b'}') | None => break,
            Some(&b',') => {
                i += 1;
                continue;
            }
            Some(&b'"') => {}
            _ => return true,
        }
        let Some((key, next_i, key_escaped)) = scan_json_str(bytes, i) else {
            return true;
        };
        if key_escaped {
            return true;
        }
        i = skip_ws(bytes, next_i);
        if bytes.get(i) != Some(&b':') {
            return true;
        }
        i = skip_ws(bytes, i + 1);

        match key {
            "event" => {
                let Some((val, next_v, val_escaped)) = scan_json_str(bytes, i) else {
                    return true;
                };
                if val_escaped {
                    return true;
                }
                if val != "error" {
                    return false;
                }
                saw_error_event = true;
                if let Some(id_val) = saw_id {
                    return id_val == sub_id_str;
                }
                i = next_v;
            }
            "id" => {
                let Some((val, next_v, val_escaped)) = scan_json_str(bytes, i) else {
                    let Some(end_v) = skip_json_value(bytes, i) else {
                        return true;
                    };
                    i = end_v;
                    continue;
                };
                if val_escaped {
                    return true;
                }
                if saw_error_event {
                    return val == sub_id_str;
                }
                saw_id = Some(val);
                i = next_v;
            }
            "arg" => {
                return scan_okx_arg_object(bytes, i, filter).unwrap_or(true);
            }
            _ => {
                let Some(end_v) = skip_json_value(bytes, i) else {
                    return true;
                };
                i = end_v;
            }
        }
    }

    if saw_error_event {
        return saw_id == Some(sub_id_str);
    }
    false
}

fn scan_okx_arg_object(bytes: &[u8], start: usize, filter: &OkxWsFilter) -> Option<bool> {
    if bytes.get(start) != Some(&b'{') {
        return None;
    }
    let mut i = start + 1;
    let mut channel: Option<&str> = None;
    let mut inst_id: Option<&str> = None;
    let mut inst_type: Option<&str> = None;

    loop {
        i = skip_ws(bytes, i);
        match bytes.get(i) {
            Some(&b'}') => {
                let ch = channel?;
                return Some(filter.matches_parts(ch, inst_id, inst_type));
            }
            Some(&b',') => {
                i += 1;
                continue;
            }
            Some(&b'"') => {}
            _ => return None,
        }
        let (key, next_i, key_escaped) = scan_json_str(bytes, i)?;
        if key_escaped {
            return None;
        }
        i = skip_ws(bytes, next_i);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(bytes, i + 1);
        match key {
            "channel" => {
                let (val, next_v, escaped) = scan_json_str(bytes, i)?;
                if escaped {
                    return None;
                }
                channel = Some(val);
                i = next_v;
            }
            "instId" => {
                let (val, next_v, escaped) = scan_json_str(bytes, i)?;
                if escaped {
                    return None;
                }
                inst_id = Some(val);
                i = next_v;
            }
            "instType" => {
                let (val, next_v, escaped) = scan_json_str(bytes, i)?;
                if escaped {
                    return None;
                }
                inst_type = Some(val);
                i = next_v;
            }
            _ => {
                i = skip_json_value(bytes, i)?;
            }
        }
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while let Some(&b) = bytes.get(i) {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn scan_json_str(bytes: &[u8], start: usize) -> Option<(&str, usize, bool)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    let mut escaped = false;
    while let Some(&b) = bytes.get(i) {
        if b == b'\\' {
            escaped = true;
            i = i.checked_add(2)?;
            continue;
        }
        if b == b'"' {
            let slice = std::str::from_utf8(&bytes[start + 1..i]).ok()?;
            return Some((slice, i + 1, escaped));
        }
        i += 1;
    }
    None
}

fn skip_json_value(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start)?;
    match first {
        b'"' => scan_json_str(bytes, start).map(|(_, next, _)| next),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = start;
            while let Some(&b) = bytes.get(i) {
                match b {
                    b'"' => {
                        let (_, next, _) = scan_json_str(bytes, i)?;
                        i = next;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth = depth.checked_sub(1)?;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = start;
            while let Some(&b) = bytes.get(i) {
                if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                    break;
                }
                i += 1;
            }
            (i > start).then_some(i)
        }
    }
}

pub enum OkxWsDecode<T> {
    Ignore,
    ProtocolError,
    MatchedParseError,
    Payload {
        action: Option<OkxBookAction>,
        data: Vec<T>,
    },
}

struct OkxWsPushSeed<'f, T> {
    sub_id_str: &'f str,
    filter: &'f OkxWsFilter,
    marker: std::marker::PhantomData<fn() -> T>,
}

enum RawPushOutcome<T> {
    Ok(OkxWsDecode<T>),
}

impl<'de, 'f, T: Deserialize<'de>> DeserializeSeed<'de> for OkxWsPushSeed<'f, T> {
    type Value = RawPushOutcome<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct PushVisitor<'f, T> {
            sub_id_str: &'f str,
            filter: &'f OkxWsFilter,
            marker: std::marker::PhantomData<fn() -> T>,
        }

        impl<'de, 'f, T: Deserialize<'de>> Visitor<'de> for PushVisitor<'f, T> {
            type Value = RawPushOutcome<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx websocket frame")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut event: Option<Cow<'de, str>> = None;
                let mut id: Option<Cow<'de, str>> = None;
                let mut action: Option<OkxBookAction> = None;
                let mut arg_matched: Option<bool> = None;
                let mut data: Option<Vec<T>> = None;
                let mut deferred_data: Option<&'de RawValue> = None;

                while let Some(BorrowedCowStr(key)) = map.next_key::<BorrowedCowStr<'de>>()? {
                    match key.as_ref() {
                        "event" => {
                            event = Some(map.next_value::<BorrowedCowStr<'de>>()?.0);
                        }
                        "id" => {
                            id = Some(map.next_value::<BorrowedCowStr<'de>>()?.0);
                        }
                        "action" => {
                            let BorrowedCowStr(val) = map.next_value::<BorrowedCowStr<'de>>()?;
                            action = match val.as_ref() {
                                "snapshot" => Some(OkxBookAction::Snapshot),
                                "update" => Some(OkxBookAction::Update),
                                _ => None,
                            };
                        }
                        "arg" => {
                            let arg = map.next_value::<OkxWsArgRef<'de>>()?;
                            arg_matched = Some(self.filter.matches_ref(&arg));
                        }
                        "data" => {
                            if event.is_some() || arg_matched == Some(false) {
                                let _ = map.next_value::<IgnoredAny>()?;
                            } else if arg_matched == Some(true) {
                                match map.next_value::<Vec<T>>() {
                                    Ok(items) => data = Some(items),
                                    Err(_) => {
                                        return Ok(RawPushOutcome::Ok(
                                            OkxWsDecode::MatchedParseError,
                                        ));
                                    }
                                }
                            } else {
                                deferred_data = Some(map.next_value::<&'de RawValue>()?);
                            }
                        }
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }

                if let Some(ev) = event {
                    return if ev == "error" && id.as_deref() == Some(self.sub_id_str) {
                        Ok(RawPushOutcome::Ok(OkxWsDecode::ProtocolError))
                    } else {
                        Ok(RawPushOutcome::Ok(OkxWsDecode::Ignore))
                    };
                }
                if arg_matched != Some(true) {
                    return Ok(RawPushOutcome::Ok(OkxWsDecode::Ignore));
                }
                if let Some(items) = data {
                    return Ok(RawPushOutcome::Ok(OkxWsDecode::Payload {
                        action,
                        data: items,
                    }));
                }
                if let Some(raw) = deferred_data {
                    return match serde_json::from_str::<Vec<T>>(raw.get()) {
                        Ok(items) => Ok(RawPushOutcome::Ok(OkxWsDecode::Payload {
                            action,
                            data: items,
                        })),
                        Err(_) => Ok(RawPushOutcome::Ok(OkxWsDecode::MatchedParseError)),
                    };
                }
                Ok(RawPushOutcome::Ok(OkxWsDecode::Payload {
                    action,
                    data: Vec::new(),
                }))
            }
        }

        deserializer.deserialize_map(PushVisitor {
            sub_id_str: self.sub_id_str,
            filter: self.filter,
            marker: std::marker::PhantomData,
        })
    }
}

pub fn decode_okx_ws_push<'a, T: Deserialize<'a>>(
    text: &'a str,
    sub_id: u64,
    filter: &OkxWsFilter,
) -> OkxWsDecode<T> {
    if text == "pong" {
        return OkxWsDecode::Ignore;
    }
    let mut id_buf = [0u8; 20];
    let sub_id_str = format_u64_stack(sub_id, &mut id_buf);
    let mut de = serde_json::Deserializer::from_str(text);
    let seed = OkxWsPushSeed::<T> {
        sub_id_str,
        filter,
        marker: std::marker::PhantomData,
    };
    match seed.deserialize(&mut de) {
        Ok(RawPushOutcome::Ok(OkxWsDecode::MatchedParseError)) => OkxWsDecode::MatchedParseError,
        Ok(RawPushOutcome::Ok(res)) => {
            if de.end().is_err() {
                OkxWsDecode::Ignore
            } else {
                res
            }
        }
        Err(_) => {
            if okx_ws_matches_filter(text, sub_id, filter) && text.contains("\"arg\"") {
                OkxWsDecode::MatchedParseError
            } else {
                OkxWsDecode::Ignore
            }
        }
    }
}

pub(crate) async fn connect_ws(
    ctx: &VenueContext,
    endpoints: &OkxEndpoints,
    target: OkxWsTarget,
) -> Result<Arc<WsSession>, MarketError> {
    let (scope, url) = match target {
        OkxWsTarget::Public => (SmolStr::new_static("public"), endpoints.ws_public_url()),
        OkxWsTarget::Business => (SmolStr::new_static("business"), endpoints.ws_business_url()),
    };
    let key = WsConnKey {
        venue: VenueId::Okx,
        scope,
        url,
    };
    ctx.ws_pool
        .get_or_connect(
            key,
            OKX_ROUTE_KEY,
            HeaderMap::new(),
            Some(okx_heartbeat()),
            &ctx.transport.lifecycle().token(),
        )
        .await
}

pub(crate) fn subscribe_session(
    session: Arc<WsSession>,
    sub_id: u64,
    unsub_id: u64,
    filter: &OkxWsFilter,
) -> Result<(Arc<WsSession>, WsSubscription, Arc<AtomicU64>), MarketError> {
    let sub_msg = filter.to_request(sub_id, "subscribe");
    let unsub_msg = filter.to_request(unsub_id, "unsubscribe");
    let active_sub_id = Arc::new(AtomicU64::new(sub_id));
    let options = WsSubscribeOptions::new(WS_SUB_CAPACITY)
        .with_topic(filter.topic_key(), sub_msg, Some(unsub_msg))
        .with_filter(filter.clone().into_ws_filter(Arc::clone(&active_sub_id)));
    let ws_sub = session.subscribe_with_options(options)?;
    Ok((session, ws_sub, active_sub_id))
}

pub(crate) async fn open_ws_subscription(
    ctx: &VenueContext,
    endpoints: &OkxEndpoints,
    target: OkxWsTarget,
    next_ws_id: &AtomicU64,
    filter: &OkxWsFilter,
) -> Result<(Arc<WsSession>, WsSubscription, Arc<AtomicU64>), MarketError> {
    let session = connect_ws(ctx, endpoints, target).await?;
    let sub_id = next_ws_id.fetch_add(1, Ordering::Relaxed) + 1;
    let unsub_id = next_ws_id.fetch_add(1, Ordering::Relaxed) + 1;
    subscribe_session(session, sub_id, unsub_id, filter)
}

pub(crate) fn spawn_ws_stream<T, F>(
    ctx: &VenueContext,
    ws_sub: WsSubscription,
    active_sub_id: Arc<AtomicU64>,
    filter: OkxWsFilter,
    handle_text: F,
) -> DataStream<T>
where
    T: Send + 'static,
    F: Fn(&str, u64, &OkxWsFilter, &StreamProducer<T>) -> TextFrameControl + Send + 'static,
{
    let (producer, out_stream) = data_stream_channel(WS_SUB_CAPACITY);
    ctx.runtime.spawn(async move {
        let (raw, guard) = ws_sub.into_parts();
        drive_text_stream(raw, producer, active_sub_id, filter, handle_text).await;
        drop(guard);
    });
    out_stream
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextFrameControl {
    Continue,
    ProtocolError,
    Closed,
}

pub(crate) async fn drive_text_stream<T, F>(
    mut raw: DataStream<WsMessage>,
    producer: StreamProducer<T>,
    active_sub_id: Arc<AtomicU64>,
    filter: OkxWsFilter,
    handle_text: F,
) where
    F: Fn(&str, u64, &OkxWsFilter, &StreamProducer<T>) -> TextFrameControl,
{
    let out_cancel = producer.cancel_token();
    loop {
        tokio::select! {
            biased;
            _ = out_cancel.cancelled() => {
                producer.close(StreamCloseReason::Cancelled);
                break;
            }
            ev = raw.recv() => match ev {
                None => {
                    producer.close(StreamCloseReason::Disconnected);
                    break;
                }
                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                    producer.close(reason);
                    break;
                }
                Some(StreamEvent::Status(state)) => producer.set_state(state),
                Some(StreamEvent::GapDetected) => producer.mark_gap(),
                Some(StreamEvent::Item(WsMessage::Text(text))) => {
                    let sub_id = active_sub_id.load(Ordering::Acquire);
                    match handle_text(text.as_str(), sub_id, &filter, &producer) {
                        TextFrameControl::Continue => {}
                        TextFrameControl::ProtocolError => {
                            producer.close(StreamCloseReason::Protocol);
                            break;
                        }
                        TextFrameControl::Closed => {
                            producer.close(StreamCloseReason::Cancelled);
                            break;
                        }
                    }
                }
                Some(StreamEvent::Item(_)) => {}
            },
        }
    }
}

pub struct OkxBookTracker {
    full_snapshot_channel: bool,
    last_seq: Option<u64>,
}

pub enum BookStep {
    Emit(OrderBookUpdate),
    Ignore,
    ResyncGap,
}

impl OkxBookTracker {
    pub const fn new(full_snapshot_channel: bool) -> Self {
        Self {
            full_snapshot_channel,
            last_seq: None,
        }
    }

    pub const fn is_full_snapshot(&self) -> bool {
        self.full_snapshot_channel
    }

    pub fn reset(&mut self) {
        self.last_seq = None;
    }

    pub fn apply(
        &mut self,
        listing: &ListingKey,
        action: Option<OkxBookAction>,
        wire: OkxWsBookWire,
    ) -> BookStep {
        let is_snapshot = self.full_snapshot_channel || action == Some(OkxBookAction::Snapshot);
        let update = parse_ws_book(listing.clone(), is_snapshot, wire);
        if is_snapshot {
            self.last_seq = Some(update.last_sequence);
            return BookStep::Emit(update);
        }
        let Some(expected_prev) = self.last_seq else {
            return BookStep::Ignore;
        };
        if update.previous_sequence == Some(update.last_sequence) {
            if update.last_sequence == expected_prev
                && update.bids.is_empty()
                && update.asks.is_empty()
            {
                return BookStep::Ignore;
            }
            self.last_seq = None;
            return BookStep::ResyncGap;
        }
        if update.previous_sequence != Some(expected_prev) || update.last_sequence <= expected_prev
        {
            self.last_seq = None;
            return BookStep::ResyncGap;
        }
        self.last_seq = Some(update.last_sequence);
        BookStep::Emit(update)
    }
}

pub(crate) struct BookPumpConfig {
    pub session: Option<Arc<WsSession>>,
    pub active_sub_id: Arc<AtomicU64>,
    pub next_ws_id: Arc<AtomicU64>,
    pub listing: ListingKey,
    pub filter: OkxWsFilter,
    pub tracker: OkxBookTracker,
}

pub(crate) fn spawn_book_stream(
    ctx: &VenueContext,
    ws_sub: WsSubscription,
    cfg: BookPumpConfig,
) -> DataStream<OrderBookUpdate> {
    let (producer, out_stream) = data_stream_channel(WS_SUB_CAPACITY);
    ctx.runtime.spawn(async move {
        let (raw, guard) = ws_sub.into_parts();
        drive_book_stream(raw, producer, cfg).await;
        drop(guard);
    });
    out_stream
}

enum ResyncAction {
    Continue,
    Close(StreamCloseReason),
}

async fn trigger_book_resync(
    cfg: &mut BookPumpConfig,
    producer: &StreamProducer<OrderBookUpdate>,
    out_cancel: &CancellationToken,
) -> ResyncAction {
    cfg.tracker.reset();
    producer.mark_gap();
    if cfg.tracker.is_full_snapshot() {
        return ResyncAction::Continue;
    }
    let Some(sess) = cfg.session.as_ref() else {
        return ResyncAction::Continue;
    };
    let unsub_id = cfg.next_ws_id.fetch_add(1, Ordering::Relaxed) + 1;
    let resub_id = cfg.next_ws_id.fetch_add(1, Ordering::Relaxed) + 1;
    cfg.active_sub_id.store(resub_id, Ordering::Release);
    let unsub_msg = cfg.filter.to_request(unsub_id, "unsubscribe");
    let resub_msg = cfg.filter.to_request(resub_id, "subscribe");

    let send_unsub = tokio::select! {
        biased;
        _ = out_cancel.cancelled() => return ResyncAction::Close(StreamCloseReason::Cancelled),
        res = sess.send(unsub_msg) => res,
    };
    if send_unsub.is_err() {
        return ResyncAction::Close(StreamCloseReason::ResyncFailed);
    }

    let send_resub = tokio::select! {
        biased;
        _ = out_cancel.cancelled() => return ResyncAction::Close(StreamCloseReason::Cancelled),
        res = sess.send(resub_msg) => res,
    };
    if send_resub.is_err() {
        return ResyncAction::Close(StreamCloseReason::ResyncFailed);
    }

    ResyncAction::Continue
}

pub(crate) async fn drive_book_stream(
    mut raw: DataStream<WsMessage>,
    producer: StreamProducer<OrderBookUpdate>,
    mut cfg: BookPumpConfig,
) {
    let out_cancel = producer.cancel_token();
    let mut needs_live_restore = false;

    loop {
        tokio::select! {
            biased;
            _ = out_cancel.cancelled() => {
                producer.close(StreamCloseReason::Cancelled);
                break;
            }
            ev = raw.recv() => match ev {
                None => {
                    producer.close(StreamCloseReason::Disconnected);
                    break;
                }
                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                    producer.close(reason);
                    break;
                }
                Some(StreamEvent::Status(state)) => producer.set_state(state),
                Some(StreamEvent::GapDetected) => {
                    needs_live_restore = true;
                    if let ResyncAction::Close(reason) =
                        trigger_book_resync(&mut cfg, &producer, &out_cancel).await
                    {
                        producer.close(reason);
                        break;
                    }
                }
                Some(StreamEvent::Item(WsMessage::Text(text))) => {
                    let sub_id = cfg.active_sub_id.load(Ordering::Acquire);
                    match decode_okx_ws_push::<OkxWsBookWire>(text.as_str(), sub_id, &cfg.filter) {
                        OkxWsDecode::Ignore => {}
                        OkxWsDecode::ProtocolError => {
                            producer.close(StreamCloseReason::Protocol);
                            break;
                        }
                        OkxWsDecode::MatchedParseError => {
                            needs_live_restore = true;
                            if let ResyncAction::Close(reason) =
                                trigger_book_resync(&mut cfg, &producer, &out_cancel).await
                            {
                                producer.close(reason);
                                break;
                            }
                        }
                        OkxWsDecode::Payload { action, data } => {
                            let mut close_reason = None;
                            for wire in data {
                                match cfg.tracker.apply(&cfg.listing, action, wire) {
                                    BookStep::Emit(update) => {
                                        let is_snap = update.is_snapshot;
                                        match producer.try_push(update) {
                                            PushOutcome::Delivered => {
                                                if needs_live_restore && is_snap {
                                                    producer.set_state(StreamState::Live);
                                                    needs_live_restore = false;
                                                }
                                            }
                                            PushOutcome::BackpressureGap => {
                                                needs_live_restore = true;
                                                if let ResyncAction::Close(reason) =
                                                    trigger_book_resync(&mut cfg, &producer, &out_cancel).await
                                                {
                                                    close_reason = Some(reason);
                                                }
                                                break;
                                            }
                                            PushOutcome::Closed => {
                                                close_reason = Some(StreamCloseReason::Cancelled);
                                                break;
                                            }
                                        }
                                    }
                                    BookStep::Ignore => {}
                                    BookStep::ResyncGap => {
                                        needs_live_restore = true;
                                        if let ResyncAction::Close(reason) =
                                            trigger_book_resync(&mut cfg, &producer, &out_cancel).await
                                        {
                                            close_reason = Some(reason);
                                        }
                                        break;
                                    }
                                }
                            }
                            if let Some(reason) = close_reason {
                                producer.close(reason);
                                break;
                            }
                        }
                    }
                }
                Some(StreamEvent::Item(_)) => {}
            },
        }
    }
}
