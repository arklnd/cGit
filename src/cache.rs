//! A tiny least-recently-used cache. Commits never change, so details and diffs that were
//! loaded once can be shown again instantly when you scroll back over them.

#[derive(Debug)]
pub struct Lru<K, V, const N: usize> {
    /// Oldest first.
    items: Vec<(K, V)>,
}

impl<K, V, const N: usize> Default for Lru<K, V, N> {
    fn default() -> Self {
        Lru { items: Vec::new() }
    }
}

impl<K: PartialEq, V, const N: usize> Lru<K, V, N> {
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let i = self.items.iter().position(|(k, _)| k == key)?;
        let item = self.items.remove(i);
        self.items.push(item);
        self.items.last().map(|(_, v)| v)
    }

    pub fn insert(&mut self, key: K, value: V) {
        self.items.retain(|(k, _)| k != &key);
        self.items.push((key, value));
        if self.items.len() > N {
            self.items.remove(0);
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_the_least_recently_used_entry() {
        let mut c: Lru<&str, i32, 3> = Lru::default();
        c.insert("a", 1);
        c.insert("b", 2);
        c.insert("c", 3);
        assert_eq!(c.get(&"a"), Some(&1), "touching `a` makes `b` the oldest");
        c.insert("d", 4);
        assert_eq!(c.len(), 3);
        assert!(c.get(&"b").is_none());
        assert_eq!(c.get(&"a"), Some(&1));
        assert_eq!(c.get(&"d"), Some(&4));
    }

    #[test]
    fn reinserting_replaces_the_value() {
        let mut c: Lru<&str, i32, 2> = Lru::default();
        c.insert("a", 1);
        c.insert("a", 2);
        assert_eq!(c.len(), 1);
        assert_eq!(c.get(&"a"), Some(&2));
    }
}
