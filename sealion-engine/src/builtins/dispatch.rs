use std::collections::HashMap;

use cranelift_codegen::ir::{
    FuncRef, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value, condcodes::FloatCC, types,
};
use cranelift_frontend::FunctionBuilder;

use super::{
    BINARY_LIBM, MAX_SAFE_INTEGER, Namespace,
    math::{f16round, fround, hypot, is_integer, js_round, min_or_max, sign},
};
use crate::{Error, value};

fn argument(builder: &mut FunctionBuilder, args: &[Value], index: usize) -> Value {
    match args.get(index) {
        Some(value) => *value,
        None => value::undefined(builder),
    }
}

fn number_argument(
    builder: &mut FunctionBuilder,
    args: &[Value],
    index: usize,
    known: &[bool],
    strings: Option<&value::StringOps>,
) -> Value {
    let value = argument(builder, args, index);
    if known.get(index).copied().unwrap_or(false) {
        value
    } else {
        value::to_number(builder, value, strings)
    }
}

/// Materialises `args` in a stack block shaped like a call argument block, so
/// host helpers can read them through the same layout.
fn write_args(builder: &mut FunctionBuilder, args: &[Value]) -> Value {
    let slots = args.len() + 1;
    let size = u32::try_from(slots * 8).unwrap_or(u32::MAX);
    let slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3));
    let base = builder.ins().stack_addr(types::I64, slot, 0);
    let len = builder.ins().iconst(types::I64, args.len() as i64);
    builder.ins().store(MemFlags::new(), len, base, 0i32);
    for (index, &arg) in args.iter().enumerate() {
        builder
            .ins()
            .store(MemFlags::new(), arg, base, (8 + index * 8) as i32);
    }
    base
}

fn console_log(
    builder: &mut FunctionBuilder,
    funcs: &HashMap<&'static str, FuncRef>,
    args: &[Value],
) -> Result<Value, Error> {
    let func_ref = *funcs
        .get("sealion_console_log")
        .ok_or_else(|| Error::Unsupported("console.log is not available".to_string()))?;
    let base = write_args(builder, args);
    let values = builder.ins().iadd_imm(base, 8);
    let len = builder.ins().iconst(types::I64, args.len() as i64);
    builder.ins().call(func_ref, &[values, len]);
    Ok(value::undefined(builder))
}

fn call_libm(builder: &mut FunctionBuilder, func_ref: FuncRef, args: &[Value]) -> Value {
    let call = builder.ins().call(func_ref, args);
    builder.inst_results(call)[0]
}

