//! The `Math`, `Number`, `Object`, `Array`, `String`, `Date` and `console`
//! namespaces.
//!
//! They are compile-time namespaces whose members are either constants (folded
//! to an `f64` literal) or builtin functions (compiled to a libm call or a
//! short instruction sequence). The global `isNaN`, `isFinite`, `Boolean`,
//! `Number`, `String`, `Array`, `Map` and `Date` functions are compiled the
//! same way, as are the global `NaN` and `Infinity` constants.
//!
//! `Math`, `String` and `Date` are also real objects of the dynamic (JIT)
//! runtime, so a member can be read as a value; the static backend keeps them
//! compile-time only, and every namespace member call is dispatched here.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::{AbiParam, FuncRef, Function, Signature, types};
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;

use crate::{
    Error,
    compiler::{
        make_f64_binary_signature, make_f64_quad_to_f64_signature, make_f64_ternary_signature,
        make_f64_unary_signature, make_i64_unary_signature, make_nullary_f64_signature,
    },
};

mod dispatch;
mod math;

pub use dispatch::call;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Namespace {
    Math,
    Number,
    Object,
    Array,
    String,
    Date,
    Console,
}

/// libm entry points taking one `f64`.
const UNARY_LIBM: &[&str] = &[
    "cbrt", "exp", "expm1", "log", "log10", "log1p", "log2", "sin", "cos", "tan", "asin", "acos",
    "atan", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh",
];

/// libm entry points taking two `f64`s.
pub(super) const BINARY_LIBM: &[&str] = &["pow", "atan2"];

/// `Math` functions implemented inline rather than by a libm call.
const MATH_INLINE: &[&str] = &[
    "abs", "ceil", "floor", "round", "trunc", "sqrt", "fround", "min", "max", "clz32", "imul",
    "sign", "hypot", "random", "f16round",
];

/// `Number` functions implemented inline.
const NUMBER_INLINE: &[&str] = &["isNaN", "isFinite", "isInteger", "isSafeInteger"];

/// `Object` functions implemented by the dynamic runtime.
const OBJECT_INLINE: &[&str] = &[
    "is",
    "create",
    "getPrototypeOf",
    "setPrototypeOf",
    "hasOwn",
    "keys",
    "values",
    "entries",
    "prototype",
];

/// `Array` static functions implemented by the dynamic runtime.
const ARRAY_INLINE: &[&str] = &["isArray", "of", "from", "prototype"];

/// `String` static functions implemented by the dynamic runtime.
const STRING_INLINE: &[&str] = &["fromCharCode", "fromCodePoint"];

/// `Date` functions implemented inline or by the dynamic runtime.
const DATE_INLINE: &[&str] = &["now", "parse", "UTC", "prototype"];

/// `console` functions implemented by the dynamic runtime.
const CONSOLE_INLINE: &[&str] = &["log"];

/// The `Error` family, in the order `jit::errors` keys its prototypes and the
/// compiler passes a kind to the runtime.
pub const ERROR_NAMES: [&str; 7] = [
    "Error",
    "TypeError",
    "RangeError",
    "SyntaxError",
    "ReferenceError",
    "EvalError",
    "URIError",
];

/// The messages the compiler raises, indexed by the code it emits. The runtime
/// builds the `TypeError` of `RAISE_MESSAGES[code]`; see `jit::errors`.
pub mod raise {
    /// A call whose callee is not a function value.
    pub const NOT_A_FUNCTION: i64 = 1;
    /// `null.x` / `null[k]`.
    pub const READ_NULL: i64 = 2;
    /// `undefined.x` / `undefined[k]`.
    pub const READ_UNDEFINED: i64 = 3;
    /// `null.x = v` / `null[k] = v`.
    pub const SET_NULL: i64 = 4;
    /// `undefined.x = v` / `undefined[k] = v`.
    pub const SET_UNDEFINED: i64 = 5;
    /// `k in null`.
    pub const IN_NULL: i64 = 6;
    /// `k in undefined`.
    pub const IN_UNDEFINED: i64 = 7;
    /// `delete null.x`.
    pub const DELETE_NULL: i64 = 8;
    /// `delete undefined.x`.
    pub const DELETE_UNDEFINED: i64 = 9;
    /// `new` on a value that is not a function.
    pub const NOT_A_CONSTRUCTOR: i64 = 10;
}

