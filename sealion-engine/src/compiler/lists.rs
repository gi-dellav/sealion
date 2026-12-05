//! The host protocol behind spread, rest parameters, `arguments`,
//! destructuring and accessors.
//!
//! Every operation here is one host call: a list is built by `new_list`, then a
//! `push` or `extend` per source element in source order, and finally turned
//! into an array literal or a call argument block. `jit::lists` implements the
//! other end; the AOT backend declares none of these helpers and rejects the
//! constructs with an error that names the dynamic runtime.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use cranelift_frontend::FunctionBuilder;

use super::object;
use super::support::runtime_fn;
use super::{CodegenCtx, Error};

/// An empty list, as an opaque `i64` handle.
pub(super) fn new_list(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_list_new")?;
    let call = builder.ins().call(func, &[]);
    Ok(builder.inst_results(call)[0])
}

/// Appends one value to a list.
pub(super) fn push(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    handle: Value,
    value: Value,
) -> Result<(), Error> {
    let func = runtime_fn(ctx, "sealion_list_push")?;
    builder.ins().call(func, &[handle, value]);
    Ok(())
}

/// Appends every value `value` iterates.
pub(super) fn extend(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    handle: Value,
    value: Value,
) -> Result<(), Error> {
    let func = runtime_fn(ctx, "sealion_list_extend")?;
    builder.ins().call(func, &[handle, value]);
    Ok(())
}

/// Finishes a list as a call argument block: `[count, v0, ...]`.
pub(super) fn into_block(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    handle: Value,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_list_block")?;
    let call = builder.ins().call(func, &[handle]);
    Ok(builder.inst_results(call)[0])
}

/// Finishes a list as an array.
pub(super) fn into_array(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    handle: Value,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_list_array")?;
    let call = builder.ins().call(func, &[handle]);
    Ok(builder.inst_results(call)[0])
}

/// The arguments from `start` on, as an array: a `...rest` parameter.
pub(super) fn rest_args(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    args: Value,
    start: usize,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_rest_args")?;
    let start = builder.ins().iconst(types::I64, start as i64);
    let call = builder.ins().call(func, &[args, start]);
    Ok(builder.inst_results(call)[0])
}

/// The `arguments` object of the call whose argument block is `args`.
pub(super) fn arguments_object(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    args: Value,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_arguments")?;
    let call = builder.ins().call(func, &[args]);
    Ok(builder.inst_results(call)[0])
}

/// The `index`-th value an iterable produces, or `undefined` past the end.
pub(super) fn iter_at(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    source: Value,
    index: usize,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_iter_at")?;
    let index = builder.ins().f64const(index as f64);
    let call = builder.ins().call(func, &[source, index]);
    Ok(builder.inst_results(call)[0])
}

/// Every value from `start` on, as an array: an array destructuring rest.
pub(super) fn array_rest(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    source: Value,
    start: usize,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_array_rest")?;
    let start = builder.ins().f64const(start as f64);
    let call = builder.ins().call(func, &[source, start]);
    Ok(builder.inst_results(call)[0])
}

/// `{ ...source }`.
pub(super) fn object_spread(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    target: Value,
    source: Value,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_object_spread")?;
    let call = builder.ins().call(func, &[target, source]);
    Ok(builder.inst_results(call)[0])
}

/// `{ a, ...rest }`: the own enumerable properties of `source` whose name is
/// not in `excluded`.
pub(super) fn object_rest(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    source: Value,
    excluded: &[String],
) -> Result<Value, Error> {
    let handle = new_list(builder, ctx)?;
    for name in excluded {
        let key = object::static_key(builder, ctx, name)?;
        push(builder, ctx, handle, key)?;
    }
    let keys = into_array(builder, ctx, handle)?;
    let func = runtime_fn(ctx, "sealion_object_rest")?;
    let call = builder.ins().call(func, &[source, keys]);
    Ok(builder.inst_results(call)[0])
}

/// Defines the accessor `key` of `target`; `undefined` leaves one side alone.
pub(super) fn define_accessor(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    target: Value,
    key: Value,
    getter: Value,
    setter: Value,
) -> Result<Value, Error> {
    let func = runtime_fn(ctx, "sealion_object_define_accessor")?;
    let call = builder.ins().call(func, &[target, key, getter, setter]);
    Ok(builder.inst_results(call)[0])
}
