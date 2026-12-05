//! JavaScript error values: the `Error` family of the dynamic runtime.
//!
//! `Error`, `TypeError`, `RangeError`, `SyntaxError`, `ReferenceError`,
//! `EvalError` and `URIError` are native function records created on first use.
//! Each owns a `prototype` object whose own `name` and `message` properties are
//! hidden, and every prototype but `Error.prototype` chains to
//! `Error.prototype`, which chains to `Object.prototype`. So `e.name` reads
//! through the chain, `Object.keys(e)` is empty, `e.toString()` is answered by
//! `Object.prototype.toString` (which prints [`error_to_js_string`]) and
//! `e instanceof Error` is true for every kind.
//!
//! An instance gets its own hidden `message` from the constructor argument, so
//! `new TypeError("bad") + ""` is `"TypeError: bad"`.
//!
//! There is no `stack` property: the runtime keeps no unwinder to build one.
//!
//! Nothing here touches the exception slot. The compiler raises the errors this
//! module builds (`sealion_error_msg`) and stores them in the slot itself; see
//! `docs/internals/TRY_CATCH.md`.

use std::sync::OnceLock;

use sealion_string::JsString;

use super::arrays::{arg, arg_count};
use super::functions;
use super::objects::{
    JsObject, chain_get, define_hidden_property, new_object_with_prototype, object_pointer,
    object_prototype, tagged_object,
};
use super::strings::{is_string, tagged_string, tagged_undefined, to_js_string};
use crate::builtins::{ERROR_NAMES, RAISE_MESSAGES};
use crate::value::TAG_UNDEFINED;

/// How many error kinds the runtime knows, one per name in [`ERROR_NAMES`].
const KINDS: usize = ERROR_NAMES.len();

/// How far [`kind_of`] walks a prototype chain before giving up. Every kind is
/// at most `Error.prototype` plus its own prototype away from its instances.
const MAX_CHAIN: usize = 8;

/// The prototypes and constructor records of the family, created on first use.
struct Family {
    /// The prototype object of each kind, `Error.prototype` first.
    prototypes: [usize; KINDS],
    /// The NaN-boxed constructor function value of each kind.
    constructors: [u64; KINDS],
}

fn family() -> &'static Family {
    static FAMILY: OnceLock<Family> = OnceLock::new();
    FAMILY.get_or_init(|| {
        let root = object_prototype();
        let mut prototypes = [0usize; KINDS];
        for (index, name) in ERROR_NAMES.iter().enumerate() {
            let parent = if index == 0 {
                root
            } else {
                prototypes[0] as *mut JsObject
            };
            let prototype = new_object_with_prototype(parent);
            define_hidden_property(prototype, "name", tagged_string(JsString::from(*name)));
            define_hidden_property(prototype, "message", tagged_string(JsString::from("")));
            prototypes[index] = prototype as usize;
        }

        let mut constructors = [0u64; KINDS];
        for (index, name) in ERROR_NAMES.iter().enumerate() {
            let value =
                functions::new_record(error_construct as *const () as usize, index as u64, true);
            let object = functions::function_object(value)
                .expect("a function record always owns a property bag");
            let prototype = prototypes[index] as *mut JsObject;
            define_hidden_property(object, "prototype", tagged_object(prototype));
            define_hidden_property(object, "name", tagged_string(JsString::from(*name)));
            define_hidden_property(prototype, "constructor", value);
            constructors[index] = value.to_bits();
        }

        Family {
            prototypes,
            constructors,
        }
    })
}

/// The index of `kind`, clamped so that a corrupt value cannot index out of the
/// table.
fn kind_index(kind: u64) -> usize {
    (kind as usize).min(KINDS - 1)
}

fn prototype_of(kind: u64) -> *mut JsObject {
    family().prototypes[kind_index(kind)] as *mut JsObject
}

fn with_message(pointer: *mut JsObject, message: JsString) {
    define_hidden_property(pointer, "message", tagged_string(message));
}

/// Builds an error of `kind`, converting `message` with `ToString` unless it is
/// `undefined`, which leaves the prototype's empty message showing.
pub(super) fn new_error(kind: u64, message: f64) -> f64 {
    let pointer = new_object_with_prototype(prototype_of(kind));
    if message.to_bits() >> 48 != TAG_UNDEFINED {
        with_message(pointer, to_js_string(message));
    }
    tagged_object(pointer)
}

/// Builds the error the compiler raises for `code`: kind `kind` with the
/// message `RAISE_MESSAGES[code]`.
pub(super) fn raised_error(kind: u64, code: u64) -> f64 {
    let pointer = new_object_with_prototype(prototype_of(kind));
    let text = RAISE_MESSAGES.get(code as usize).copied().unwrap_or("");
    with_message(pointer, JsString::from(text));
    tagged_object(pointer)
}