/// The text of every raise code, so a message can be a single table lookup. Only
/// the dynamic runtime raises, so the table is not built with the `jit` feature
/// off.
#[cfg(feature = "jit")]
pub const RAISE_MESSAGES: [&str; 11] = [
    "",
    "value is not a function",
    "cannot read properties of null",
    "cannot read properties of undefined",
    "cannot set properties of null",
    "cannot set properties of undefined",
    "cannot use 'in' on null",
    "cannot use 'in' on undefined",
    "cannot delete properties of null",
    "cannot delete properties of undefined",
    "value is not a constructor",
];

pub(crate) const MATH_CONSTANTS: &[(&str, f64)] = &[
    ("PI", std::f64::consts::PI),
    ("E", std::f64::consts::E),
    ("LN2", std::f64::consts::LN_2),
    ("LN10", std::f64::consts::LN_10),
    ("LOG2E", std::f64::consts::LOG2_E),
    ("LOG10E", std::f64::consts::LOG10_E),
    ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
    ("SQRT2", std::f64::consts::SQRT_2),
];

const NUMBER_CONSTANTS: &[(&str, f64)] = &[
    ("MAX_VALUE", f64::MAX),
    ("MIN_VALUE", f64::from_bits(1)),
    ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
    ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
    ("EPSILON", f64::EPSILON),
    ("NaN", f64::NAN),
    ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
    ("POSITIVE_INFINITY", f64::INFINITY),
];

/// `2**53 - 1`, the largest integer a double represents exactly.
pub(super) const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub struct Builtins {
    /// Property names, so that a member expression can be recognised.
    names: HashSet<&'static str>,
    funcs: HashMap<&'static str, FuncId>,
}

