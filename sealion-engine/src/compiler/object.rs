//! Object literals and property access for the dynamic runtime.
//!
//! An object is a [`crate::value::ObjectOps`] handle to a host-side
//! own-property table, which keeps the object model in one place
//! (`jit::objects`). A *statically named* access compiles to a guarded fast
//! path instead of a call: the site owns a 16-byte inline cache holding the
//! receiver shape it last served and the slot that shape gave the key, and a
//! same-shape receiver is read or written with two loads. Everything else — a
//! computed key, a different shape, a string, a function, an array element, a
//! prototype hit — falls back to the host helper, which refills the cache when
//! the key is an own slot.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    Block, BlockArg, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value, types,
};
use cranelift_frontend::FunctionBuilder;
use oxc_ast::ast::{ObjectExpression, ObjectPropertyKind, PropertyKey, PropertyKind};

use super::expr::{compile_expr, compile_string_data};
use super::flow::{emit_exception_check, raise_error};
use super::lists;
use super::{CodegenCtx, Flow, INLINE_CACHE_SIZE};
use crate::jit::objects::NAMED_CACHE_STRIDE;
use crate::jit::objects::{KEYED_CACHE_BYTES, KEYED_CACHE_PRIME, KEYED_CACHE_STRIDE};
use crate::{Error, builtins::raise, value};

fn ops(ctx: &CodegenCtx<'_>) -> Result<value::ObjectOps, Error> {
    ctx.objects
        .ok_or_else(|| Error::Unsupported("object values require the dynamic runtime".to_string()))
}

/// Raises a `TypeError` when a property operation targets `null` or
/// `undefined`, as the specification requires, and continues in a fresh block
/// when the receiver is something else. `code` is the message code for `null`
/// and `undefined_code` the one for `undefined`.
fn check_receiver<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    code: i64,
    undefined_code: i64,
) -> Result<(), Error> {
    if ctx.objects.is_none() {
        // The static backend has no objects and no error values of its own, so a
        // property read there stays `undefined` rather than raising.
        return Ok(());
    }
    let nullish = value::is_nullish(builder, object);
    let raise = builder.create_block();
    let ok = builder.create_block();
    builder.ins().brif(nullish, raise, &[], ok, &[]);

    builder.switch_to_block(raise);
    let undefined = value::is_undefined(builder, object);
    let undefined_block = builder.create_block();
    let null_block = builder.create_block();
    builder
        .ins()
        .brif(undefined, undefined_block, &[], null_block, &[]);

    builder.switch_to_block(undefined_block);
    raise_error(builder, ctx, flow, "TypeError", undefined_code)?;
    builder.switch_to_block(null_block);
    raise_error(builder, ctx, flow, "TypeError", code)?;

    builder.switch_to_block(ok);
    Ok(())
}

/// Reads `object[key]`.
pub(super) fn get<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: Value,
) -> Result<Value, Error> {
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::READ_NULL,
        raise::READ_UNDEFINED,
    )?;
    let call = builder.ins().call(ops(ctx)?.get, &[object, key]);
    let value = builder.inst_results(call)[0];
    // The key may name an accessor, whose getter can raise.
    emit_exception_check(builder, ctx, flow)?;
    Ok(value)
}

/// Writes `object[key] = value` and yields `value`.
pub(super) fn set<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: Value,
    value: Value,
) -> Result<Value, Error> {
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::SET_NULL,
        raise::SET_UNDEFINED,
    )?;
    let call = builder.ins().call(ops(ctx)?.set, &[object, key, value]);
    let result = builder.inst_results(call)[0];
    // The key may name an inherited setter, which can raise.
    emit_exception_check(builder, ctx, flow)?;
    Ok(result)
}

/// `key in object`.
pub(super) fn has<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: Value,
) -> Result<Value, Error> {
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::IN_NULL,
        raise::IN_UNDEFINED,
    )?;
    let call = builder.ins().call(ops(ctx)?.has, &[object, key]);
    Ok(builder.inst_results(call)[0])
}

/// `delete object[key]`.
pub(super) fn delete<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: Value,
) -> Result<Value, Error> {
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::DELETE_NULL,
        raise::DELETE_UNDEFINED,
    )?;
    let call = builder.ins().call(ops(ctx)?.delete, &[object, key]);
    Ok(builder.inst_results(call)[0])
}

/// The key of a statically named property, e.g. `o.length` or `{a: 1}`.
pub(super) fn static_key(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    name: &str,
) -> Result<Value, Error> {
    compile_string_data(builder, ctx, name)
}

