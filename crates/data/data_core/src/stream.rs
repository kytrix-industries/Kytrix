use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::error::LocalizedError;

const _: () = assert!(std::mem::size_of::<StreamState>() <= 8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamCloseReason {
    Completed,
    Cancelled,
    Disconnected,
    Authentication,
    EntitlementRequired,
    RouteChanged,
    ResyncFailed,
    Protocol,
    ServiceClosed,
}

impl LocalizedError for StreamCloseReason {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::Completed => "error.stream.completed",
            Self::Cancelled => "error.stream.cancelled",
            Self::Disconnected => "error.stream.disconnected",
            Self::Authentication => "error.stream.authentication",
            Self::EntitlementRequired => "error.stream.entitlement_required",
            Self::RouteChanged => "error.stream.route_changed",
            Self::ResyncFailed => "error.stream.resync_failed",
            Self::Protocol => "error.stream.protocol",
            Self::ServiceClosed => "error.stream.service_closed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamState {
    Connecting,
    Live,
    Reconnecting { attempt: u32 },
    Resyncing,
    Closed(StreamCloseReason),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamEvent<T> {
    Item(T),
    GapDetected,
    Status(StreamState),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushOutcome {
    Delivered,
    BackpressureGap,
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WatchSlot {
    state: StreamState,
    gap_epoch: u64,
}

pub struct StreamProducer<T> {
    tx: mpsc::Sender<T>,
    state_tx: watch::Sender<WatchSlot>,
    cancel: CancellationToken,
}

impl<T> StreamProducer<T> {
    pub fn set_state(&self, state: StreamState) {
        self.state_tx.send_modify(|slot| {
            slot.state = state;
        });
    }

    pub fn try_push(&self, item: T) -> PushOutcome {
        if self.cancel.is_cancelled() {
            return PushOutcome::Closed;
        }
        match self.tx.try_send(item) {
            Ok(()) => PushOutcome::Delivered,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.mark_gap();
                PushOutcome::BackpressureGap
            }
            Err(mpsc::error::TrySendError::Closed(_)) => PushOutcome::Closed,
        }
    }

    pub fn mark_gap(&self) {
        self.state_tx.send_modify(|slot| {
            slot.state = StreamState::Resyncing;
            slot.gap_epoch = slot.gap_epoch.wrapping_add(1);
        });
    }

    pub fn close(self, reason: StreamCloseReason) {
        self.state_tx.send_modify(|slot| {
            slot.state = StreamState::Closed(reason);
        });
        self.cancel.cancel();
    }

    pub fn is_closed(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

pub struct DataStream<T> {
    rx: mpsc::Receiver<T>,
    state_rx: watch::Receiver<WatchSlot>,
    state_closed: bool,
    pending_status: Option<StreamState>,
    seen_gap_epoch: u64,
    cancel: CancellationToken,
}

impl<T> DataStream<T> {
    pub fn state(&self) -> StreamState {
        self.state_rx.borrow().state
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub async fn recv(&mut self) -> Option<StreamEvent<T>> {
        if let Some(state) = self.pending_status.take() {
            return Some(StreamEvent::Status(state));
        }
        tokio::select! {
            biased;
            changed = self.state_rx.changed(), if !self.state_closed => {
                match changed {
                    Ok(()) => {
                        let slot = *self.state_rx.borrow_and_update();
                        if slot.gap_epoch != self.seen_gap_epoch {
                            self.seen_gap_epoch = slot.gap_epoch;
                            self.pending_status =
                                (slot.state != StreamState::Resyncing).then_some(slot.state);
                            Some(StreamEvent::GapDetected)
                        } else {
                            Some(StreamEvent::Status(slot.state))
                        }
                    }
                    Err(_) => {
                        self.state_closed = true;
                        self.rx.recv().await.map(StreamEvent::Item)
                    }
                }
            }
            item = self.rx.recv() => item.map(StreamEvent::Item),
        }
    }
}

impl<T> Drop for DataStream<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub fn data_stream_channel<T>(capacity: usize) -> (StreamProducer<T>, DataStream<T>) {
    let (tx, rx) = mpsc::channel(capacity.max(1));
    let (state_tx, state_rx) = watch::channel(WatchSlot {
        state: StreamState::Connecting,
        gap_epoch: 0,
    });
    let cancel = CancellationToken::new();
    (
        StreamProducer {
            tx,
            state_tx,
            cancel: cancel.clone(),
        },
        DataStream {
            rx,
            state_rx,
            state_closed: false,
            pending_status: None,
            seen_gap_epoch: 0,
            cancel,
        },
    )
}
