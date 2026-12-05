//! Host helpers for JavaScript `Map` values.
//!
//! A map is a [`JsObject`] whose `entries` hold the insertion-ordered
//! key/value pairs; `size` and the methods are answered here, while named
//! properties fall through to the ordinary own-property table in `jit::objects`.
//! Keys are compared with SameValueZero, so `NaN` finds itself and objects are
//! compared by identity. There is no garbage collector: a map, its keys and its
//! values leak for the lifetime of the process.
//!
//! Methods are exposed as native closures exactly like the array ones: a
//! function record holding the entry point and the map pointer, so they use the
//! ordinary JavaScript calling convention and work through the same indirect
//! call path as a user function.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use sealion_string::JsString;

use super::arrays::{arg, call};
use super::objects::{JsObject, new_array, new_map, tagged_object, with_object};
use super::strings::{is_tagged, tagged_bool, tagged_undefined};
use crate::value::PAYLOAD_MASK;

type Method = extern "C" fn(i64, *const u8, f64, f64) -> f64;

/// The key/value pairs of a `Map`, in insertion order, indexed by key.
///
/// Looking a key up used to be a scan of the whole vector, so a map with `n`
/// entries cost `O(n)` per `get`, `set`, `has` and `delete`; the index makes
/// all four constant time. A delete leaves a tombstone rather than shifting the
/// tail down, because the index refers to positions in `slots`, and the
/// tombstones are swept once they outnumber the live entries.
pub(super) struct MapEntries {
    slots: Vec<Option<(f64, f64)>>,
    index: HashMap<u64, usize, BuildHasherDefault<KeyHasher>>,
    live: usize,
    tombstones: usize,
}

impl MapEntries {
    pub(super) fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::default(),
            live: 0,
            tombstones: 0,
        }
    }

    /// The number of live entries, i.e. `map.size`.
    pub(super) fn len(&self) -> usize {
        self.live
    }

    pub(super) fn get(&self, key: f64) -> Option<f64> {
        let position = *self.index.get(&key_hash(key))?;
        self.slots[position].map(|(_, value)| value)
    }

    pub(super) fn has(&self, key: f64) -> bool {
        self.index.contains_key(&key_hash(key))
    }

    /// `set`: updates the value of an existing key in place, so that a key
    /// keeps its original insertion position.
    pub(super) fn set(&mut self, key: f64, value: f64) {
        let hash = key_hash(key);
        if let Some(&position) = self.index.get(&hash) {
            if let Some((_, stored)) = &mut self.slots[position] {
                *stored = value;
            }
            return;
        }
        self.index.insert(hash, self.slots.len());
        self.slots.push(Some((key, value)));
        self.live += 1;
    }

    pub(super) fn delete(&mut self, key: f64) -> bool {
        let Some(position) = self.index.remove(&key_hash(key)) else {
            return false;
        };
        self.slots[position] = None;
        self.live -= 1;
        self.tombstones += 1;
        if self.tombstones * 2 > self.slots.len() {
            self.compact();
        }
        true
    }

    pub(super) fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
        self.live = 0;
        self.tombstones = 0;
    }

    /// The live entries, in insertion order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.slots.iter().filter_map(|entry| *entry)
    }

    /// The `index`th live entry, for `for..of`. Free of a scan while the map
    /// has no tombstones, which is the case for a map that is only filled.
    pub(super) fn entry_at(&self, index: usize) -> Option<(f64, f64)> {
        if self.tombstones == 0 {
            return self.slots.get(index).copied().flatten();
        }
        self.iter().nth(index)
    }

    /// Drops the tombstones, keeping the insertion order of the live entries.
    fn compact(&mut self) {
        let slots: Vec<Option<(f64, f64)>> =
            self.slots.iter().copied().filter(Option::is_some).collect();
        self.index.clear();
        for (position, entry) in slots.iter().enumerate() {
            if let Some((key, _)) = entry {
                self.index.insert(key_hash(*key), position);
            }
        }
        self.slots = slots;
        self.tombstones = 0;
    }
}

/// A hasher for the small integer keys of the entry index: one multiply and a
/// final shift, since the key is already a hash of itself.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = value.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 ^= self.0 >> 29;
    }
}

/// The key of `key` in the entry index, canonicalised so that equal keys hash
/// alike: `-0` and `0` are one key, every `NaN` is one key, and a tagged value
/// (a string or an object) hashes to its own bits, which is its identity.
fn key_hash(key: f64) -> u64 {
    if is_tagged(key) {
        key.to_bits()
    } else if key == 0.0 {
        0
    } else if key.is_nan() {
        f64::NAN.to_bits()
    } else {
        key.to_bits()
    }
}