impl Builtins {
    /// `dynamic` declares the host helpers of the dynamic runtime; the AOT
    /// backend leaves them out so that no unresolved symbol is emitted.
    pub fn new(module: &mut ObjectModule, dynamic: bool) -> Result<Self, Error> {
        let unary_sig = make_f64_unary_signature(module);
        let binary_sig = make_f64_binary_signature(module);
        let mut funcs = HashMap::new();
        for &name in UNARY_LIBM {
            let id = module.declare_function(name, Linkage::Import, &unary_sig)?;
            funcs.insert(name, id);
        }
        for &name in BINARY_LIBM {
            let id = module.declare_function(name, Linkage::Import, &binary_sig)?;
            funcs.insert(name, id);
        }
        let nullary_sig = make_nullary_f64_signature(module);
        let random_id = module.declare_function("drand48", Linkage::Import, &nullary_sig)?;
        funcs.insert("random", random_id);
        let time_sig = make_i64_unary_signature(module);
        let time_id = module.declare_function("time", Linkage::Import, &time_sig)?;
        funcs.insert("now", time_id);

        let string_from_utf8_sig = make_i64_pair_to_i64_signature(module);
        let from_utf8_id = module.declare_function(
            "sealion_string_from_utf8",
            Linkage::Import,
            &string_from_utf8_sig,
        )?;
        funcs.insert("sealion_string_from_utf8", from_utf8_id);
        let string_key_sig = make_i64_ternary_to_f64_signature(module);
        let key_id =
            module.declare_function("sealion_string_key", Linkage::Import, &string_key_sig)?;
        funcs.insert("sealion_string_key", key_id);
        let f64_predicate_sig = make_f64_predicate_signature(module);
        let truthy_id = module.declare_function(
            "sealion_string_truthy",
            Linkage::Import,
            &f64_predicate_sig,
        )?;
        funcs.insert("sealion_string_truthy", truthy_id);
        let f64_binary_to_i32_sig = make_f64_binary_to_i32_signature(module);
        let compare_id = module.declare_function(
            "sealion_string_compare",
            Linkage::Import,
            &f64_binary_to_i32_sig,
        )?;
        funcs.insert("sealion_string_compare", compare_id);
        let void_sig = make_i64_pair_void_signature(module);
        let console_log_id =
            module.declare_function("sealion_console_log", Linkage::Import, &void_sig)?;
        funcs.insert("sealion_console_log", console_log_id);
        for name in ["sealion_string_to_number", "sealion_string_to_string"] {
            let id = module.declare_function(name, Linkage::Import, &unary_sig)?;
            funcs.insert(name, id);
        }
        for name in [
            "sealion_string_add",
            "sealion_string_strict_equal",
            "sealion_string_loose_equal",
            "sealion_string_same_value",
        ] {
            let id = module.declare_function(name, Linkage::Import, &binary_sig)?;
            funcs.insert(name, id);
        }

        if dynamic {
            let pointer_sig = make_nullary_i64_signature(module);
            let new_id =
                module.declare_function("sealion_object_new", Linkage::Import, &pointer_sig)?;
            funcs.insert("sealion_object_new", new_id);
            let literal_sig = make_i64_ternary_to_f64_signature(module);
            let literal_id =
                module.declare_function("sealion_object_literal", Linkage::Import, &literal_sig)?;
            funcs.insert("sealion_object_literal", literal_id);
            for name in [
                "sealion_object_get",
                "sealion_object_has",
                "sealion_object_delete",
            ] {
                let id = module.declare_function(name, Linkage::Import, &binary_sig)?;
                funcs.insert(name, id);
            }
            let ternary_sig = make_f64_ternary_signature(module);
            let set_id =
                module.declare_function("sealion_object_set", Linkage::Import, &ternary_sig)?;
            funcs.insert("sealion_object_set", set_id);
            let get_cached_sig = make_f64_pair_i64_pair_to_f64_signature(module);
            let get_cached_id = module.declare_function(
                "sealion_object_get_cached",
                Linkage::Import,
                &get_cached_sig,
            )?;
            funcs.insert("sealion_object_get_cached", get_cached_id);
            let get_keyed_sig = make_f64_pair_i64_to_f64_signature(module);
            let get_keyed_id = module.declare_function(
                "sealion_object_get_keyed",
                Linkage::Import,
                &get_keyed_sig,
            )?;
            funcs.insert("sealion_object_get_keyed", get_keyed_id);
            let set_cached_sig = make_f64_triple_i64_pair_to_f64_signature(module);
            let set_cached_id = module.declare_function(
                "sealion_object_set_cached",
                Linkage::Import,
                &set_cached_sig,
            )?;
            funcs.insert("sealion_object_set_cached", set_cached_id);
            let set_keyed_sig = make_f64_triple_i64_to_f64_signature(module);
            let set_keyed_id = module.declare_function(
                "sealion_object_set_keyed",
                Linkage::Import,
                &set_keyed_sig,
            )?;
            funcs.insert("sealion_object_set_keyed", set_keyed_id);

            // `new`, `instanceof` and the `for..in` / `for..of` host helpers.
            let unary_sig = make_f64_unary_signature(module);
            let handle_sig = make_f64_to_i64_signature(module);
            for name in ["sealion_object_new_instance", "sealion_iter_new"] {
                let id = module.declare_function(name, Linkage::Import, &handle_sig)?;
                funcs.insert(name, id);
            }
            let for_in_id = module.declare_function(
                "sealion_object_for_in_keys",
                Linkage::Import,
                &unary_sig,
            )?;
            funcs.insert("sealion_object_for_in_keys", for_in_id);
            let i64_to_f64_sig = make_i64_to_f64_signature(module);
            for name in ["sealion_iter_next", "sealion_iter_value"] {
                let id = module.declare_function(name, Linkage::Import, &i64_to_f64_sig)?;
                funcs.insert(name, id);
            }
            let instance_of_id =
                module.declare_function("sealion_instanceof", Linkage::Import, &binary_sig)?;
            funcs.insert("sealion_instanceof", instance_of_id);

            let length_sig = make_i64_unary_signature(module);
            for name in [
                "sealion_array_new",
                "sealion_array_construct",
                "sealion_array_of",
            ] {
                let id = module.declare_function(name, Linkage::Import, &length_sig)?;
                funcs.insert(name, id);
            }
            let is_array_id =
                module.declare_function("sealion_array_is_array", Linkage::Import, &unary_sig)?;
            funcs.insert("sealion_array_is_array", is_array_id);
            let from_id =
                module.declare_function("sealion_array_from", Linkage::Import, &unary_sig)?;
            funcs.insert("sealion_array_from", from_id);

            let new_map_id =
                module.declare_function("sealion_map_new", Linkage::Import, &pointer_sig)?;
            funcs.insert("sealion_map_new", new_map_id);

            for name in [
                "sealion_object_create",
                "sealion_object_get_prototype",
                "sealion_object_keys",
                "sealion_object_values",
                "sealion_object_entries",
            ] {
                let id = module.declare_function(name, Linkage::Import, &unary_sig)?;
                funcs.insert(name, id);
            }
            for name in ["sealion_object_set_prototype", "sealion_object_has_own"] {
                let id = module.declare_function(name, Linkage::Import, &binary_sig)?;
                funcs.insert(name, id);
            }
            for name in ["sealion_object_prototype", "sealion_array_prototype"] {
                let id = module.declare_function(name, Linkage::Import, &pointer_sig)?;
                funcs.insert(name, id);
            }

            // `Error` constructors and the compiler's own raises.
            let error_constructor_sig = make_i64_to_f64_signature(module);
            let constructor_id = module.declare_function(
                "sealion_error_constructor",
                Linkage::Import,
                &error_constructor_sig,
            )?;
            funcs.insert("sealion_error_constructor", constructor_id);
            let error_msg_sig = make_i64_pair_to_f64_signature(module);
            let error_msg_id =
                module.declare_function("sealion_error_msg", Linkage::Import, &error_msg_sig)?;
            funcs.insert("sealion_error_msg", error_msg_id);

            for name in [
                "sealion_math_object",
                "sealion_string_object",
                "sealion_date_object",
                "sealion_date_prototype",
            ] {
                let id = module.declare_function(name, Linkage::Import, &pointer_sig)?;
                funcs.insert(name, id);
            }
            for name in [
                "sealion_string_from_char_codes",
                "sealion_string_from_code_points",
            ] {
                let id = module.declare_function(name, Linkage::Import, &length_sig)?;
                funcs.insert(name, id);
            }
            let i64_to_f64_sig = make_i64_to_f64_signature(module);
            for name in ["sealion_date_construct", "sealion_date_utc"] {
                let id = module.declare_function(name, Linkage::Import, &i64_to_f64_sig)?;
                funcs.insert(name, id);
            }
            for name in ["sealion_date_now", "sealion_date_call"] {
                let id = module.declare_function(name, Linkage::Import, &nullary_sig)?;
                funcs.insert(name, id);
            }

            // CommonJS `require`: the specifier, the calling module's
            // `__dirname`, and the address of its exception slot.
            let require_sig = make_f64_pair_i64_to_f64_signature(module);
            let require_id =
                module.declare_function("sealion_require", Linkage::Import, &require_sig)?;
            funcs.insert("sealion_require", require_id);
            let module_object_id =
                module.declare_function("sealion_module_object", Linkage::Import, &unary_sig)?;
            funcs.insert("sealion_module_object", module_object_id);
            let report_sig = make_f64_void_signature(module);
            let report_id = module.declare_function(
                "sealion_report_exception",
                Linkage::Import,
                &report_sig,
            )?;
            funcs.insert("sealion_report_exception", report_id);

            // ES modules: the specifier, the importing module's directory and
            // the exception slot; the namespace of a module by path; and the
            // copy an `export * from` performs.
            let import_id =
                module.declare_function("sealion_import", Linkage::Import, &require_sig)?;
            funcs.insert("sealion_import", import_id);
            let namespace_id =
                module.declare_function("sealion_module_namespace", Linkage::Import, &unary_sig)?;
            funcs.insert("sealion_module_namespace", namespace_id);
            let export_star_sig = make_f64_pair_void_signature(module);
            let export_star_id = module.declare_function(
                "sealion_export_star",
                Linkage::Import,
                &export_star_sig,
            )?;
            funcs.insert("sealion_export_star", export_star_id);
            let parse_id =
                module.declare_function("sealion_date_parse", Linkage::Import, &unary_sig)?;
            funcs.insert("sealion_date_parse", parse_id);

            // Spread, rest parameters, `arguments` and accessors.
            let push_sig = crate::compiler::make_i64_f64_void_signature(module);
            for name in ["sealion_list_push", "sealion_list_extend"] {
                let id = module.declare_function(name, Linkage::Import, &push_sig)?;
                funcs.insert(name, id);
            }
            let list_new_id =
                module.declare_function("sealion_list_new", Linkage::Import, &pointer_sig)?;
            funcs.insert("sealion_list_new", list_new_id);
            let block_id =
                module.declare_function("sealion_list_block", Linkage::Import, &length_sig)?;
            funcs.insert("sealion_list_block", block_id);
            let i64_to_f64_sig = make_i64_to_f64_signature(module);
            for name in ["sealion_list_array", "sealion_arguments"] {
                let id = module.declare_function(name, Linkage::Import, &i64_to_f64_sig)?;
                funcs.insert(name, id);
            }
            let rest_args_sig = make_i64_pair_to_f64_signature(module);
            let rest_args_id =
                module.declare_function("sealion_rest_args", Linkage::Import, &rest_args_sig)?;
            funcs.insert("sealion_rest_args", rest_args_id);
            for name in [
                "sealion_iter_at",
                "sealion_array_rest",
                "sealion_object_spread",
                "sealion_object_rest",
            ] {
                let id = module.declare_function(name, Linkage::Import, &binary_sig)?;
                funcs.insert(name, id);
            }
            let accessor_sig = make_f64_quad_to_f64_signature(module);
            let accessor_id = module.declare_function(
                "sealion_object_define_accessor",
                Linkage::Import,
                &accessor_sig,
            )?;
            funcs.insert("sealion_object_define_accessor", accessor_id);
        }

        let names = MATH_CONSTANTS
            .iter()
            .map(|(name, _)| *name)
            .chain(NUMBER_CONSTANTS.iter().map(|(name, _)| *name))
            .chain(UNARY_LIBM.iter().copied())
            .chain(BINARY_LIBM.iter().copied())
            .chain(MATH_INLINE.iter().copied())
            .chain(NUMBER_INLINE.iter().copied())
            .chain(OBJECT_INLINE.iter().copied())
            .chain(ARRAY_INLINE.iter().copied())
            .chain(STRING_INLINE.iter().copied())
            .chain(DATE_INLINE.iter().copied())
            .chain(CONSOLE_INLINE.iter().copied())
            .collect();

        Ok(Self { names, funcs })
    }

