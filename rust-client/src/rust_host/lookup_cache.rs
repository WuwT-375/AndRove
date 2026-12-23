//! Bounded cache for anonymous read-only lookups. Hold a single response for
//! all consumers; don't duplicate the response tree on a cache hit.
use super::{Arc, HashMap, Json, Request};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const ENTRIES: usize = 256;

#[derive(Default)]
pub(super) struct Cache {
    rows: HashMap<Request, Entry>,
    bytes: usize,
    sequence: u64,
}
struct Entry {
    value: Arc<Json>,
    bytes: usize,
    order: u64,
}

fn estimate(row: &Json) -> usize {
    let extra = match row {
        Json::String(v) => v.capacity(),
        Json::Array(seq) => {
            seq.iter().map(estimate).sum::<usize>()
                + (seq.capacity() - seq.len()) * std::mem::size_of::<Json>()
        }
        Json::Object(obj) => obj
            .iter()
            .map(|(k, v)| 64 + k.capacity() + estimate(v))
            .sum(),
        _ => 0,
    };
    std::mem::size_of::<Json>() + extra
}
impl Cache {
    // Measure retained buffers, not the conservative admission estimate.
    // Multiple request variants can refer to the same reply.
    pub(super) fn storage_bytes(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        let mut bytes = self.rows.capacity() * std::mem::size_of::<(Request, Entry)>();
        for (key, entry) in &self.rows {
            bytes += match key {
                Request::Get(url) | Request::Thumbnail(_, url) | Request::Avatar(_, url)
                | Request::Outfit(_, url) => url.capacity(),
                Request::PostJson(url, body) => url.capacity() + body.capacity(),
                Request::Users(ids) => ids.capacity() * std::mem::size_of::<i64>(),
                _ => 0,
            };
            if seen.insert(Arc::as_ptr(&entry.value)) {
                bytes += std::mem::size_of::<Json>() + crate::json_bounds::nested_storage(&entry.value);
            }
        }
        bytes
    }

    pub(super) fn get(&self, q: &Request) -> Option<Arc<Json>> {
        self.rows.get(q).map(|r| r.value.clone())
    }
    pub(super) fn remove(&mut self, q: &Request) {
        if let Some(row) = self.rows.remove(q) {
            self.bytes -= row.bytes;
        }
    }
    pub(super) fn clear_appearance(&mut self, user: i64, avatar: &Request) {
        self.rows.retain(|key, row| {
            if key.is_appearance(user, avatar) {
                self.bytes -= row.bytes;
                return false;
            }
            true
        });
    }
    pub(super) fn insert(&mut self, q: Request, v: Arc<Json>) {
        // Only share in-flight award queries. A missing badge may be
        // awarded later in this same session.
        if matches!(q, Request::BadgeAwards(..) | Request::Friends(_) | Request::FriendIds(_)
            | Request::ItemOwnership(..)) { return; }
        if matches!(q, Request::Thumbnail(..)) && v.is_null() { return; }
        // A negative lookup must not hide a pass acquired later.
        if matches!(q, Request::GamePass(..)) && *v != true { return; }
        self.remove(&q);
        let bytes = estimate(&v)
            + q.url().len()
            + match &q {
                Request::PostJson(_, b) => b.len(),
                Request::Users(ids) => std::mem::size_of_val(ids.as_slice()),
                _ => 0,
            };
        if bytes > MAX_BYTES / 2 {
            return;
        }
        while self.bytes + bytes > MAX_BYTES || self.rows.len() >= ENTRIES {
            let Some((key, _)) = self.rows.iter().min_by_key(|(_, v)| v.order) else {
                break;
            };
            self.remove(&key.clone());
        }
        self.bytes += bytes;
        self.sequence += 1;
        self.rows.insert(
            q,
            Entry {
                value: v,
                bytes,
                order: self.sequence,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lookup_cache_is_bounded_and_hits_do_not_clone_trees() {
        let mut c = Cache::default();
        let key = |n| Request::Get(format!("catalog/{n}"));
        let row = Arc::new(json!({"data":[1,2,3]}));
        for n in 0..=ENTRIES {
            c.insert(key(n), row.clone());
        }
        assert!(c.get(&key(0)).is_none());
        assert!(Arc::ptr_eq(&c.get(&key(1)).unwrap(), &row));
        let size = c.bytes;
        c.insert(key(1), row.clone());
        assert_eq!(size, c.bytes);
        for n in 0..=ENTRIES {
            c.remove(&key(n));
        }
        assert_eq!(c.bytes, 0);
        c.insert(key(123), Arc::new(Json::String("x".repeat(MAX_BYTES))));
        assert!(c.get(&key(123)).is_none());
    }
}
