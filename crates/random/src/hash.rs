//! Hash maps and sets with `rustc-hash`'s hasher: the solver's keys are
//! variable ids and paths of its own constraints, hashed many times a
//! call, where std's SipHash (resistant to chosen keys, which do not arise
//! here) showed in profiles. Its fixed key also keeps the order of
//! iteration the same from run to run.

pub type HashMap<K, V> = rustc_hash::FxHashMap<K, V>;
pub type HashSet<K> = rustc_hash::FxHashSet<K>;
