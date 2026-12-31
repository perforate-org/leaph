//! What is known of names, where a query within another begins with a copy.
//!
//! A query of many small ones has one copy for each, and each adds a name. So a copy shares what
//! it is of, and to add to either copies nothing: the entries are in layers, and of those that are
//! its own each is at least twice as large as the next, as in the logarithmic method of Bentley and
//! Saxe.

use std::borrow::Borrow;
use std::hash::Hash;
use std::rc::Rc;

use rapidhash::RapidHashMap;

/// So many entries go into one layer before there is another.
const FEW: usize = 16;

/// Values by their keys, of which a clone takes hardly more for many than for few.
#[derive(Clone, Debug)]
pub(crate) struct Known<K, V> {
    /// The largest and oldest first. A key is as the last of them that has it says.
    layers: Vec<Rc<RapidHashMap<K, V>>>,
}

impl<K, V> Default for Known<K, V> {
    fn default() -> Self {
        Self { layers: Vec::new() }
    }
}

impl<K: Clone + Eq + Hash, V: Clone> Known<K, V> {
    /// The value of `key`.
    pub(crate) fn get<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.layers.iter().rev().find_map(|layer| layer.get(key))
    }

    pub(crate) fn contains_key<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.get(key).is_some()
    }

    /// Has `key` have this `value`, whatever it had.
    pub(crate) fn insert(&mut self, key: K, value: V) {
        if let Some(own) = self.layers.last_mut().and_then(Rc::get_mut)
            && own.len() < FEW
        {
            own.insert(key, value);
            return;
        }
        self.settle();
        self.layers
            .push(Rc::new(std::iter::once((key, value)).collect()));
    }

    /// Changes the value of `key`, if it has one.
    pub(crate) fn change<Q: Eq + Hash + ?Sized>(&mut self, key: &Q, change: impl FnOnce(&mut V))
    where
        K: Borrow<Q>,
    {
        let mut newest = self.layers.iter().rev();
        let found = newest.find_map(|layer| layer.get_key_value(key));
        if let Some((key, value)) = found {
            let (key, mut value) = (key.clone(), value.clone());
            change(&mut value);
            self.insert(key, value);
        }
    }

    /// Every key and its value, in no order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.layers.iter().enumerate().flat_map(|(at, layer)| {
            let newer = self.layers.iter().skip(at + 1);
            layer
                .iter()
                .filter(move |(key, _)| !newer.clone().any(|layer| layer.contains_key(*key)))
        })
    }

    /// Puts the last layers together until each is twice as large as the next, but none into one
    /// that another copy shares: each of many copies would do that anew.
    fn settle(&mut self) {
        while let [.., larger, last] = self.layers.as_mut_slice()
            && larger.len() < 2 * last.len()
            && let Some(larger) = Rc::get_mut(larger)
        {
            larger.extend(Rc::unwrap_or_clone(std::mem::take(last)));
            self.layers.pop();
        }
    }
}

impl<K: Clone + Eq + Hash, V: Clone> FromIterator<(K, V)> for Known<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        Self {
            layers: vec![Rc::new(entries.into_iter().collect())],
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::{FEW, Known};

    fn sorted(known: &Known<u32, u32>) -> Vec<(u32, u32)> {
        let mut all: Vec<_> = known.iter().map(|(key, value)| (*key, *value)).collect();
        all.sort_unstable();
        all
    }

    /// Copies that go their own ways say what maps do that were copied as a whole.
    #[test]
    fn copies_are_as_those_of_a_map() {
        let mut copies = vec![(Known::default(), BTreeMap::new())];
        let mut seed: u32 = 7;
        for step in 0..4_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [at, key, what, _] = (seed >> 3).to_le_bytes().map(u32::from);
            let at = usize::try_from(at).unwrap() % copies.len();
            let (known, map) = &mut copies[at];
            let key = key % 100;
            match what % 8 {
                0 => {
                    let copy = (known.clone(), map.clone());
                    if copies.len() < 12 {
                        copies.push(copy);
                    } else {
                        copies[(at + 1) % 12] = copy;
                    }
                }
                1 => {
                    known.change(&key, |value| *value += 1);
                    map.entry(key).and_modify(|value| *value += 1);
                }
                _ => {
                    known.insert(key, step);
                    map.insert(key, step);
                }
            }
        }
        for (known, map) in &copies {
            assert_eq!(sorted(known), map.clone().into_iter().collect::<Vec<_>>());
            for key in 0..100 {
                assert_eq!(known.get(&key), map.get(&key));
                assert_eq!(known.contains_key(&key), map.contains_key(&key));
            }
        }
    }

    /// Each layer is twice as large as the next, so a copy of many is one of few layers.
    #[test]
    fn a_copy_for_each_entry_shares_nearly_all() {
        let mut known = Known::default();
        for key in 0_u32..10_000 {
            known.insert(key, key);
        }
        assert!(known.layers.len() <= 15, "{}", known.layers.len());
        let sizes: Vec<_> = known.layers.iter().map(|layer| layer.len()).collect();
        let (_, older) = sizes.split_last().unwrap();
        let settled = older.windows(2).all(|two| two[0] >= 2 * two[1]);
        assert!(settled, "{sizes:?}");
        assert_eq!(known.iter().count(), 10_000);

        // Many copies that each go on from here copy none of it.
        let largest = Rc::clone(known.layers.first().unwrap());
        for copy in 0..10 {
            let mut known = known.clone();
            for key in 0_u32..10_000 {
                known.insert(key, copy);
            }
            assert!(Rc::ptr_eq(&largest, known.layers.first().unwrap()));
        }

        // Alone, it has no layer of less than a few.
        let mut alone = Known::default();
        for key in 0..FEW {
            alone.insert(key, key);
        }
        assert_eq!(alone.layers.len(), 1);
    }
}
