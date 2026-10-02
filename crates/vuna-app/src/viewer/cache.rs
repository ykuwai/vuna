//! A cache of decoded pictures held to a byte budget, least recently used out first. It knows
//! nothing about pictures: a value comes with its size in bytes.

use std::collections::HashMap;
use std::hash::Hash;

pub struct Cache<K, V> {
    budget: usize,
    used: usize,
    tick: u64,
    map: HashMap<K, Slot<V>>,
}

struct Slot<V> {
    value: V,
    bytes: usize,
    used_at: u64,
}

impl<K: Hash + Eq + Clone, V> Cache<K, V> {
    pub fn new(budget: usize) -> Self {
        Cache {
            budget,
            used: 0,
            tick: 0,
            map: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Bytes held now.
    pub fn used(&self) -> usize {
        self.used
    }

    pub fn contains(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    /// The value for `key`, counted as used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(key).map(|s| {
            s.used_at = tick;
            &s.value
        })
    }

    /// The entry whose key satisfies `matches`, counted as used. Of several, the one used last.
    pub fn find(&mut self, matches: impl Fn(&K) -> bool) -> Option<(&K, &V)> {
        self.tick += 1;
        let tick = self.tick;
        let key = self
            .map
            .iter()
            .filter(|(k, _)| matches(k))
            .max_by_key(|(_, s)| s.used_at)
            .map(|(k, _)| k.clone())?;
        self.map.get_mut(&key)?.used_at = tick;
        let (k, s) = self.map.get_key_value(&key)?;
        Some((k, &s.value))
    }

    /// Stores a value of `bytes` bytes and lets the least recently used go until the budget
    /// holds. The new value itself always stays, even when it alone is above the budget.
    /// Returns what went.
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<K> {
        self.tick += 1;
        if let Some(old) = self.map.remove(&key) {
            self.used -= old.bytes;
        }
        self.used += bytes;
        self.map.insert(
            key.clone(),
            Slot {
                value,
                bytes,
                used_at: self.tick,
            },
        );
        let mut gone = Vec::new();
        while self.used > self.budget && self.map.len() > 1 {
            let Some(oldest) = self
                .map
                .iter()
                .filter(|(k, _)| **k != key)
                .min_by_key(|(_, s)| s.used_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(s) = self.map.remove(&oldest) {
                self.used -= s.bytes;
            }
            gone.push(oldest);
        }
        gone
    }

    /// Drops every entry whose key satisfies `matches`.
    pub fn remove_where(&mut self, matches: impl Fn(&K) -> bool) {
        let keys: Vec<K> = self.map.keys().filter(|k| matches(k)).cloned().collect();
        for k in keys {
            if let Some(s) = self.map.remove(&k) {
                self.used -= s.bytes;
            }
        }
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.map.clear();
        self.used = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_recently_used_goes_first() {
        let mut c: Cache<&str, u32> = Cache::new(100);
        c.insert("a", 1, 40);
        c.insert("b", 2, 40);
        // Reading a makes b the oldest.
        assert_eq!(c.get(&"a"), Some(&1));
        let gone = c.insert("c", 3, 40);
        assert_eq!(gone, ["b"]);
        assert!(c.contains(&"a") && c.contains(&"c") && !c.contains(&"b"));
        assert_eq!(c.used(), 80);
    }

    #[test]
    fn the_budget_holds_after_every_insert() {
        let mut c: Cache<u32, ()> = Cache::new(1000);
        for i in 0..200 {
            c.insert(i, (), 70);
            assert!(c.used() <= 1000, "{}", c.used());
        }
        assert_eq!(c.len(), 1000 / 70);
    }

    #[test]
    fn a_value_above_the_budget_stays_alone() {
        let mut c: Cache<&str, ()> = Cache::new(100);
        c.insert("a", (), 60);
        let gone = c.insert("big", (), 500);
        assert_eq!(gone, ["a"]);
        assert!(c.contains(&"big"));
        assert_eq!(c.used(), 500);
        // The next one pushes it out.
        c.insert("b", (), 10);
        assert!(!c.contains(&"big"));
    }

    #[test]
    fn replacing_a_key_counts_its_bytes_once() {
        let mut c: Cache<&str, u8> = Cache::new(100);
        c.insert("a", 1, 50);
        c.insert("a", 2, 30);
        assert_eq!(c.used(), 30);
        assert_eq!(c.get(&"a"), Some(&2));
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn find_takes_the_one_used_last() {
        let mut c: Cache<(u8, u8), &str> = Cache::new(1000);
        c.insert((1, 1), "x", 1);
        c.insert((1, 2), "y", 1);
        c.insert((2, 1), "z", 1);
        let (k, v) = c.find(|k| k.0 == 1).expect("found");
        assert_eq!((*k, *v), ((1, 2), "y"));
        c.get(&(1, 1));
        let (k, _) = c.find(|k| k.0 == 1).expect("found");
        assert_eq!(*k, (1, 1));
        assert!(c.find(|k| k.0 == 9).is_none());
    }

    #[test]
    fn remove_where_gives_the_bytes_back() {
        let mut c: Cache<u8, ()> = Cache::new(1000);
        for i in 0..6 {
            c.insert(i, (), 10);
        }
        c.remove_where(|k| k % 2 == 0);
        assert_eq!((c.len(), c.used()), (3, 30));
        c.clear();
        assert_eq!((c.len(), c.used()), (0, 0));
    }
}