/// Compiles `Math.foo(...)`, `Number.foo(...)`, `Object.foo(...)` and the free
/// global builtins, with `args` already evaluated.
#[allow(clippy::too_many_arguments)]
pub fn call(
    builder: &mut FunctionBuilder,
    funcs: &HashMap<&'static str, FuncRef>,
    fmod_ref: FuncRef,
    namespace: Option<Namespace>,
    name: &str,
    args: &[Value],
    known: &[bool],
    strings: Option<&value::StringOps>,
    construct: bool,
) -> Result<Value, Error> {
    if namespace == Some(Namespace::Console) {
        if strings.is_none() {
            return Err(Error::Unsupported(
                "console.log requires the dynamic runtime".to_string(),
            ));
        }
        return console_log(builder, funcs, args);
    }
    let value = match name {
        "abs" => {
            let x = number_argument(builder, args, 0, known, strings);
            builder.ins().fabs(x)
        }
        "ceil" => {
            let x = number_argument(builder, args, 0, known, strings);
            builder.ins().ceil(x)
        }
        "floor" => {
            let x = number_argument(builder, args, 0, known, strings);
            builder.ins().floor(x)
        }
        "round" => {
            let x = number_argument(builder, args, 0, known, strings);
            js_round(builder, x)
        }
        "trunc" => {
            let x = number_argument(builder, args, 0, known, strings);
            builder.ins().trunc(x)
        }
        "sqrt" => {
            let x = number_argument(builder, args, 0, known, strings);
            builder.ins().sqrt(x)
        }
        "fround" => {
            let x = number_argument(builder, args, 0, known, strings);
            fround(builder, x)
        }
        "min" => min_or_max(builder, args, false, known, strings),
        "max" => min_or_max(builder, args, true, known, strings),
        "hypot" => hypot(builder, args, known, strings),
        "f16round" => {
            let x = number_argument(builder, args, 0, known, strings);
            f16round(builder, x)
        }
        "random" => {
            let func_ref = *funcs
                .get("random")
                .ok_or_else(|| Error::Unsupported("Math.random is not available".to_string()))?;
            call_libm(builder, func_ref, &[])
        }
        "now" => {
            // The dynamic runtime reads the clock in milliseconds through its
            // host helper; the static backend keeps the libc `time` seconds.
            if let Some(&func_ref) = funcs.get("sealion_date_now") {
                call_libm(builder, func_ref, &[])
            } else {
                let func_ref = *funcs
                    .get("now")
                    .ok_or_else(|| Error::Unsupported("Date.now is not available".to_string()))?;
                let null = builder.ins().iconst(types::I64, 0);
                let call = builder.ins().call(func_ref, &[null]);
                let seconds = builder.inst_results(call)[0];
                let millis = builder.ins().imul_imm(seconds, 1000);
                builder.ins().fcvt_from_sint(types::F64, millis)
            }
        }
        "parse" => {
            let func_ref = *funcs.get("sealion_date_parse").ok_or_else(|| {
                Error::Unsupported("Date.parse requires the dynamic runtime".to_string())
            })?;
            let argument = argument(builder, args, 0);
            call_libm(builder, func_ref, &[argument])
        }
        "UTC" => {
            let func_ref = *funcs.get("sealion_date_utc").ok_or_else(|| {
                Error::Unsupported("Date.UTC requires the dynamic runtime".to_string())
            })?;
            let values = write_args(builder, args);
            let call = builder.ins().call(func_ref, &[values]);
            builder.inst_results(call)[0]
        }
        "fromCharCode" | "fromCodePoint" => {
            let symbol = if name == "fromCharCode" {
                "sealion_string_from_char_codes"
            } else {
                "sealion_string_from_code_points"
            };
            let func_ref = *funcs.get(symbol).ok_or_else(|| {
                Error::Unsupported(format!("String.{name} requires the dynamic runtime"))
            })?;
            let values = write_args(builder, args);
            let call = builder.ins().call(func_ref, &[values]);
            let raw = builder.inst_results(call)[0];
            value::string(builder, raw)
        }
        "Date" => {
            if construct {
                let func_ref = *funcs.get("sealion_date_construct").ok_or_else(|| {
                    Error::Unsupported("new Date requires the dynamic runtime".to_string())
                })?;
                let values = write_args(builder, args);
                let call = builder.ins().call(func_ref, &[values]);
                builder.inst_results(call)[0]
            } else {
                let func_ref = *funcs.get("sealion_date_call").ok_or_else(|| {
                    Error::Unsupported("Date() requires the dynamic runtime".to_string())
                })?;
                let call = builder.ins().call(func_ref, &[]);
                builder.inst_results(call)[0]
            }
        }
        "sign" => {
            let x = number_argument(builder, args, 0, known, strings);
            sign(builder, x)
        }
        "clz32" => {
            let x = argument(builder, args, 0);
            let int = value::to_int32(builder, fmod_ref, x, strings);
            let leading = builder.ins().clz(int);
            let wide = builder.ins().uextend(types::I64, leading);
            builder.ins().fcvt_from_uint(types::F64, wide)
        }
        "imul" => {
            let lhs = argument(builder, args, 0);
            let rhs = argument(builder, args, 1);
            let lhs = value::to_int32(builder, fmod_ref, lhs, strings);
            let rhs = value::to_int32(builder, fmod_ref, rhs, strings);
            let product = builder.ins().imul(lhs, rhs);
            value::from_int32(builder, product)
        }
        "isNaN" => {
            let x = if namespace == Some(Namespace::Number) {
                argument(builder, args, 0)
            } else {
                number_argument(builder, args, 0, known, strings)
            };
            let nan = value::is_nan(builder, x);
            value::from_bool(builder, nan)
        }
        "isFinite" => {
            let x = if namespace == Some(Namespace::Number) {
                argument(builder, args, 0)
            } else {
                number_argument(builder, args, 0, known, strings)
            };
            let finite = value::is_finite(builder, x);
            value::from_bool(builder, finite)
        }
        "isInteger" => {
            let x = argument(builder, args, 0);
            let integral = is_integer(builder, x);
            value::from_bool(builder, integral)
        }
        "isSafeInteger" => {
            let x = argument(builder, args, 0);
            let integral = is_integer(builder, x);
            let abs = builder.ins().fabs(x);
            let limit = builder.ins().f64const(MAX_SAFE_INTEGER);
            let small = builder.ins().fcmp(FloatCC::LessThanOrEqual, abs, limit);
            let safe = builder.ins().band(integral, small);
            value::from_bool(builder, safe)
        }
        "is" => {
            let lhs = argument(builder, args, 0);
            let rhs = argument(builder, args, 1);
            value::same_value(builder, lhs, rhs, strings)
        }
        "create" => {
            let func_ref = *funcs.get("sealion_object_create").ok_or_else(|| {
                Error::Unsupported("Object.create requires the dynamic runtime".to_string())
            })?;
            let proto = argument(builder, args, 0);
            call_libm(builder, func_ref, &[proto])
        }
        "getPrototypeOf" => {
            let func_ref = *funcs.get("sealion_object_get_prototype").ok_or_else(|| {
                Error::Unsupported("Object.getPrototypeOf requires the dynamic runtime".to_string())
            })?;
            let object = argument(builder, args, 0);
            call_libm(builder, func_ref, &[object])
        }
        "setPrototypeOf" => {
            let func_ref = *funcs.get("sealion_object_set_prototype").ok_or_else(|| {
                Error::Unsupported("Object.setPrototypeOf requires the dynamic runtime".to_string())
            })?;
            let object = argument(builder, args, 0);
            let proto = argument(builder, args, 1);
            call_libm(builder, func_ref, &[object, proto])
        }
        "hasOwn" => {
            let func_ref = *funcs.get("sealion_object_has_own").ok_or_else(|| {
                Error::Unsupported("Object.hasOwn requires the dynamic runtime".to_string())
            })?;
            let object = argument(builder, args, 0);
            let key = argument(builder, args, 1);
            call_libm(builder, func_ref, &[object, key])
        }
        "keys" | "values" | "entries" => {
            let symbol = match name {
                "keys" => "sealion_object_keys",
                "values" => "sealion_object_values",
                _ => "sealion_object_entries",
            };
            let func_ref = *funcs.get(symbol).ok_or_else(|| {
                Error::Unsupported("object enumeration requires the dynamic runtime".to_string())
            })?;
            let object = argument(builder, args, 0);
            call_libm(builder, func_ref, &[object])
        }
        "prototype" => {
            let symbol = match namespace {
                Some(Namespace::Array) => "sealion_array_prototype",
                Some(Namespace::Date) => "sealion_date_prototype",
                _ => "sealion_object_prototype",
            };
            let func_ref = *funcs.get(symbol).ok_or_else(|| {
                Error::Unsupported("Object.prototype requires the dynamic runtime".to_string())
            })?;
            let call = builder.ins().call(func_ref, &[]);
            let pointer = builder.inst_results(call)[0];
            value::object(builder, pointer)
        }
        "isArray" => {
            let func_ref = *funcs.get("sealion_array_is_array").ok_or_else(|| {
                Error::Unsupported("Array.isArray requires the dynamic runtime".to_string())
            })?;
            let array = argument(builder, args, 0);
            call_libm(builder, func_ref, &[array])
        }
        "Array" => {
            let func_ref = *funcs.get("sealion_array_construct").ok_or_else(|| {
                Error::Unsupported("Array requires the dynamic runtime".to_string())
            })?;
            let values = write_args(builder, args);
            let call = builder.ins().call(func_ref, &[values]);
            let pointer = builder.inst_results(call)[0];
            value::object(builder, pointer)
        }
        "of" => {
            let func_ref = *funcs.get("sealion_array_of").ok_or_else(|| {
                Error::Unsupported("Array.of requires the dynamic runtime".to_string())
            })?;
            let values = write_args(builder, args);
            let call = builder.ins().call(func_ref, &[values]);
            let pointer = builder.inst_results(call)[0];
            value::object(builder, pointer)
        }
        "from" => {
            let func_ref = *funcs.get("sealion_array_from").ok_or_else(|| {
                Error::Unsupported("Array.from requires the dynamic runtime".to_string())
            })?;
            let value = argument(builder, args, 0);
            call_libm(builder, func_ref, &[value])
        }
        "Map" => {
            let func_ref = *funcs.get("sealion_map_new").ok_or_else(|| {
                Error::Unsupported("Map requires the dynamic runtime".to_string())
            })?;
            let call = builder.ins().call(func_ref, &[]);
            let pointer = builder.inst_results(call)[0];
            value::object(builder, pointer)
        }
        "String" => {
            let ops = strings.ok_or_else(|| {
                Error::Unsupported("String() requires the dynamic runtime".to_string())
            })?;
            if args.is_empty() {
                let null = builder.ins().iconst(types::I64, 0);
                let call = builder.ins().call(ops.from_utf8, &[null, null]);
                let raw = builder.inst_results(call)[0];
                value::string(builder, raw)
            } else {
                let x = argument(builder, args, 0);
                value::to_string(builder, x, Some(ops)).unwrap()
            }
        }
        "Boolean" => {
            let x = argument(builder, args, 0);
            let truthy = value::truthy(builder, x, strings);
            value::from_bool(builder, truthy)
        }
        // Every module body starts with `__sealion_module("<path>")`, which is
        // how the generated prologue gets hold of its `module` object.
        "__sealion_module" => {
            let func_ref = *funcs.get("sealion_module_object").ok_or_else(|| {
                Error::Unsupported("__sealion_module requires the dynamic runtime".to_string())
            })?;
            let filename = argument(builder, args, 0);
            call_libm(builder, func_ref, &[filename])
        }
        "require" => {
            return Err(Error::Unsupported(
                "require must be called directly".to_string(),
            ));
        }
        "Number" => number_argument(builder, args, 0, known, strings),
        other => {
            let func_ref = *funcs
                .get(other)
                .ok_or_else(|| Error::Unsupported(format!("unknown builtin function: {other}")))?;
            if BINARY_LIBM.contains(&other) {
                let lhs = number_argument(builder, args, 0, known, strings);
                let rhs = number_argument(builder, args, 1, known, strings);
                call_libm(builder, func_ref, &[lhs, rhs])
            } else {
                let x = number_argument(builder, args, 0, known, strings);
                call_libm(builder, func_ref, &[x])
            }
        }
    };
    Ok(value)
}
