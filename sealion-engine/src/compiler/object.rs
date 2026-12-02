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

use cranelift_codegen::ir::{
    BlockArg, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value, types,
};
use cranelift_frontend::FunctionBuilder;
use oxc_ast::ast::{ObjectExpression, ObjectPropertyKind, PropertyKey};

use super::expr::{compile_expr, compile_string_data};
use super::{CodegenCtx, Flow};
use crate::{Error, value};

fn ops(ctx: &CodegenCtx<'_>) -> Result<value::ObjectOps, Error> {
    ctx.objects
        .ok_or_else(|| Error::Unsupported("object values require the dynamic runtime".to_string()))
}

/// Reads `object[key]`.
pub(super) fn get(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    object: Value,
    key: Value,
) -> Result<Value, Error> {
    let call = builder.ins().call(ops(ctx)?.get, &[object, key]);
    Ok(builder.inst_results(call)[0])
}

/// Writes `object[key] = value` and yields `value`.
pub(super) fn set(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    object: Value,
    key: Value,
    value: Value,
) -> Result<Value, Error> {
    let call = builder.ins().call(ops(ctx)?.set, &[object, key, value]);
    Ok(builder.inst_results(call)[0])
}

/// `key in object`.
pub(super) fn has(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    object: Value,
    key: Value,
) -> Result<Value, Error> {
    let call = builder.ins().call(ops(ctx)?.has, &[object, key]);
    Ok(builder.inst_results(call)[0])
}

/// `delete object[key]`.
pub(super) fn delete(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    object: Value,
    key: Value,
) -> Result<Value, Error> {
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

/// Reads `object.name`, where `name` is known at compile time.
///
/// The fast path is a tag check, a shape comparison and two loads; a miss
/// calls the host helper with the site's inline cache.
pub(super) fn get_named(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    object: Value,
    name: &str,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let Some(cache) = ctx.inline_cache(builder) else {
        let key = static_key(builder, ctx, name)?;
        return get(builder, ctx, object, key);
    };
    let probe = builder.create_block();
    let fast = builder.create_block();
    let slow = builder.create_block();
    let join = builder.create_block();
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
        builder.ins().brif(is_object, probe, &[], slow, &[]);
    } else {
        let is_object = value::is_object(builder, object);
        builder.ins().brif(is_object, probe, &[], slow, &[]);
    }

    builder.switch_to_block(probe);
    let pointer = value::payload(builder, object);
    let shape = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SHAPE_OFFSET,
    );
    let cached = builder.ins().load(types::I64, MemFlags::new(), cache, 0);
    let hit = builder.ins().icmp(
        cranelift_codegen::ir::condcodes::IntCC::Equal,
        shape,
        cached,
    );
    builder.ins().brif(hit, fast, &[], slow, &[]);

    builder.switch_to_block(fast);
    let slots = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SLOTS_OFFSET,
    );
    let index = builder.ins().load(types::I64, MemFlags::new(), cache, 8);
    let offset = builder.ins().imul_imm(index, 8);
    let address = builder.ins().iadd(slots, offset);
    let found = builder.ins().load(types::F64, MemFlags::new(), address, 0);
    builder.ins().jump(join, &[BlockArg::Value(found)]);

    builder.switch_to_block(slow);
    let key = static_key(builder, ctx, name)?;
    let call = builder.ins().call(ops.get_cached, &[object, key, cache]);
    let value = builder.inst_results(call)[0];
    builder.ins().jump(join, &[BlockArg::Value(value)]);

    builder.switch_to_block(join);
    Ok(builder.block_params(join)[0])
}

/// Writes `object.name = value`, where `name` is known at compile time.
pub(super) fn set_named(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    object: Value,
    name: &str,
    value: Value,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let Some(cache) = ctx.inline_cache(builder) else {
        let key = static_key(builder, ctx, name)?;
        return set(builder, ctx, object, key, value);
    };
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
    let cached = builder.ins().load(types::I64, MemFlags::new(), cache, 0);
    let hit = builder.ins().icmp(
        cranelift_codegen::ir::condcodes::IntCC::Equal,
        shape,
        cached,
    );
    builder.ins().brif(hit, fast, &[], slow, &[]);

    builder.switch_to_block(fast);
    let slots = builder.ins().load(
        types::I64,
        MemFlags::new(),
        pointer,
        value::OBJECT_SLOTS_OFFSET,
    );
    let index = builder.ins().load(types::I64, MemFlags::new(), cache, 8);
    let offset = builder.ins().imul_imm(index, 8);
    let address = builder.ins().iadd(slots, offset);
    builder.ins().store(MemFlags::new(), value, address, 0);
    builder.ins().jump(join, &[BlockArg::Value(value)]);

    builder.switch_to_block(slow);
    let key = static_key(builder, ctx, name)?;
    let call = builder
        .ins()
        .call(ops.set_cached, &[object, key, value, cache]);
    let result = builder.inst_results(call)[0];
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
        let ObjectPropertyKind::ObjectProperty(property) = property else {
            return Err(Error::Unsupported(
                "object spread is not supported".to_string(),
            ));
        };
        if property.kind.is_accessor() {
            return Err(Error::Unsupported(
                "getters and setters are not supported".to_string(),
            ));
        }
        let key = literal_key(builder, ctx, flow, &property.key)?;
        let value = compile_expr(builder, ctx, flow, &property.value)?;
        set(builder, ctx, result, key, value)?;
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