/// Emits the shape probe of a statically named access site: one comparison per
/// way, branching to `fast` with the byte offset of the way that matched, and
/// falling through to `slow` when none does. `fast` must have one `I64`
/// parameter, appended here.
///
/// A monomorphic site compares once, because the way it filled is the first one
/// probed; a site serving several layouts probes until it finds the one that
/// matches, which is still far cheaper than the host call it replaces.
fn emit_shape_probe(
    builder: &mut FunctionBuilder,
    shape: Value,
    cache: Value,
    ways: usize,
    fast: Block,
    slow: Block,
) {
    builder.append_block_param(fast, types::I64);
    let mut checks = Vec::with_capacity(ways);
    for _ in 0..ways {
        checks.push(builder.create_block());
    }
    builder.ins().jump(checks[0], &[]);
    for (way, check) in checks.iter().enumerate() {
        builder.switch_to_block(*check);
        let offset = (way * NAMED_CACHE_STRIDE) as i64;
        let cached = builder
            .ins()
            .load(types::I64, MemFlags::new(), cache, offset as i32);
        let same = builder.ins().icmp(IntCC::Equal, shape, cached);
        let constant = builder.ins().iconst(types::I64, offset);
        let miss = checks.get(way + 1).copied().unwrap_or(slow);
        builder
            .ins()
            .brif(same, fast, &[BlockArg::Value(constant)], miss, &[]);
    }
}

/// Reads `object.name`, where `name` is known at compile time.
///
/// The fast path is a tag check, a shape comparison and two loads; a miss
/// calls the host helper with the site's inline cache.
pub(super) fn get_named<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    name: &str,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let Some((cache, ways)) = ctx.named_inline_cache(builder) else {
        let key = static_key(builder, ctx, name)?;
        return get(builder, ctx, flow, object, key);
    };
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::READ_NULL,
        raise::READ_UNDEFINED,
    )?;
    let probe = builder.create_block();
    let fast = builder.create_block();
    let slow = builder.create_block();
    let join = builder.create_block();
    let receiver_check = builder.create_block();
    let method = builder.create_block();
    let method_fast = builder.create_block();
    builder.append_block_param(join, types::F64);

    // `s.length` is a word in the string's own vtable, so a string receiver
    // answers it with one load instead of a host call. The extra check is only
    // emitted for this one property name.
    if name == "length" && ctx.strings.is_some() {
        let text = builder.create_block();
        let object_check = builder.create_block();
        let string = value::is_string(builder, object);
        builder.ins().brif(string, text, &[], object_check, &[]);

        builder.switch_to_block(text);
        let pointer = value::payload(builder, object);
        let length = builder.ins().load(
            types::I64,
            MemFlags::new(),
            pointer,
            value::STRING_LENGTH_OFFSET,
        );
        let length = builder.ins().fcvt_from_uint(types::F64, length);
        builder.ins().jump(join, &[BlockArg::Value(length)]);

        builder.switch_to_block(object_check);
        let is_object = value::is_object(builder, object);
        builder
            .ins()
            .brif(is_object, probe, &[], receiver_check, &[]);
    } else {
        let is_object = value::is_object(builder, object);
        builder
            .ins()
            .brif(is_object, probe, &[], receiver_check, &[]);
    }

    // A string resolves a method name from its kind's own table rather than
    // from a shape, so the two words of the cache hold the receiver and the
    // method record it gave this name.
    builder.switch_to_block(receiver_check);
    if ctx.strings.is_some() {
        let string = value::is_string(builder, object);
        builder.ins().brif(string, method, &[], slow, &[]);

        builder.switch_to_block(method);
        let wanted = builder.ins().bitcast(types::I64, MemFlags::new(), object);
        let cached = builder.ins().load(types::I64, MemFlags::new(), cache, 0);
        let hit = builder.ins().icmp(IntCC::Equal, wanted, cached);
        builder.ins().brif(hit, method_fast, &[], slow, &[]);

        builder.switch_to_block(method_fast);
        let found = builder.ins().load(types::F64, MemFlags::new(), cache, 8);
        builder.ins().jump(join, &[BlockArg::Value(found)]);
    } else {
        builder.ins().jump(slow, &[]);
    }

    builder.switch_to_block(probe);
    let pointer = value::payload(builder, object);
    let shape = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SHAPE_OFFSET,
    );
    emit_shape_probe(builder, shape, cache, ways, fast, slow);

    builder.switch_to_block(fast);
    let entry = builder.block_params(fast)[0];
    let entry = builder.ins().iadd(cache, entry);
    let slots = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SLOTS_OFFSET,
    );
    let index = builder.ins().load(types::I64, MemFlags::new(), entry, 8);
    let offset = builder.ins().imul_imm(index, 8);
    let address = builder.ins().iadd(slots, offset);
    let found = builder.ins().load(types::F64, MemFlags::new(), address, 0);
    builder.ins().jump(join, &[BlockArg::Value(found)]);

    builder.switch_to_block(slow);
    let key = static_key(builder, ctx, name)?;
    let ways = builder.ins().iconst(types::I64, ways as i64);
    let call = builder
        .ins()
        .call(ops.get_cached, &[object, key, cache, ways]);
    let value = builder.inst_results(call)[0];
    emit_exception_check(builder, ctx, flow)?;
    builder.ins().jump(join, &[BlockArg::Value(value)]);

    builder.switch_to_block(join);
    Ok(builder.block_params(join)[0])
}