pub(super) fn is_map(value: f64) -> bool {
    with_object(value, |object| object.entries.is_some()).unwrap_or(false)
}

fn with_map<R>(env: i64, f: impl FnOnce(&mut MapEntries) -> R) -> Option<R> {
    let object = unsafe { &mut *(env as usize as *mut JsObject) };
    object.entries.as_mut().map(f)
}

fn map_value(env: i64) -> f64 {
    tagged_object(env as usize as *mut JsObject)
}

/// The native closure for `map.method`, or `None` when the key names no method.
pub(super) fn method_property(value: f64, key: &JsString) -> Option<f64> {
    if !is_map(value) {
        return None;
    }
    let method = method(key)?;
    Some(super::objects::native_function(
        method,
        value.to_bits() & PAYLOAD_MASK,
    ))
}

fn method(key: &JsString) -> Option<Method> {
    super::strings::with_ascii_key(key, method_named)?
}

fn method_named(name: &[u8]) -> Option<Method> {
    Some(match name {
        b"get" => get,
        b"set" => set,
        b"has" => has,
        b"delete" => delete,
        b"clear" => clear,
        b"forEach" => for_each,
        b"keys" => keys,
        b"values" => values,
        b"entries" => entries,
        _ => return None,
    })
}

extern "C" fn get(env: i64, args: *const u8, _callee: f64, _this: f64) -> f64 {
    let key = arg(args, 0);
    with_map(env, |entries| entries.get(key))
        .flatten()
        .unwrap_or_else(tagged_undefined)
}

extern "C" fn set(env: i64, args: *const u8, _callee: f64, _this: f64) -> f64 {
    let key = arg(args, 0);
    let value = arg(args, 1);
    with_map(env, |entries| entries.set(key, value));
    // `map.set(key, value)` returns the map itself.
    map_value(env)
}

extern "C" fn has(env: i64, args: *const u8, _callee: f64, _this: f64) -> f64 {
    let key = arg(args, 0);
    tagged_bool(with_map(env, |entries| entries.has(key)).unwrap_or(false))
}

extern "C" fn delete(env: i64, args: *const u8, _callee: f64, _this: f64) -> f64 {
    let key = arg(args, 0);
    tagged_bool(with_map(env, |entries| entries.delete(key)).unwrap_or(false))
}

extern "C" fn clear(env: i64, _args: *const u8, _callee: f64, _this: f64) -> f64 {
    with_map(env, MapEntries::clear);
    tagged_undefined()
}

/// Calls `callback(value, key, map)` for every entry in insertion order. The
/// entries are copied first so that the callback may mutate the map safely.
extern "C" fn for_each(env: i64, args: *const u8, _callee: f64, _this: f64) -> f64 {
    let callback = arg(args, 0);
    let this = map_value(env);
    let entries = with_map(env, |entries| entries.iter().collect::<Vec<_>>()).unwrap_or_default();
    for (key, value) in entries {
        call(callback, &[value, key, this]);
    }
    tagged_undefined()
}

/// `map.keys()`: the keys as an array in insertion order, since the runtime has
/// no iterator protocol.
extern "C" fn keys(env: i64, _args: *const u8, _callee: f64, _this: f64) -> f64 {
    let keys =
        with_map(env, |entries| entries.iter().map(|(key, _)| key).collect()).unwrap_or_default();
    tagged_object(new_array(keys))
}

/// `map.values()`: the values as an array in insertion order.
extern "C" fn values(env: i64, _args: *const u8, _callee: f64, _this: f64) -> f64 {
    let values = with_map(env, |entries| {
        entries.iter().map(|(_, value)| value).collect()
    })
    .unwrap_or_default();
    tagged_object(new_array(values))
}

/// `map.entries()`: `[key, value]` pairs, as an array of two-element arrays.
extern "C" fn entries(env: i64, _args: *const u8, _callee: f64, _this: f64) -> f64 {
    let pairs = with_map(env, |entries| {
        entries
            .iter()
            .map(|(key, value)| tagged_object(new_array(vec![key, value])))
            .collect()
    })
    .unwrap_or_default();
    tagged_object(new_array(pairs))
}

extern "C" fn sealion_map_new() -> u64 {
    new_map() as u64
}

pub(super) fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        "sealion_map_new" => sealion_map_new as *const () as usize,
        _ => return None,
    })
}
