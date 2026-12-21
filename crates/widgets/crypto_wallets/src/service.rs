use std::{collections::VecDeque, sync::Arc};

use data_core::{
    error::LocalizedError as _,
    stream::{StreamCloseReason, StreamEvent, StreamState},
};
use kytrix_model::{
    domains::{WalletChain, WalletSelection, WalletTransfer, compare_wallet_selections},
    error::{KytrixError, MutationOutcome},
    ports::KytrixDataSource,
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use thiserror::Error;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::{ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel},
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

use crate::address::WalletKey;

const STREAM_EVENT_CAPACITY: usize = 512;
const SESSION_EVENT_CAPACITY: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StreamSlot {
    SessionState,
    EthereumTransfers,
    SolanaTransfers,
}

impl StreamSlot {
    pub const fn for_chain(chain: WalletChain) -> Self {
        match chain {
            WalletChain::Ethereum => Self::EthereumTransfers,
            WalletChain::Solana => Self::SolanaTransfers,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RpcSlot {
    FetchEth,
    FetchSol,
    MutateEth,
    MutateSol,
}

impl RpcSlot {
    pub const fn fetch_for(chain: WalletChain) -> Self {
        match chain {
            WalletChain::Ethereum => Self::FetchEth,
            WalletChain::Solana => Self::FetchSol,
        }
    }

    pub const fn mutate_for(chain: WalletChain) -> Self {
        match chain {
            WalletChain::Ethereum => Self::MutateEth,
            WalletChain::Solana => Self::MutateSol,
        }
    }
}

pub enum RpcOutput {
    Fetched(WalletChain, Result<Vec<WalletSelection>, KytrixError>),
    Added(WalletChain, MutationOutcome<Vec<WalletSelection>>),
    Deleted(WalletChain, MutationOutcome<Vec<WalletSelection>>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionLimitsSnapshot {
    pub revision: u64,
    pub eth_limit: u32,
    pub sol_limit: u32,
}

impl SessionLimitsSnapshot {
    pub fn from_entitlements(state: &SessionEntitlements) -> Self {
        Self {
            revision: state.revision,
            eth_limit: state.features.ethereum_wallet,
            sol_limit: state.features.solana_wallet,
        }
    }

    pub const fn limit_for(self, chain: WalletChain) -> u32 {
        match chain {
            WalletChain::Ethereum => self.eth_limit,
            WalletChain::Solana => self.sol_limit,
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum WalletServiceError {
    #[error("entitlement required")]
    EntitlementRequired,
    #[error("wallet service unavailable")]
    Unavailable,
    #[error("wallet service failed: {0}")]
    Service(KytrixError),
    #[error("wallet stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl WalletServiceError {
    pub fn from_service(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }

    pub fn from_stream_closed(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Service(err) => err.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("widget.crypto_wallets.stream_unavailable"),
            Self::Service(err) => lang.text(err.i18n_key()),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

pub enum WalletStreamEvent {
    Connecting(WalletChain),
    Active(WalletChain),
    GapDetected(WalletChain),
    Transfer(WalletTransfer),
    Failed(WalletChain, WalletServiceError),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BatchAddTally {
    pub active: bool,
    pub added: usize,
    pub skipped: usize,
    pub invalid: usize,
    pub failed: usize,
    pub first_invalid_line: Option<usize>,
    pub last_error: Option<SmolStr>,
}

pub struct CryptoWalletsService {
    source: Arc<dyn KytrixDataSource>,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<RpcSlot, RpcOutput>,
    transfer_channel: WidgetChannel<WalletStreamEvent, (), ()>,
    session_channel: WidgetChannel<Option<SessionLimitsSnapshot>, (), ()>,
    eth_add_queue: VecDeque<SmolStr>,
    sol_add_queue: VecDeque<SmolStr>,
    eth_mutating: bool,
    sol_mutating: bool,
}

impl CryptoWalletsService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            streams: StreamScope::new(runtime.clone()),
            rpc: KeyedRpcRunner::new(runtime, dispatcher.clone()),
            transfer_channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher.clone()),
            session_channel: WidgetChannel::new(SESSION_EVENT_CAPACITY, dispatcher),
            eth_add_queue: VecDeque::new(),
            sol_add_queue: VecDeque::new(),
            eth_mutating: false,
            sol_mutating: false,
        }
    }

    pub fn current_session_limits(&self) -> Option<SessionLimitsSnapshot> {
        let rx = self.source.subscribe_entitlements();
        rx.borrow()
            .as_ref()
            .map(SessionLimitsSnapshot::from_entitlements)
    }

    pub fn start_session_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::SessionState) {
            return;
        }
        let epoch = self.session_channel.advance_epoch();
        let sender = self.session_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::SessionState, move |_epoch, token| async move {
                run_session_watch(source, sender, token).await;
            });
    }

    pub fn start_chain_stream(&mut self, chain: WalletChain) {
        let slot = StreamSlot::for_chain(chain);
        let sender = self.transfer_channel.sender();
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(slot, move |_epoch, token| async move {
                run_wallet_stream(chain, source, sender, token).await;
            });
    }

    pub fn stop_chain_stream(&mut self, chain: WalletChain) {
        self.streams.stop(&StreamSlot::for_chain(chain));
    }

    pub fn fetch_selections(&mut self, chain: WalletChain) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(RpcSlot::fetch_for(chain), move |token| async move {
                let response = tokio::select! {
                    biased;
                    () = token.cancelled() => return RpcOutput::Fetched(chain, Err(KytrixError::Closed)),
                    result = source.wallet_selections(chain) => result,
                };
                let sorted = response.map(|mut list| {
                    list.sort_by(compare_wallet_selections);
                    list
                });
                RpcOutput::Fetched(chain, sorted)
            });
    }

    pub fn enqueue_add(&mut self, key: WalletKey) {
        match key.chain {
            WalletChain::Ethereum => self.eth_add_queue.push_back(key.address),
            WalletChain::Solana => self.sol_add_queue.push_back(key.address),
        }
        self.pump_add_queues();
    }

    pub fn pump_add_queues(&mut self) {
        if !self.eth_mutating
            && let Some(addr) = self.eth_add_queue.pop_front()
        {
            self.eth_mutating = true;
            self.call_add(WalletChain::Ethereum, addr);
        }
        if !self.sol_mutating
            && let Some(addr) = self.sol_add_queue.pop_front()
        {
            self.sol_mutating = true;
            self.call_add(WalletChain::Solana, addr);
        }
    }

    fn call_add(&mut self, chain: WalletChain, address: SmolStr) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(RpcSlot::mutate_for(chain), move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Closed),
                    outcome = source.add_wallet_selection(chain, address) => outcome,
                };
                RpcOutput::Added(chain, outcome)
            });
    }

    pub fn delete_selection(&mut self, chain: WalletChain, address: SmolStr) {
        match chain {
            WalletChain::Ethereum => self.eth_mutating = true,
            WalletChain::Solana => self.sol_mutating = true,
        }
        let source = Arc::clone(&self.source);
        self.rpc
            .call(RpcSlot::mutate_for(chain), move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Closed),
                    outcome = source.remove_wallet_selection(chain, address) => outcome,
                };
                RpcOutput::Deleted(chain, outcome)
            });
    }

    pub fn mark_mutate_finished(&mut self, chain: WalletChain) {
        match chain {
            WalletChain::Ethereum => self.eth_mutating = false,
            WalletChain::Solana => self.sol_mutating = false,
        }
    }

    pub fn has_pending_adds(&self) -> bool {
        self.eth_mutating
            || self.sol_mutating
            || !self.eth_add_queue.is_empty()
            || !self.sol_add_queue.is_empty()
    }

    pub fn is_mutating_chain(&self, chain: WalletChain) -> bool {
        match chain {
            WalletChain::Ethereum => self.eth_mutating || !self.eth_add_queue.is_empty(),
            WalletChain::Solana => self.sol_mutating || !self.sol_add_queue.is_empty(),
        }
    }

    pub fn clear_add_queue(&mut self) {
        self.eth_add_queue.clear();
        self.sol_add_queue.clear();
    }

    pub fn stop_all(&mut self) {
        self.rpc.cancel_all();
        self.streams.stop_all();
        self.eth_add_queue.clear();
        self.sol_add_queue.clear();
        self.eth_mutating = false;
        self.sol_mutating = false;
        let _ = self.transfer_channel.advance_epoch();
        let _ = self.session_channel.advance_epoch();
    }

    pub fn drain_stream_events(&mut self) -> Vec<WalletStreamEvent> {
        self.transfer_channel.drain_events()
    }

    pub fn drain_rpc_results(&mut self) -> Vec<RpcCompletion<RpcSlot, RpcOutput>> {
        self.rpc.drain()
    }

    pub fn drain_session_limits(&mut self) -> Vec<Option<SessionLimitsSnapshot>> {
        self.session_channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }
}