/// Cells a computed access site owns: `KEYED_CACHE_BYTES` worth.
const KEYED_CACHE_CELLS: usize = KEYED_CACHE_BYTES / INLINE_CACHE_SIZE;

/// The address of the cache entry `key` maps to at a computed access site.
///
/// The runtime fills the same entry from the same hash, so the compiled probe
/// is a direct-mapped lookup with no loop.
fn keyed_entry(builder: &mut FunctionBuilder, key: Value, cache: Value) -> Value {
    let bits = builder.ins().bitcast(types::I64, MemFlags::new(), key);
    let prime = builder.ins().iconst(types::I64, KEYED_CACHE_PRIME as i64);
    let hashed = builder.ins().imul(bits, prime);
    let way = builder.ins().ushr_imm(hashed, 62);
    let offset = builder.ins().imul_imm(way, KEYED_CACHE_STRIDE as i64);
    builder.ins().iadd(cache, offset)
}

/// Reads `object[key]`, where the key is only known at run time.
///
/// The site owns a three-cell cache holding the receiver shape, the slot that
/// shape gave the key and the key itself, so a repeated `o[k]` on a same-shape
/// receiver with the same key is a shape comparison, a bit comparison and two
/// loads. Anything else — a different key, an array element, a prototype hit —
/// calls the host helper, which refills the cache when the key is an own slot.
pub(super) fn get_computed<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: Value,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let Some(cache) = ctx.inline_cache_of(builder, KEYED_CACHE_CELLS) else {
        return get(builder, ctx, flow, object, key);
    };
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::READ_NULL,
        raise::READ_UNDEFINED,
    )?;
    let probe = builder.create_block();
    let check_key = builder.create_block();
    let fast = builder.create_block();
    let slow = builder.create_block();
    let join = builder.create_block();
    builder.append_block_param(join, types::F64);

    let is_object = value::is_object(builder, object);
    builder.ins().brif(is_object, probe, &[], slow, &[]);

    builder.switch_to_block(probe);
    let pointer = value::payload(builder, object);
    let shape = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SHAPE_OFFSET,
    );
    let entry = keyed_entry(builder, key, cache);
    let cached_shape = builder.ins().load(types::I64, MemFlags::new(), entry, 0);
    let same_shape = builder.ins().icmp(IntCC::Equal, shape, cached_shape);
    builder.ins().brif(same_shape, check_key, &[], slow, &[]);

    // The string a key resolves to is immutable, so the same key value always
    // reaches the same slot and comparing the bit patterns is enough.
    builder.switch_to_block(check_key);
    let cached_key = builder.ins().load(types::I64, MemFlags::new(), entry, 16);
    let wanted = builder.ins().bitcast(types::I64, MemFlags::new(), key);
    let same_key = builder.ins().icmp(IntCC::Equal, cached_key, wanted);
    builder.ins().brif(same_key, fast, &[], slow, &[]);

    builder.switch_to_block(fast);
    let slots = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SLOTS_OFFSET,
    );
    let index = builder.ins().load(types::I64, MemFlags::new(), entry, 8);
    let offset = builder.ins().imul_imm(index, 8);
    let address = builder.ins().iadd(slots, offset);
    let found = builder.ins().load(types::F64, MemFlags::new(), address, 0);
    builder.ins().jump(join, &[BlockArg::Value(found)]);

    builder.switch_to_block(slow);
    let call = builder.ins().call(ops.get_keyed, &[object, key, cache]);
    let value = builder.inst_results(call)[0];
    emit_exception_check(builder, ctx, flow)?;
    builder.ins().jump(join, &[BlockArg::Value(value)]);

    builder.switch_to_block(join);
    Ok(builder.block_params(join)[0])
}