/// The kind of `value`, found by walking its prototype chain, or `None` when it
/// is not an instance of the family.
pub(super) fn kind_of(value: f64) -> Option<usize> {
    let family = family();
    let mut current = object_pointer(value);
    let mut depth = 0;
    while let Some(pointer) = current {
        if depth > MAX_CHAIN {
            return None;
        }
        if let Some(index) = family
            .prototypes
            .iter()
            .position(|known| *known == pointer as usize)
        {
            return Some(index);
        }
        current = unsafe { (*pointer).prototype };
        depth += 1;
    }
    None
}

/// The `name` or `message` an error's chain gives, as a host string.
fn string_property(value: f64, key: &str) -> Option<JsString> {
    let found = chain_get(value, &JsString::from(key))?;
    is_string(found).then(|| to_js_string(found))
}

/// The `toString` form of an error: `name: message`, or just `name` when the
/// message is empty. `None` for a value that is not an error, so that
/// `to_js_string` can fall through to its other object forms.
pub(super) fn error_to_js_string(value: f64) -> Option<JsString> {
    let kind = kind_of(value)?;
    let name = string_property(value, "name").unwrap_or_else(|| JsString::from(ERROR_NAMES[kind]));
    let message = string_property(value, "message").unwrap_or_else(|| JsString::from(""));
    if message.is_empty() {
        return Some(name);
    }
    Some(JsString::from(format!(
        "{}: {}",
        name.to_std_string_lossy(),
        message.to_std_string_lossy()
    )))
}

/// The entry point of every constructor: `new Error(message)` and
/// `Error(message)` build a fresh instance, ignoring the receiver `new`
/// allocated for them.
extern "C" fn error_construct(env: i64, args: *const u8, _callee: f64, _this: f64) -> f64 {
    let message = if arg_count(args) == 0 {
        tagged_undefined()
    } else {
        arg(args, 0)
    };
    new_error(env as u64, message)
}

/// The constructor function value of `kind`, for `var E = Error` and
/// `e instanceof Error`.
extern "C" fn sealion_error_constructor(kind: u64) -> f64 {
    let family = family();
    f64::from_bits(family.constructors[kind_index(kind)])
}

/// The error the compiler raises, with the message `RAISE_MESSAGES[code]`.
extern "C" fn sealion_error_msg(kind: u64, code: u64) -> f64 {
    raised_error(kind, code)
}

