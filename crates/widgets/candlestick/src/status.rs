#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedStatus {
    Connected { latency_ms: u32, hz: u32 },
    Reconnecting { attempt: u32, max: u32 },
    Stale,
    Disconnected,
}
