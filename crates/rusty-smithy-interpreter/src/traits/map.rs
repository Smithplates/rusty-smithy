use std::collections::BTreeMap;
use std::mem;

const SMALL_LIMIT: usize = 8;

pub(crate) enum TraitMap<V> {
    Small(Vec<(String, V)>),
    Large(BTreeMap<String, V>),
}

impl<V> Default for TraitMap<V> {
    fn default() -> Self {
        Self::Small(Vec::new())
    }
}

impl<V> TraitMap<V> {
    fn position(entries: &[(String, V)], id: &str) -> Result<usize, usize> {
        entries.binary_search_by(|(key, _)| key.as_str().cmp(id))
    }

    pub(crate) fn get(&self, id: &str) -> Option<&V> {
        match self {
            Self::Small(entries) => Some(&entries[Self::position(entries, id).ok()?].1),
            Self::Large(entries) => entries.get(id),
        }
    }

    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut V> {
        match self {
            Self::Small(entries) => {
                let index = Self::position(entries, id).ok()?;
                Some(&mut entries[index].1)
            }
            Self::Large(entries) => entries.get_mut(id),
        }
    }

    pub(crate) fn insert(&mut self, id: String, value: V) -> Option<V> {
        let entries = match self {
            Self::Small(entries) => entries,
            Self::Large(entries) => return entries.insert(id, value),
        };
        match Self::position(entries, &id) {
            Ok(index) => Some(mem::replace(&mut entries[index].1, value)),
            Err(index) if entries.len() < SMALL_LIMIT => {
                // Avoid Vec's minimum growth for the common single-trait target.
                if entries.len() == entries.capacity() {
                    entries.reserve_exact(entries.len().max(1));
                }
                entries.insert(index, (id, value));
                None
            }
            Err(_) => {
                let mut tree = BTreeMap::from_iter(mem::take(entries));
                let previous = tree.insert(id, value);
                *self = Self::Large(tree);
                previous
            }
        }
    }

    pub(crate) fn remove(&mut self, id: &str) -> Option<V> {
        match self {
            Self::Small(entries) => {
                let index = Self::position(entries, id).ok()?;
                Some(entries.remove(index).1)
            }
            Self::Large(entries) => entries.remove(id),
        }
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Small(entries) => entries.len(),
            Self::Large(entries) => entries.len(),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        let (small, large) = match self {
            Self::Small(entries) => (entries.as_slice(), None),
            Self::Large(entries) => (&[][..], Some(entries)),
        };
        small
            .iter()
            .map(|(id, value)| (id, value))
            .chain(large.into_iter().flatten())
    }

    pub(crate) fn into_entries(self) -> impl Iterator<Item = (String, V)> {
        let (small, large) = match self {
            Self::Small(entries) => (entries, None),
            Self::Large(entries) => (Vec::new(), Some(entries)),
        };
        small.into_iter().chain(large.into_iter().flatten())
    }
}

impl<V> Extend<(String, V)> for TraitMap<V> {
    fn extend<T: IntoIterator<Item = (String, V)>>(&mut self, entries: T) {
        for (id, value) in entries {
            drop(self.insert(id, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TraitMap;

    #[test]
    fn only_a_ninth_distinct_trait_promotes_the_map() {
        let mut map = TraitMap::default();
        map.extend("ihgfedba".chars().map(|id| (id.to_string(), id)));
        assert_eq!(map.insert("d".into(), 'D'), Some('d'));
        assert!(matches!(map, TraitMap::Small(_)));
        assert_eq!(map.remove("c"), None);
        assert_eq!(map.remove("g"), Some('g'));
        *map.get_mut("h").unwrap() = 'H';
        assert_eq!(map.insert("g".into(), 'g'), None);
        assert_eq!(map.iter().map(|(_, v)| v).collect::<String>(), "abDefgHi");

        assert_eq!(map.insert("c".into(), 'c'), None);
        assert!(matches!(map, TraitMap::Large(_)));
        assert_eq!(map.len(), 9);
        assert_eq!(map.get("d"), Some(&'D'));
        assert_eq!(map.insert("h".into(), 'h'), Some('H'));
        assert_eq!(map.remove("f"), Some('f'));
        assert!(matches!(map, TraitMap::Large(_)));
        let values: String = map.into_entries().map(|(_, value)| value).collect();
        assert_eq!(values, "abcDeghi");
    }
}
