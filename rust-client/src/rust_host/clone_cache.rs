//! Weak lookup tables for clone property layers. A layer is owned by
//! its live clones; the cache must never extend that lifetime.
use super::property_map::Shared;
use rove_client_core::world::RecordMark;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

const FIRST_SWEEP: usize = 4096;

pub(super) struct Cache<M> {
    layers: HashMap<String, (M, Weak<Shared>)>,
    until_sweep: usize,
    dropped: usize,
}

impl<M> Cache<M> {
    fn new() -> Self {
        Self {
            layers: HashMap::new(),
            until_sweep: FIRST_SWEEP,
            dropped: 0,
        }
    }

    pub(super) fn get(&self, source: &str) -> Option<(&M, Rc<Shared>)> {
        let (mark, entry) = self.layers.get(source)?;
        Some((mark, entry.upgrade()?))
    }

    pub(super) fn insert(&mut self, source: &str, mark: M, layer: &Rc<Shared>) {
        self.layers
            .insert(source.to_owned(), (mark, Rc::downgrade(layer)));
        self.until_sweep -= 1;
        if self.until_sweep == 0 {
            self.prune();
        }
    }

    fn prune(&mut self) {
        // More than 4096 live sources used to trigger a complete retain
        // on every subsequent insert. Pay for a scan with at least that
        // many new inserts, or half the live set for large maps.
        self.layers.retain(|_, (_, base)| base.strong_count() != 0);
        let count = self.layers.len();
        if self.layers.capacity() > count.saturating_mul(4).max(FIRST_SWEEP) {
            self.layers.shrink_to(count.saturating_mul(2));
        }
        self.until_sweep = FIRST_SWEEP.max(count / 2);
        self.dropped = 0;
    }

    fn note_forgotten(&mut self, count: usize) {
        if self.layers.len() < FIRST_SWEEP / 4 {
            return;
        }
        self.dropped = self.dropped.saturating_add(count);
        if self.dropped >= (self.layers.len() / 2).max(FIRST_SWEEP / 4) {
            self.prune();
        }
    }
}

thread_local! {
    pub(super) static LOCAL: RefCell<Cache<()>> = RefCell::new(Cache::new());
    pub(super) static RECEIVED: RefCell<Cache<RecordMark>> = RefCell::new(Cache::new());
}

/// Called after the unreachable records have actually dropped their Rc.
pub(super) fn note_forgotten(count: usize) {
    LOCAL.with(|c| c.borrow_mut().note_forgotten(count));
    RECEIVED.with(|c| c.borrow_mut().note_forgotten(count));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_sources_amortize_sweeps_and_dead_layers_are_weak() {
        let mut c = Cache::new();
        let layer = Rc::new(Shared::Values(Default::default()));
        let mut scans = 0;
        for i in 0..50_000 {
            let before = c.until_sweep;
            c.insert(&i.to_string(), i, &layer);
            if c.until_sweep >= before {
                scans += 1;
            }
        }
        assert!(scans < 10, "{scans} sweeps for a single tree");
        assert_eq!(Rc::strong_count(&layer), 1);
        assert_eq!(c.layers.len(), 50_000);
        assert!(Rc::ptr_eq(&c.get("9").unwrap().1, &layer));
        let other = Rc::new(Shared::Values(Default::default()));
        c.insert("9", -1, &other);
        drop(layer);
        assert!(c.get("10").is_none());
        c.note_forgotten(24_999);
        assert_eq!(c.layers.len(), 50_000);
        c.note_forgotten(1);
        assert_eq!(c.layers.len(), 1);
        assert!(c.layers.capacity() < FIRST_SWEEP);
        assert_eq!(*c.get("9").unwrap().0, -1);
        assert!(Rc::ptr_eq(&c.get("9").unwrap().1, &other));
    }
}
