use std::sync::Arc;

use arc_swap::{ArcSwap, Guard};
use market_model::{
    instrument::{CatalogSnapshot, ListingInfo},
    venue::{ScopeDescriptor, VenueId},
};
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::adapter::LoadedCatalog;

struct CatalogState {
    by_venue: [Option<Arc<LoadedCatalog>>; VenueId::ALL.len()],
    generation: u64,
}

pub struct CatalogStore {
    state: Mutex<CatalogState>,
    snapshot: ArcSwap<CatalogSnapshot>,
    gen_tx: watch::Sender<u64>,
}

impl Default for CatalogStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CatalogStore {
    pub fn new() -> Self {
        let initial = Arc::new(CatalogSnapshot::new(1, Vec::new(), Vec::new()));
        let (gen_tx, _) = watch::channel(1u64);
        Self {
            state: Mutex::new(CatalogState {
                by_venue: std::array::from_fn(|_| None),
                generation: 1,
            }),
            snapshot: ArcSwap::from(initial),
            gen_tx,
        }
    }

    pub fn load(&self) -> Guard<Arc<CatalogSnapshot>> {
        self.snapshot.load()
    }

    pub fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.snapshot.load_full()
    }

    pub fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    pub fn replace_venue(&self, venue: VenueId, mut loaded: LoadedCatalog) -> u64 {
        loaded
            .listings
            .sort_by(|a, b| a.key.route.cmp(&b.key.route));
        let (next_gen, prev_venue, prev_snapshot) = {
            let mut state = self.state.lock();
            let prev_venue = state.by_venue[venue as usize].replace(Arc::new(loaded));
            let (next_gen, prev_snapshot) = self.rebuild_locked(&mut state);
            (next_gen, prev_venue, prev_snapshot)
        };
        drop(prev_venue);
        drop(prev_snapshot);
        next_gen
    }

    pub fn replace_venues(
        &self,
        updates: impl IntoIterator<Item = (VenueId, LoadedCatalog)>,
    ) -> u64 {
        let prepared: Vec<(VenueId, Arc<LoadedCatalog>)> = updates
            .into_iter()
            .map(|(venue, mut loaded)| {
                loaded
                    .listings
                    .sort_by(|a, b| a.key.route.cmp(&b.key.route));
                (venue, Arc::new(loaded))
            })
            .collect();
        if prepared.is_empty() {
            return self.state.lock().generation;
        }
        let mut prev_venues = Vec::with_capacity(prepared.len());
        let (next_gen, prev_snapshot) = {
            let mut state = self.state.lock();
            for (venue, loaded) in prepared {
                if let Some(prev) = state.by_venue[venue as usize].replace(loaded) {
                    prev_venues.push(prev);
                }
            }
            self.rebuild_locked(&mut state)
        };
        drop(prev_venues);
        drop(prev_snapshot);
        next_gen
    }

    pub fn remove_venue(&self, venue: VenueId) -> u64 {
        let (next_gen, retired) = self.remove_venue_retiring(venue);
        drop(retired);
        next_gen
    }

    pub(crate) fn remove_venue_retiring(
        &self,
        venue: VenueId,
    ) -> (u64, Option<(Arc<LoadedCatalog>, Arc<CatalogSnapshot>)>) {
        let mut state = self.state.lock();
        let Some(prev_venue) = state.by_venue[venue as usize].take() else {
            return (state.generation, None);
        };
        let (next_gen, prev_snapshot) = self.rebuild_locked(&mut state);
        (next_gen, Some((prev_venue, prev_snapshot)))
    }

    fn rebuild_locked(&self, state: &mut CatalogState) -> (u64, Arc<CatalogSnapshot>) {
        let mut total_scopes = 0usize;
        let mut total_listings = 0usize;
        for entry in state.by_venue.iter().flatten() {
            total_scopes += entry.scopes.len();
            total_listings += entry.listings.len();
        }
        let mut scopes: Vec<ScopeDescriptor> = Vec::with_capacity(total_scopes);
        let mut listings: Vec<ListingInfo> = Vec::with_capacity(total_listings);
        for entry in state.by_venue.iter().flatten() {
            scopes.extend(entry.scopes.iter().cloned());
            listings.extend(entry.listings.iter().cloned());
        }
        state.generation = state.generation.saturating_add(1);
        let next_gen = state.generation;
        let next = Arc::new(CatalogSnapshot::new(next_gen, scopes, listings));
        let prev_snapshot = self.snapshot.swap(next);
        self.gen_tx.send_replace(next_gen);
        (next_gen, prev_snapshot)
    }
}