async fn run_session_watch(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<Option<SessionLimitsSnapshot>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = source.subscribe_entitlements();
    let mut last = rx
        .borrow_and_update()
        .as_ref()
        .map(SessionLimitsSnapshot::from_entitlements);
    if last.is_some() && sender.send_event(last).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            changed = rx.changed() => {
                if changed.is_err() {
                    return;
                }
                let next = rx.borrow_and_update().as_ref().map(SessionLimitsSnapshot::from_entitlements);
                if next != last {
                    last = next;
                    if sender.send_event(next).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_wallet_stream(
    chain: WalletChain,
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<WalletStreamEvent, (), ()>,
    token: CancellationToken,
) {
    if sender
        .send_event(WalletStreamEvent::Connecting(chain))
        .await
        .is_err()
    {
        return;
    }

    let subscription_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = source.subscribe_wallet_transfers(chain) => result,
    };
    let mut stream = match subscription_result {
        Ok(stream) => stream,
        Err(error) => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(
                    chain,
                    WalletServiceError::from_service(error),
                ))
                .await;
            return;
        }
    };

    let mut published_active = false;
    if !handle_stream_state(chain, stream.state(), &sender, &mut published_active).await {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            event = stream.recv() => {
                match event {
                    None => {
                        let _ = sender
                            .send_event(WalletStreamEvent::Failed(
                                chain,
                                WalletServiceError::from_stream_closed(
                                    StreamCloseReason::Disconnected,
                                ),
                            ))
                            .await;
                        return;
                    }
                    Some(StreamEvent::Status(state)) => {
                        if !handle_stream_state(chain, state, &sender, &mut published_active).await {
                            return;
                        }
                    }
                    Some(StreamEvent::GapDetected) => {
                        if sender
                            .send_event(WalletStreamEvent::GapDetected(chain))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Some(StreamEvent::Item(transfer)) => {
                        if sender
                            .send_event(WalletStreamEvent::Transfer(transfer))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        }
    }
}

async fn handle_stream_state(
    chain: WalletChain,
    state: StreamState,
    sender: &ChannelSender<WalletStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(WalletStreamEvent::Connecting(chain))
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender
                    .send_event(WalletStreamEvent::Active(chain))
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(WalletStreamEvent::Failed(
                    chain,
                    WalletServiceError::from_stream_closed(reason),
                ))
                .await;
            false
        }
    }
}