/// Writes `object[key] = value`, where the key is only known at run time.
/// Mirrors [`get_computed`].
pub(super) fn set_computed<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: Value,
    value: Value,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let Some(cache) = ctx.inline_cache_of(builder, KEYED_CACHE_CELLS) else {
        return set(builder, ctx, flow, object, key, value);
    };
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::SET_NULL,
        raise::SET_UNDEFINED,
    )?;
    let probe = builder.create_block();
    let check_key = builder.create_block();
    let fast = builder.create_block();
    let slow = builder.create_block();
    let join = builder.create_block();
    builder.append_block_param(join, types::F64);

    let is_object = value::is_object(builder, object);
    builder.ins().brif(is_object, probe, &[], slow, &[]);

    builder.switch_to_block(probe);
    let pointer = value::payload(builder, object);
    let shape = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SHAPE_OFFSET,
    );
    let entry = keyed_entry(builder, key, cache);
    let cached_shape = builder.ins().load(types::I64, MemFlags::new(), entry, 0);
    let same_shape = builder.ins().icmp(IntCC::Equal, shape, cached_shape);
    builder.ins().brif(same_shape, check_key, &[], slow, &[]);

    builder.switch_to_block(check_key);
    let cached_key = builder.ins().load(types::I64, MemFlags::new(), entry, 16);
    let wanted = builder.ins().bitcast(types::I64, MemFlags::new(), key);
    let same_key = builder.ins().icmp(IntCC::Equal, cached_key, wanted);
    builder.ins().brif(same_key, fast, &[], slow, &[]);

    builder.switch_to_block(fast);
    let slots = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SLOTS_OFFSET,
    );
    let index = builder.ins().load(types::I64, MemFlags::new(), entry, 8);
    let offset = builder.ins().imul_imm(index, 8);
    let address = builder.ins().iadd(slots, offset);
    builder.ins().store(MemFlags::new(), value, address, 0);
    builder.ins().jump(join, &[BlockArg::Value(value)]);

    builder.switch_to_block(slow);
    let call = builder
        .ins()
        .call(ops.set_keyed, &[object, key, value, cache]);
    let result = builder.inst_results(call)[0];
    emit_exception_check(builder, ctx, flow)?;
    builder.ins().jump(join, &[BlockArg::Value(result)]);

    builder.switch_to_block(join);
    Ok(builder.block_params(join)[0])
}

/// Writes `object.name = value`, where `name` is known at compile time.
pub(super) fn set_named<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    name: &str,
    value: Value,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let Some((cache, ways)) = ctx.named_inline_cache(builder) else {
        let key = static_key(builder, ctx, name)?;
        return set(builder, ctx, flow, object, key, value);
    };
    check_receiver(
        builder,
        ctx,
        flow,
        object,
        raise::SET_NULL,
        raise::SET_UNDEFINED,
    )?;
    let probe = builder.create_block();
    let fast = builder.create_block();
    let slow = builder.create_block();
    let join = builder.create_block();
    builder.append_block_param(join, types::F64);

    let is_object = value::is_object(builder, object);
    builder.ins().brif(is_object, probe, &[], slow, &[]);

    builder.switch_to_block(probe);
    let pointer = value::payload(builder, object);
    let shape = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SHAPE_OFFSET,
    );
    emit_shape_probe(builder, shape, cache, ways, fast, slow);

    builder.switch_to_block(fast);
    let entry = builder.block_params(fast)[0];
    let entry = builder.ins().iadd(cache, entry);
    let slots = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SLOTS_OFFSET,
    );
    let index = builder.ins().load(types::I64, MemFlags::new(), entry, 8);
    let offset = builder.ins().imul_imm(index, 8);
    let address = builder.ins().iadd(slots, offset);
    builder.ins().store(MemFlags::new(), value, address, 0);
    builder.ins().jump(join, &[BlockArg::Value(value)]);

    builder.switch_to_block(slow);
    let key = static_key(builder, ctx, name)?;
    let ways = builder.ins().iconst(types::I64, ways as i64);
    let call = builder
        .ins()
        .call(ops.set_cached, &[object, key, value, cache, ways]);
    let result = builder.inst_results(call)[0];
    emit_exception_check(builder, ctx, flow)?;
    builder.ins().jump(join, &[BlockArg::Value(result)]);

    builder.switch_to_block(join);
    Ok(builder.block_params(join)[0])
}

