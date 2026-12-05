//! Value lists, spread, rest parameters and the `arguments` object.
//!
//! `[...a, b]`, `f(...args)` and `function f(...rest)` all need a list whose
//! length is only known at run time, while the compiled code has already fixed
//! its argument buffers. Compiled code therefore builds one through a small
//! protocol: `sealion_list_new`, then one `sealion_list_push` (a value) or
//! `sealion_list_extend` (everything a value iterates) per source element in
//! source order — so evaluation order is the program's — and finally
//! `sealion_list_array` for an array literal or `sealion_list_block` for a call.
//!
//! A list is a leaked `Vec<f64>` behind an `i64` handle and an argument block
//! is a leaked `[count, v0, ...]` word array, matching the shape the callee
//! prologue and the host helpers already read. Like every other heap value in
//! this runtime, both live for the lifetime of the process.
//!
//! `arguments` is an array-like object rather than an array: it answers
//! `length` and the indices, and `Array.isArray(arguments)` is false.

use sealion_string::JsString;

use super::iter;
use super::objects::{
    define_hidden_property, define_property_named, new_array, new_object, own_names, own_read,
    set_own, tagged_object,
};
use super::strings::tagged_undefined;

/// Argument blocks hold at most this many values (`compiler::call::MAX_ARGS`).
const MAX_ARGS: usize = 32;

type List = Vec<f64>;

fn list(handle: i64) -> &'static mut List {
    unsafe { &mut *(handle as usize as *mut List) }
}

/// A word of a call argument block: `0` is the count, then one value per word.
fn block_len(block: *const u8) -> usize {
    (unsafe { *block.cast::<u64>() } as usize).min(MAX_ARGS)
}

fn block_value(block: *const u8, index: usize) -> f64 {
    if index >= block_len(block) {
        return tagged_undefined();
    }
    f64::from_bits(unsafe { *block.cast::<u64>().add(index + 1) })
}

/// A non-negative index, saturating the shapes destructuring accepts.
fn index_of(value: f64) -> usize {
    if value.is_finite() && value > 0.0 {
        value.min(MAX_ARGS as f64 * 4.0) as usize
    } else {
        0
    }
}

extern "C" fn sealion_list_new() -> u64 {
    Box::into_raw(Box::new(List::new())) as u64
}

extern "C" fn sealion_list_push(handle: i64, value: f64) {
    list(handle).push(value);
}

extern "C" fn sealion_list_extend(handle: i64, value: f64) {
    let values = iter::collect(value);
    list(handle).extend(values);
}

extern "C" fn sealion_list_array(handle: i64) -> f64 {
    let values = std::mem::take(list(handle));
    tagged_object(new_array(values))
}

/// The call argument block the list became. The callee reads its parameters
/// from it and never retains it, so the block is leaked rather than freed.
extern "C" fn sealion_list_block(handle: i64) -> u64 {
    let values = std::mem::take(list(handle));
    let count = values.len().min(MAX_ARGS);
    let mut words = Vec::with_capacity(count + 1);
    words.push(count as u64);
    words.extend(values.iter().take(count).map(|value| value.to_bits()));
    Box::leak(words.into_boxed_slice()).as_ptr() as u64
}

/// `(...rest)` of a call: every argument from `start` on, as an array.
extern "C" fn sealion_rest_args(args: *const u8, start: u64) -> f64 {
    let count = block_len(args);
    let start = (start as usize).min(count);
    let values = (start..count).map(|index| block_value(args, index));
    tagged_object(new_array(values.collect()))
}

/// The `arguments` object of a call.
extern "C" fn sealion_arguments(args: *const u8) -> f64 {
    let object = new_object();
    let count = block_len(args);
    for index in 0..count {
        let value = block_value(args, index);
        define_property_named(object, &JsString::from(index.to_string()), value);
    }
    define_hidden_property(object, "length", count as f64);
    tagged_object(object)
}

extern "C" fn sealion_iter_at(value: f64, index: f64) -> f64 {
    iter::nth(value, index_of(index))
}

extern "C" fn sealion_array_rest(value: f64, start: f64) -> f64 {
    tagged_object(new_array(iter::collect_from(value, index_of(start))))
}

/// `{ ...source }`: copies the own enumerable properties of `source`, invoking
/// their getters, as the specification requires. A `null` or `undefined`
/// source contributes nothing; a string source is not expanded.
extern "C" fn sealion_object_spread(target: f64, source: f64) -> f64 {
    for key in own_names(source) {
        let value = own_read(source, &key);
        set_own(target, &key, value);
    }
    target
}

/// `{ key, ...rest }`: the own enumerable properties of `source` whose name is
/// not in `excluded`, which is an array of the keys the pattern already bound.
extern "C" fn sealion_object_rest(source: f64, excluded: f64) -> f64 {
    let skipped: Vec<JsString> = iter::collect(excluded)
        .into_iter()
        .map(super::objects::key_of)
        .collect();
    let target = tagged_object(new_object());
    for key in own_names(source) {
        if skipped.contains(&key) {
            continue;
        }
        let value = own_read(source, &key);
        set_own(target, &key, value);
    }
    target
}

pub(super) fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        "sealion_list_new" => sealion_list_new as *const () as usize,
        "sealion_list_push" => sealion_list_push as *const () as usize,
        "sealion_list_extend" => sealion_list_extend as *const () as usize,
        "sealion_list_array" => sealion_list_array as *const () as usize,
        "sealion_list_block" => sealion_list_block as *const () as usize,
        "sealion_rest_args" => sealion_rest_args as *const () as usize,
        "sealion_arguments" => sealion_arguments as *const () as usize,
        "sealion_iter_at" => sealion_iter_at as *const () as usize,
        "sealion_array_rest" => sealion_array_rest as *const () as usize,
        "sealion_object_spread" => sealion_object_spread as *const () as usize,
        "sealion_object_rest" => sealion_object_rest as *const () as usize,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_block_carries_its_count_first() {
        let list = sealion_list_new() as i64;
        sealion_list_push(list, 1.0);
        sealion_list_push(list, 2.5);
        let block = sealion_list_block(list) as *const u8;
        assert_eq!(block_len(block), 2);
        assert_eq!(block_value(block, 0), 1.0);
        assert_eq!(block_value(block, 1), 2.5);
    }

    #[test]
    fn a_list_becomes_an_array() {
        let list = sealion_list_new() as i64;
        sealion_list_push(list, 1.0);
        let array = sealion_list_array(list);
        assert_eq!(super::super::objects::own_names(array).len(), 1);
    }

    #[test]
    fn every_entry_point_is_registered() {
        for name in [
            "sealion_list_new",
            "sealion_list_block",
            "sealion_rest_args",
            "sealion_arguments",
            "sealion_iter_at",
            "sealion_object_spread",
        ] {
            assert!(lookup(name).is_some(), "missing {name}");
        }
        assert_eq!(lookup("sealion_list_missing"), None);
    }

    #[test]
    fn a_number_index_is_clamped() {
        assert_eq!(index_of(-1.0), 0);
        assert_eq!(index_of(f64::NAN), 0);
        assert_eq!(index_of(3.0), 3);
    }
}
