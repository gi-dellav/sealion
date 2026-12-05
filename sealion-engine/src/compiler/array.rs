//! Array literals for the dynamic runtime.
//!
//! An array is an ordinary [`crate::value::ObjectOps`] handle created by the
//! host, so a literal without a spread only allocates the dense range and then
//! writes the present elements through the regular property path. Elisions keep
//! their index (the slot stays `undefined` in the host vector).
//!
//! A literal with a spread has a length only known at run time, so it builds a
//! host list instead: one `push` per element, one `extend` per spread, then a
//! single call that turns the list into the array. See `super::lists`.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use cranelift_frontend::FunctionBuilder;
use oxc_ast::ast::{ArrayExpression, ArrayExpressionElement};

use super::expr::compile_expr;
use super::lists;
use super::object;
use super::{CodegenCtx, Flow};
use crate::{Error, value};

pub(super) fn compile_array_literal<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    array: &'a ArrayExpression<'a>,
) -> Result<Value, Error> {
    let ops = ctx.arrays.ok_or_else(|| {
        Error::Unsupported("array values require the dynamic runtime".to_string())
    })?;
    if array.elements.iter().any(is_spread) {
        return compile_spread_literal(builder, ctx, flow, array);
    }

    let length = builder
        .ins()
        .iconst(types::I64, array.elements.len() as i64);
    let call = builder.ins().call(ops.new, &[length]);
    let pointer = builder.inst_results(call)[0];
    let result = value::object(builder, pointer);

    for (index, element) in array.elements.iter().enumerate() {
        if element.is_elision() {
            continue;
        }
        let expression = element
            .as_expression()
            .ok_or_else(|| Error::Unsupported("array spread is not supported".to_string()))?;
        let value = compile_expr(builder, ctx, flow, expression)?;
        // A numeric key canonicalises to the same string as `"<index>"`.
        let key = builder.ins().f64const(index as f64);
        object::set(builder, ctx, flow, result, key, value)?;
    }

    Ok(result)
}

fn is_spread(element: &ArrayExpressionElement<'_>) -> bool {
    matches!(element, ArrayExpressionElement::SpreadElement(_))
}

/// `[a, ...b, c]`, in source order.
fn compile_spread_literal<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    array: &'a ArrayExpression<'a>,
) -> Result<Value, Error> {
    let handle = lists::new_list(builder, ctx)?;
    for element in &array.elements {
        match element {
            ArrayExpressionElement::SpreadElement(spread) => {
                let value = compile_expr(builder, ctx, flow, &spread.argument)?;
                lists::extend(builder, ctx, handle, value)?;
            }
            element if element.is_elision() => {
                let undefined = value::undefined(builder);
                lists::push(builder, ctx, handle, undefined)?;
            }
            element => {
                let expression = element
                    .as_expression()
                    .ok_or_else(|| Error::Unsupported("array element not supported".to_string()))?;
                let value = compile_expr(builder, ctx, flow, expression)?;
                lists::push(builder, ctx, handle, value)?;
            }
        }
    }
    lists::into_array(builder, ctx, handle)
}