    /// The namespace a bare identifier names.
    pub fn namespace(&self, name: &str) -> Option<Namespace> {
        match name {
            "Math" => Some(Namespace::Math),
            "Number" => Some(Namespace::Number),
            "Object" => Some(Namespace::Object),
            "Array" => Some(Namespace::Array),
            "String" => Some(Namespace::String),
            "Date" => Some(Namespace::Date),
            "console" => Some(Namespace::Console),
            _ => None,
        }
    }

    /// A free global function such as `isNaN`, `Boolean` or `require`.
    pub fn global_function(&self, name: &str) -> Option<&'static str> {
        match name {
            "require" => Some("require"),
            "__sealion_module" => Some("__sealion_module"),
            "isNaN" => Some("isNaN"),
            "isFinite" => Some("isFinite"),
            "Boolean" => Some("Boolean"),
            "Number" => Some("Number"),
            "String" => Some("String"),
            "Array" => Some("Array"),
            "Map" => Some("Map"),
            "Date" => Some("Date"),
            _ => None,
        }
    }

    /// A free global constant such as `NaN` or `Infinity`.
    pub fn global_constant(&self, name: &str) -> Option<f64> {
        match name {
            "NaN" => Some(f64::NAN),
            "Infinity" => Some(f64::INFINITY),
            _ => None,
        }
    }

    pub fn is_undefined(&self, name: &str) -> bool {
        name == "undefined"
    }

    /// The runtime kind of an `Error`-family constructor such as `TypeError`.
    pub fn error_kind(&self, name: &str) -> Option<i64> {
        ERROR_NAMES
            .iter()
            .position(|known| *known == name)
            .map(|index| index as i64)
    }

    /// The `typeof` result for one of the engine's builtin globals. `Math` and
    /// `console` are plain objects, so every other namespace names a function.
    pub fn typeof_name(&self, name: &str) -> Option<&'static str> {
        if self.is_undefined(name) {
            Some("undefined")
        } else if self.global_constant(name).is_some() {
            Some("number")
        } else if self.global_function(name).is_some()
            || self.error_kind(name).is_some()
            || matches!(
                self.namespace(name),
                Some(Namespace::Object | Namespace::Date)
            )
        {
            Some("function")
        } else if self.namespace(name).is_some() {
            Some("object")
        } else {
            None
        }
    }

    /// True when `name` is one of the engine's builtin globals.
    pub fn is_global(&self, name: &str) -> bool {
        self.namespace(name).is_some()
            || self.global_function(name).is_some()
            || self.global_constant(name).is_some()
            || self.error_kind(name).is_some()
            || self.is_undefined(name)
    }

    pub fn property(&self, name: &str) -> Option<&'static str> {
        self.names.get(name).copied()
    }

    /// True when `name` is a constant or function member of `namespace`.
    pub fn has(&self, namespace: Namespace, name: &str) -> bool {
        if self.constant(namespace, name).is_some() {
            return true;
        }
        match namespace {
            Namespace::Math => {
                UNARY_LIBM.contains(&name)
                    || BINARY_LIBM.contains(&name)
                    || MATH_INLINE.contains(&name)
            }
            Namespace::Number => NUMBER_INLINE.contains(&name),
            Namespace::Object => OBJECT_INLINE.contains(&name),
            Namespace::Array => ARRAY_INLINE.contains(&name),
            Namespace::String => STRING_INLINE.contains(&name),
            Namespace::Date => DATE_INLINE.contains(&name),
            Namespace::Console => CONSOLE_INLINE.contains(&name),
        }
    }

    /// The constant folded into the program for `namespace.member`, if any.
    pub fn constant(&self, namespace: Namespace, name: &str) -> Option<f64> {
        let table = match namespace {
            Namespace::Math => MATH_CONSTANTS,
            Namespace::Number => NUMBER_CONSTANTS,
            Namespace::Object
            | Namespace::Array
            | Namespace::String
            | Namespace::Date
            | Namespace::Console => {
                return None;
            }
        };
        table
            .iter()
            .find_map(|(candidate, value)| (*candidate == name).then_some(*value))
    }

    pub fn declare_in(
        &self,
        module: &mut ObjectModule,
        func: &mut Function,
    ) -> HashMap<&'static str, FuncRef> {
        self.funcs
            .iter()
            .map(|(name, id)| (*name, module.declare_func_in_func(*id, func)))
            .collect()
    }
}