/// The key of an object-literal property: a static name where the property has
/// one, otherwise the evaluated computed key (the host applies `ToPropertyKey`).
fn literal_key<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    key: &'a PropertyKey<'a>,
) -> Result<Value, Error> {
    if let Some(name) = key.static_name() {
        return static_key(builder, ctx, &name.display().to_string());
    }
    let expression = key
        .as_expression()
        .ok_or_else(|| Error::Unsupported("unsupported property key".to_string()))?;
    compile_expr(builder, ctx, flow, expression)
}

/// Compiles `{ ... }` into a fresh object, defining the properties in source
/// order so that insertion order and evaluation order both match the spec.
pub(super) fn compile_object_literal<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    object: &'a ObjectExpression<'a>,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let mut names = Vec::with_capacity(object.properties.len());
    for property in &object.properties {
        let ObjectPropertyKind::ObjectProperty(property) = property else {
            names.clear();
            break;
        };
        // `{__proto__: p}` sets the prototype instead of defining a property,
        // and a repeated name shares one slot, so both of those (and a computed
        // key) keep the property-by-property path that implements them.
        let Some(name) = property
            .key
            .static_name()
            .filter(|_| !property.kind.is_accessor())
        else {
            names.clear();
            break;
        };
        let name = name.display().to_string();
        if name == "__proto__" || names.contains(&name) {
            names.clear();
            break;
        }
        names.push(name);
    }
    if !names.is_empty() && names.len() <= MAX_LITERAL_PROPERTIES {
        return compile_literal(builder, ctx, flow, &ops, object, &names);
    }

    let call = builder.ins().call(ops.new, &[]);
    let pointer = builder.inst_results(call)[0];
    let result = value::object(builder, pointer);

    for property in &object.properties {
        match property {
            ObjectPropertyKind::SpreadProperty(spread) => {
                let source = compile_expr(builder, ctx, flow, &spread.argument)?;
                lists::object_spread(builder, ctx, result, source)?;
            }
            ObjectPropertyKind::ObjectProperty(property) => {
                let key = literal_key(builder, ctx, flow, &property.key)?;
                if property.kind.is_accessor() {
                    let function = compile_expr(builder, ctx, flow, &property.value)?;
                    let (getter, setter) = if property.kind == PropertyKind::Get {
                        (function, value::undefined(builder))
                    } else {
                        (value::undefined(builder), function)
                    };
                    lists::define_accessor(builder, ctx, result, key, getter, setter)?;
                } else {
                    let value = compile_expr(builder, ctx, flow, &property.value)?;
                    set(builder, ctx, flow, result, key, value)?;
                }
            }
        }
    }

    Ok(result)
}

/// How many properties a literal may have and still take the one-call path; the
/// keys and values travel in two stack buffers of this many words.
const MAX_LITERAL_PROPERTIES: usize = 32;

/// Compiles a literal whose property names are all known into a single call
/// that builds the object with its final shape.
fn compile_literal<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    ops: &value::ObjectOps,
    object: &'a ObjectExpression<'a>,
    names: &[String],
) -> Result<Value, Error> {
    let words = 8 * names.len() as u32;
    let slot = |builder: &mut FunctionBuilder| {
        let index = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            words,
            3,
        ));
        builder.ins().stack_addr(types::I64, index, 0)
    };
    let keys = slot(builder);
    let values = slot(builder);

    // Static keys have no side effects, so resolving them all first is
    // observationally the same as resolving each one before its value.
    for (index, name) in names.iter().enumerate() {
        let key = static_key(builder, ctx, name)?;
        builder
            .ins()
            .store(MemFlags::new(), key, keys, (8 * index) as i32);
    }
    for (index, property) in object.properties.iter().enumerate() {
        let ObjectPropertyKind::ObjectProperty(property) = property else {
            return Err(Error::Unsupported(
                "object spread is not supported".to_string(),
            ));
        };
        let value = compile_expr(builder, ctx, flow, &property.value)?;
        builder
            .ins()
            .store(MemFlags::new(), value, values, (8 * index) as i32);
    }

    let count = builder.ins().iconst(types::I64, names.len() as i64);
    let call = builder.ins().call(ops.literal, &[count, keys, values]);
    Ok(builder.inst_results(call)[0])
}