pub(super) fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        "sealion_error_constructor" => sealion_error_constructor as *const () as usize,
        "sealion_error_msg" => sealion_error_msg as *const () as usize,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::raise;

    fn type_error(code: i64) -> f64 {
        raised_error(1, code as u64)
    }

    #[test]
    fn the_raise_codes_name_real_messages() {
        assert_eq!(
            RAISE_MESSAGES[raise::NOT_A_FUNCTION as usize],
            "value is not a function"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::READ_NULL as usize],
            "cannot read properties of null"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::READ_UNDEFINED as usize],
            "cannot read properties of undefined"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::SET_NULL as usize],
            "cannot set properties of null"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::SET_UNDEFINED as usize],
            "cannot set properties of undefined"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::IN_NULL as usize],
            "cannot use 'in' on null"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::IN_UNDEFINED as usize],
            "cannot use 'in' on undefined"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::DELETE_NULL as usize],
            "cannot delete properties of null"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::DELETE_UNDEFINED as usize],
            "cannot delete properties of undefined"
        );
        assert_eq!(
            RAISE_MESSAGES[raise::NOT_A_CONSTRUCTOR as usize],
            "value is not a constructor"
        );
        // Code 0 is the empty message, used by a raise that has nothing to say.
        assert_eq!(RAISE_MESSAGES[0], "");
    }

    #[test]
    fn the_kinds_keep_the_order_the_compiler_passes() {
        assert_eq!(ERROR_NAMES.len(), KINDS);
        assert_eq!(ERROR_NAMES[0], "Error");
        assert_eq!(ERROR_NAMES[1], "TypeError");
        assert_eq!(ERROR_NAMES[2], "RangeError");
    }

    #[test]
    fn an_error_reads_its_name_and_message_through_the_prototype() {
        let error = new_error(0, tagged_string(JsString::from("boom")));
        assert_eq!(kind_of(error), Some(0));
        assert_eq!(
            chain_get(error, &JsString::from("name")).map(to_js_string),
            Some(JsString::from("Error"))
        );
        assert_eq!(
            chain_get(error, &JsString::from("message")).map(to_js_string),
            Some(JsString::from("boom"))
        );
    }

    #[test]
    fn a_subtype_chains_through_error() {
        let error = new_error(1, tagged_string(JsString::from("bad")));
        assert_eq!(kind_of(error), Some(1));
        let prototype = unsafe { (*object_pointer(error).unwrap()).prototype };
        assert_eq!(
            prototype.map(|pointer| pointer as usize),
            Some(family().prototypes[1])
        );
        // `TypeError.prototype` chains to `Error.prototype`, so one walk from an
        // instance reaches both.
        let parent = prototype.and_then(|pointer| unsafe { (*pointer).prototype });
        assert_eq!(
            parent.map(|pointer| pointer as usize),
            Some(family().prototypes[0])
        );
    }

    #[test]
    fn a_plain_object_is_not_an_error() {
        let object = tagged_object(new_object_with_prototype(object_prototype()));
        assert_eq!(kind_of(object), None);
        assert_eq!(error_to_js_string(object), None);
        assert_eq!(error_to_js_string(42.0), None);
        assert_eq!(error_to_js_string(tagged_undefined()), None);
    }

    #[test]
    fn the_string_form_is_name_colon_message() {
        let error = new_error(2, tagged_string(JsString::from("out of range")));
        assert_eq!(
            error_to_js_string(error).map(|text| text.to_std_string_lossy()),
            Some("RangeError: out of range".to_string())
        );
    }

    #[test]
    fn an_empty_message_leaves_the_name_alone() {
        let error = new_error(0, tagged_undefined());
        assert_eq!(
            error_to_js_string(error).map(|text| text.to_std_string_lossy()),
            Some("Error".to_string())
        );
        assert_eq!(
            chain_get(error, &JsString::from("message")).map(to_js_string),
            Some(JsString::from(""))
        );
    }

    #[test]
    fn a_raised_error_carries_the_table_message() {
        let error = type_error(raise::NOT_A_FUNCTION);
        assert_eq!(kind_of(error), Some(1));
        assert_eq!(
            error_to_js_string(error).map(|text| text.to_std_string_lossy()),
            Some("TypeError: value is not a function".to_string())
        );
    }

    #[test]
    fn an_unknown_code_yields_an_empty_message() {
        let error = raised_error(1, 0);
        assert_eq!(
            chain_get(error, &JsString::from("message")).map(to_js_string),
            Some(JsString::from(""))
        );
    }

    #[test]
    fn every_kind_has_a_distinct_constructor_and_prototype() {
        let family = family();
        for index in 0..KINDS {
            let constructor = f64::from_bits(family.constructors[index]);
            assert!(functions::is_function(constructor));
            let prototype = functions::property(constructor, &JsString::from("prototype"))
                .expect("a constructor owns its prototype");
            assert_eq!(
                object_pointer(prototype).map(|pointer| pointer as usize),
                Some(family.prototypes[index])
            );
            assert_eq!(
                chain_get(prototype, &JsString::from("constructor")).map(f64::to_bits),
                Some(constructor.to_bits())
            );
            assert_eq!(
                chain_get(prototype, &JsString::from("name")).map(to_js_string),
                Some(JsString::from(ERROR_NAMES[index]))
            );
        }
    }

    #[test]
    fn the_constructor_entry_point_reads_the_first_argument() {
        let mut block = [0u64; 4];
        block[0] = 1;
        block[1] = tagged_string(JsString::from("arg")).to_bits();
        let built = error_construct(1, block.as_ptr().cast::<u8>(), 0.0, 0.0);
        assert_eq!(kind_of(built), Some(1));
        assert_eq!(
            error_to_js_string(built).map(|text| text.to_std_string_lossy()),
            Some("TypeError: arg".to_string())
        );
        assert_eq!(
            chain_get(
                error_construct(0, block.as_ptr().cast::<u8>(), 0.0, 0.0),
                &JsString::from("message")
            )
            .map(to_js_string),
            Some(JsString::from("arg"))
        );
    }

    #[test]
    fn a_constructor_without_arguments_has_an_empty_message() {
        let mut block = [0u64; 1];
        block[0] = 0;
        let built = error_construct(0, block.as_ptr().cast::<u8>(), 0.0, 0.0);
        assert_eq!(
            chain_get(built, &JsString::from("message")).map(to_js_string),
            Some(JsString::from(""))
        );
    }

    #[test]
    fn a_message_is_converted_with_to_string() {
        let built = new_error(0, 42.0);
        assert_eq!(
            chain_get(built, &JsString::from("message")).map(to_js_string),
            Some(JsString::from("42"))
        );
    }

    #[test]
    fn a_custom_name_overrides_the_kind() {
        let error = new_error(1, tagged_string(JsString::from("boom")));
        define_hidden_property(
            object_pointer(error).unwrap(),
            "name",
            tagged_string(JsString::from("Custom")),
        );
        assert_eq!(
            error_to_js_string(error).map(|text| text.to_std_string_lossy()),
            Some("Custom: boom".to_string())
        );
    }

    #[test]
    fn the_constructor_lookup_exposes_both_entry_points() {
        assert!(lookup("sealion_error_constructor").is_some());
        assert!(lookup("sealion_error_msg").is_some());
        assert_eq!(lookup("sealion_error_missing"), None);
    }

    #[test]
    fn a_kind_out_of_range_is_clamped() {
        let error = raised_error(99, raise::READ_NULL as u64);
        assert_eq!(kind_of(error), Some(KINDS - 1));
    }
}
