//! Destructuring.
//!
//! A binding pattern lowers to a sequence of stores: one per name it binds,
//! after reading the part of the source that name destructures. Object
//! patterns read through the ordinary property path, so a getter runs and a
//! `null` source raises the same `TypeError` a property read does; array
//! patterns read through the iterator, which is what makes `const [a] = "xy"`
//! and `const [a] = new Map(...)` behave.
//!
//! A default (`[a = 1]`) evaluates only when the value it replaces is
//! `undefined`, in source order, exactly as the specification says.

use cranelift_codegen::ir::Value;
use cranelift_frontend::FunctionBuilder;
use oxc_ast::ast::{ArrayPattern, BindingPattern, ObjectPattern, PropertyKey};

use super::expr::{compile_default, compile_expr};
use super::lists;
use super::object;
use super::support::store_var;
use super::{CodegenCtx, Flow};
use crate::Error;

/// Binds every name `pattern` names to the matching part of `source`.
pub(super) fn bind_pattern<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    pattern: &'a BindingPattern<'a>,
    source: Value,
) -> Result<(), Error> {
    match pattern {
        BindingPattern::BindingIdentifier(id) => store_var(builder, ctx, id.name.as_str(), source),
        BindingPattern::AssignmentPattern(assignment) => {
            let source = compile_default(builder, ctx, flow, source, &assignment.right)?;
            bind_pattern(builder, ctx, flow, &assignment.left, source)
        }
        BindingPattern::ObjectPattern(object) => {
            bind_object_pattern(builder, ctx, flow, object, source)
        }
        BindingPattern::ArrayPattern(array) => {
            bind_array_pattern(builder, ctx, flow, array, source)
        }
    }
}

fn bind_object_pattern<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    object: &'a ObjectPattern<'a>,
    source: Value,
) -> Result<(), Error> {
    let mut excluded = Vec::with_capacity(object.properties.len());
    for property in &object.properties {
        let key = match &property.key {
            PropertyKey::StaticIdentifier(id) => {
                let name = id.name.as_str().to_string();
                let key = object::static_key(builder, ctx, &name)?;
                excluded.push(name);
                key
            }
            key => match key.static_name() {
                Some(name) => {
                    let name = name.display().to_string();
                    let key = object::static_key(builder, ctx, &name)?;
                    excluded.push(name);
                    key
                }
                None => {
                    let expression = key.as_expression().ok_or_else(|| {
                        Error::Unsupported("unsupported destructuring key".to_string())
                    })?;
                    compile_expr(builder, ctx, flow, expression)?
                }
            },
        };
        let value = object::get(builder, ctx, flow, source, key)?;
        bind_pattern(builder, ctx, flow, &property.value, value)?;
    }
    if let Some(rest) = &object.rest {
        let value = lists::object_rest(builder, ctx, source, &excluded)?;
        bind_pattern(builder, ctx, flow, &rest.argument, value)?;
    }
    Ok(())
}

fn bind_array_pattern<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    array: &'a ArrayPattern<'a>,
    source: Value,
) -> Result<(), Error> {
    for (index, element) in array.elements.iter().enumerate() {
        let Some(element) = element else {
            continue;
        };
        let value = lists::iter_at(builder, ctx, source, index)?;
        bind_pattern(builder, ctx, flow, element, value)?;
    }
    if let Some(rest) = &array.rest {
        let value = lists::array_rest(builder, ctx, source, array.elements.len())?;
        bind_pattern(builder, ctx, flow, &rest.argument, value)?;
    }
    Ok(())
}