/// `f64 -> i64`, for the host helpers that hand out an opaque handle.
fn make_f64_to_i64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

fn make_nullary_i64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

fn make_i64_to_f64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::F64));
    sig
}

/// `(i64, i64, i64) -> f64`, for the literal-key cache.
/// `(i64, i64) -> f64`, for the error a raise code names.
fn make_i64_pair_to_f64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::F64));
    sig
}

fn make_i64_ternary_to_f64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    for _ in 0..3 {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::F64));
    sig
}

/// `(f64, f64, i64) -> f64`, for a cached property read.
fn make_f64_pair_i64_to_f64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig.params.push(AbiParam::new(types::F64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::F64));
    sig
}

/// `(f64, f64, i64, i64) -> f64`, for a cached property read over `ways` shapes.
fn make_f64_pair_i64_pair_to_f64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig.params.push(AbiParam::new(types::F64));
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::F64));
    sig
}

/// `(f64, f64, f64, i64, i64) -> f64`, for a cached property write over `ways`
/// shapes.
fn make_f64_triple_i64_pair_to_f64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    for _ in 0..3 {
        sig.params.push(AbiParam::new(types::F64));
    }
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::F64));
    sig
}

/// `(f64, f64, f64, i64) -> f64`, for a cached property write.
fn make_f64_triple_i64_to_f64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    for _ in 0..3 {
        sig.params.push(AbiParam::new(types::F64));
    }
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::F64));
    sig
}

fn make_i64_pair_to_i64_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

fn make_f64_predicate_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig.returns.push(AbiParam::new(types::I8));
    sig
}

fn make_f64_binary_to_i32_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig.params.push(AbiParam::new(types::F64));
    sig.returns.push(AbiParam::new(types::I32));
    sig
}

/// `f64 -> ()`, for a host helper called for its effect.
fn make_f64_pair_void_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig.params.push(AbiParam::new(types::F64));
    sig
}

fn make_f64_void_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig
}

fn make_i64_pair_void_signature(module: &mut ObjectModule) -> Signature {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig
}
