use cranelift_codegen::ir::{
    BlockArg, InstBuilder, Value, condcodes::FloatCC, condcodes::IntCC, types,
};
use cranelift_frontend::FunctionBuilder;
use oxc_ast::ast::{
    AssignmentExpression, AssignmentOperator, AssignmentTarget, BinaryExpression, BinaryOperator,
    ConditionalExpression, Expression, LogicalOperator, NewExpression, SimpleAssignmentTarget,
    UnaryExpression, UnaryOperator, UpdateExpression, UpdateOperator,
};

use super::array::compile_array_literal;
use super::call::{
    BuiltinCallee, compile_builtin_call, compile_call, compile_call_value, compile_closure,
    compile_computed_access, compile_error_constructor, compile_namespace_value,
    compile_property_access, is_free_global,
};
use super::chain::compile_chain;
use super::class::compile_class;
use super::numeric::{
    binding_int_kind, binding_is_number, expr_int_kind, expr_is_number, number_literal,
    number_value,
};
use super::object::{self, compile_object_literal};
use super::stmt::compile_condition;
use super::support::{
    call_fmod, call_pow, check_tdz, load_place, load_var, place, store_place, store_var,
};
use super::{CodegenCtx, Flow};
use crate::{
    Error,
    plan::{is_const, needs_tdz_check, node_key, resolve_binding},
    value::{self, IntKind},
};

/// Evaluates a parameter initializer only when the argument is `undefined`.
pub(super) fn compile_default<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    arg: Value,
    init: &'a Expression<'a>,
) -> Result<Value, Error> {
    let missing = value::is_undefined(builder, arg);
    let result_var = builder.declare_var(types::F64);
    let init_block = builder.create_block();
    let join_block = builder.create_block();

    builder.def_var(result_var, arg);
    builder
        .ins()
        .brif(missing, init_block, &[], join_block, &[]);

    builder.switch_to_block(init_block);
    let default = compile_expr(builder, ctx, flow, init)?;
    builder.def_var(result_var, default);
    builder.ins().jump(join_block, &[]);

    builder.switch_to_block(join_block);
    Ok(builder.use_var(result_var))
}

pub(super) fn compile_string_data(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    text: &str,
) -> Result<Value, Error> {
    let ops = ctx.strings.as_ref().ok_or_else(|| {
        Error::Unsupported("string values require the dynamic runtime".to_string())
    })?;
    let (pointer, len, slot) = *ctx
        .string_literals
        .get(text)
        .ok_or_else(|| Error::Codegen("missing string literal data".to_string()))?;
    let len = builder.ins().iconst(types::I64, len);
    // The helper returns the literal's interned value, or interns it once and
    // records it in the site's cache slot, so a literal in a loop is not
    // re-interpreted on every evaluation.
    let call = builder.ins().call(ops.key, &[slot, pointer, len]);
    Ok(builder.inst_results(call)[0])
}

fn compile_template<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    template: &'a oxc_ast::ast::TemplateLiteral<'a>,
) -> Result<Value, Error> {
    if template.expressions.is_empty() {
        let text = template.quasis[0]
            .value
            .cooked
            .as_ref()
            .map(|value| value.display().to_string())
            .unwrap_or_default();
        return compile_string_data(builder, ctx, &text);
    }

    let first = template.quasis[0]
        .value
        .cooked
        .as_ref()
        .map(|value| value.display().to_string())
        .unwrap_or_default();
    let mut result = compile_string_data(builder, ctx, &first)?;
    for (index, expression) in template.expressions.iter().enumerate() {
        let expression = compile_expr(builder, ctx, flow, expression)?;
        let expression =
            value::to_string(builder, expression, ctx.strings.as_ref()).ok_or_else(|| {
                Error::Unsupported("template literals require the dynamic runtime".to_string())
            })?;
        result =
            value::add(builder, result, expression, ctx.strings.as_ref()).ok_or_else(|| {
                Error::Unsupported("template literals require the dynamic runtime".to_string())
            })?;
        let quasi = template
            .quasis
            .get(index + 1)
            .and_then(|quasi| quasi.value.cooked.as_ref())
            .map(|value| value.display().to_string())
            .unwrap_or_default();
        if !quasi.is_empty() {
            let quasi = compile_string_data(builder, ctx, &quasi)?;
            result = value::add(builder, result, quasi, ctx.strings.as_ref()).ok_or_else(|| {
                Error::Unsupported("template literals require the dynamic runtime".to_string())
            })?;
        }
    }
    Ok(result)
}

pub(super) fn compile_expr<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    expr: &'a Expression<'a>,
) -> Result<Value, Error> {
    match expr {
        Expression::NumericLiteral(lit) => Ok(builder.ins().f64const(lit.value)),
        Expression::BooleanLiteral(lit) => Ok(value::boolean(builder, lit.value)),
        Expression::NullLiteral(_) => Ok(value::null(builder)),
        Expression::StringLiteral(lit) => {
            let text = lit.value.display().to_string();
            compile_string_data(builder, ctx, &text)
        }
        Expression::TemplateLiteral(template) => compile_template(builder, ctx, flow, template),
        Expression::BigIntLiteral(_) | Expression::RegExpLiteral(_) => Err(Error::Unsupported(
            "this literal is not supported".to_string(),
        )),
        Expression::ThisExpression(_) => load_var(builder, ctx, "this"),
        Expression::Identifier(id) => {
            let name = id.name.as_str();
            // An imported binding has no value of its own: every load reads the
            // name out of the namespace its declaration imported, which is what
            // makes the binding live.
            if let Some(import) = ctx.program.import_binding(ctx.scope, name) {
                let namespace = load_var(builder, ctx, import.namespace)?;
                return super::esm::namespace_read(builder, ctx, namespace, import.name);
            }
            if is_free_global(ctx, name) {
                if ctx.builtins.is_undefined(name) {
                    return Ok(value::undefined(builder));
                }
                if let Some(constant) = ctx.builtins.global_constant(name) {
                    return Ok(builder.ins().f64const(constant));
                }
                if let Some(namespace) = ctx.builtins.namespace(name)
                    && matches!(
                        namespace,
                        crate::builtins::Namespace::Math
                            | crate::builtins::Namespace::String
                            | crate::builtins::Namespace::Date
                    )
                {
                    return compile_namespace_value(builder, ctx, namespace)?.ok_or_else(|| {
                        Error::Unsupported(format!("{name} requires the dynamic runtime"))
                    });
                }
                if ctx.builtins.error_kind(name).is_some() {
                    return compile_error_constructor(builder, ctx, name)?.ok_or_else(|| {
                        Error::Unsupported(format!("{name} requires the dynamic runtime"))
                    });
                }
            }
            load_var(builder, ctx, name)
        }
        Expression::ParenthesizedExpression(paren) => {
            compile_expr(builder, ctx, flow, &paren.expression)
        }
        Expression::BinaryExpression(binary) => compile_binary(builder, ctx, flow, binary),
        Expression::LogicalExpression(logical) => {
            let lhs = compile_expr(builder, ctx, flow, &logical.left)?;
            compile_logical(builder, ctx, flow, lhs, &logical.right, logical.operator)
        }
        Expression::ConditionalExpression(conditional) => {
            compile_conditional(builder, ctx, flow, conditional)
        }
        Expression::UnaryExpression(unary) => compile_unary(builder, ctx, flow, unary),
        Expression::AssignmentExpression(assign) => compile_assign(builder, ctx, flow, assign),
        Expression::UpdateExpression(update) => compile_update(builder, ctx, flow, update),
        Expression::SequenceExpression(sequence) => {
            let mut result = value::undefined(builder);
            for expr in &sequence.expressions {
                result = compile_expr(builder, ctx, flow, expr)?;
            }
            Ok(result)
        }
        Expression::CallExpression(call) => compile_call(builder, ctx, flow, call),
        Expression::FunctionExpression(func) => compile_closure(builder, ctx, node_key(&**func)),
        Expression::ArrowFunctionExpression(arrow) => {
            compile_closure(builder, ctx, node_key(&**arrow))
        }
        Expression::ChainExpression(chain) => compile_chain(builder, ctx, flow, chain),
        Expression::StaticMemberExpression(access) => {
            compile_property_access(builder, ctx, flow, access)
        }
        Expression::ComputedMemberExpression(member) => {
            compile_computed_access(builder, ctx, flow, member)
        }
        Expression::ObjectExpression(object) => compile_object_literal(builder, ctx, flow, object),
        Expression::ArrayExpression(array) => compile_array_literal(builder, ctx, flow, array),
        Expression::NewExpression(new) => compile_new(builder, ctx, flow, new),
        Expression::ClassExpression(class) => compile_class(builder, ctx, flow, node_key(&**class)),
        Expression::Super(_) => Err(Error::Unsupported(
            "`super` is only valid as a call or a member access".to_string(),
        )),
        Expression::NewTarget(_) | Expression::ImportMeta(_) => Err(Error::Unsupported(
            "`new.target` and `import.meta` are not supported".to_string(),
        )),
        other => Err(Error::Unsupported(format!(
            "expression not supported: {other:?}"
        ))),
    }
}

/// Only `new Array(...)`, `new Map()` and `new Date(...)` are supported: the
/// remaining constructors of the engine have no first-class identity, so every
/// other `new` is rejected.
fn compile_new<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    new: &'a NewExpression<'a>,
) -> Result<Value, Error> {
    if let Expression::Identifier(id) = &new.callee
        && is_free_global(ctx, id.name.as_str())
    {
        match ctx.builtins.global_function(id.name.as_str()) {
            Some(name @ ("Array" | "Map")) => {
                return compile_builtin_call(
                    builder,
                    ctx,
                    flow,
                    BuiltinCallee::Global(name),
                    new.arguments.as_slice(),
                    false,
                );
            }
            Some("Date") => {
                return compile_builtin_call(
                    builder,
                    ctx,
                    flow,
                    BuiltinCallee::Global("Date"),
                    new.arguments.as_slice(),
                    true,
                );
            }
            _ => {}
        }
    }
    // Everything else is a user-defined constructor: allocate the receiver from
    // `callee.prototype`, call the function with it as `this`, and keep the
    // result only when the constructor returned an object of its own.
    let ops = ctx.objects.ok_or_else(|| {
        Error::Unsupported(
            "`new` with a user-defined constructor requires the dynamic runtime".to_string(),
        )
    })?;
    let callee = compile_expr(builder, ctx, flow, &new.callee)?;

    let construct = builder.create_block();
    let raise = builder.create_block();
    let callable = value::is_function(builder, callee);
    builder.ins().brif(callable, construct, &[], raise, &[]);
    builder.switch_to_block(raise);
    super::flow::raise_error(
        builder,
        ctx,
        flow,
        "TypeError",
        crate::builtins::raise::NOT_A_CONSTRUCTOR,
    )?;

    builder.switch_to_block(construct);
    let prototype_key = object::static_key(builder, ctx, "prototype")?;
    let prototype = object::get(builder, ctx, flow, callee, prototype_key)?;
    let call = builder.ins().call(ops.new_instance, &[prototype]);
    let pointer = builder.inst_results(call)[0];
    let instance = value::object(builder, pointer);

    let result = compile_call_value(builder, ctx, flow, callee, instance, &new.arguments)?;
    let returned_object = value::is_object_like(builder, result);
    Ok(builder.ins().select(returned_object, result, instance))
}

pub(super) fn compile_binary<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    binary: &'a BinaryExpression<'a>,
) -> Result<Value, Error> {
    let lhs = compile_expr(builder, ctx, flow, &binary.left)?;
    let rhs = compile_expr(builder, ctx, flow, &binary.right)?;
    let op = binary.operator;
    if op == BinaryOperator::In {
        return object::has(builder, ctx, flow, rhs, lhs);
    }
    if op == BinaryOperator::Instanceof {
        let ops = ctx.objects.ok_or_else(|| {
            Error::Unsupported("`instanceof` requires the dynamic runtime".to_string())
        })?;
        let call = builder.ins().call(ops.instance_of, &[lhs, rhs]);
        return Ok(builder.inst_results(call)[0]);
    }
    if op.is_arithmetic() {
        compile_arithmetic(
            builder,
            ctx,
            op,
            lhs,
            rhs,
            Operands::new(
                expr_is_number(ctx, &binary.left),
                expr_is_number(ctx, &binary.right),
                number_literal(&binary.right),
            ),
        )
    } else if op.is_bitwise() {
        Ok(compile_bitwise(
            builder,
            ctx,
            op,
            lhs,
            rhs,
            IntOperand::of(ctx, &binary.left),
            IntOperand::of(ctx, &binary.right),
        ))
    } else if op.is_equality() || op.is_compare() {
        compile_relational(
            builder,
            ctx,
            op,
            lhs,
            rhs,
            expr_is_number(ctx, &binary.left),
            expr_is_number(ctx, &binary.right),
        )
    } else {
        Err(Error::Unsupported(format!(
            "binary operator not supported: {op:?}"
        )))
    }
}

/// Compiles `cond ? if_true : if_false`, evaluating exactly one branch.
pub(super) fn compile_conditional<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    conditional: &'a ConditionalExpression<'a>,
) -> Result<Value, Error> {
    let cond = compile_condition(builder, ctx, flow, &conditional.test)?;

    let result_var = builder.declare_var(types::F64);
    let true_block = builder.create_block();
    let false_block = builder.create_block();
    let join_block = builder.create_block();
    builder.ins().brif(cond, true_block, &[], false_block, &[]);

    builder.switch_to_block(true_block);
    let if_true = compile_expr(builder, ctx, flow, &conditional.consequent)?;
    builder.def_var(result_var, if_true);
    builder.ins().jump(join_block, &[]);

    builder.switch_to_block(false_block);
    let if_false = compile_expr(builder, ctx, flow, &conditional.alternate)?;
    builder.def_var(result_var, if_false);
    builder.ins().jump(join_block, &[]);

    builder.switch_to_block(join_block);
    Ok(builder.use_var(result_var))
}

/// The short-circuiting operators: `&&`, `||` and `??`.
pub(super) fn compile_logical<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    lhs: Value,
    rhs_expr: &'a Expression<'a>,
    op: LogicalOperator,
) -> Result<Value, Error> {
    let (cond, rhs_when_true) = match op {
        LogicalOperator::And => (value::truthy(builder, lhs, ctx.strings.as_ref()), true),
        LogicalOperator::Or => (value::truthy(builder, lhs, ctx.strings.as_ref()), false),
        LogicalOperator::Coalesce => (value::is_nullish(builder, lhs), true),
    };

    let result_var = builder.declare_var(types::F64);
    let rhs_block = builder.create_block();
    let join_block = builder.create_block();

    builder.def_var(result_var, lhs);
    if rhs_when_true {
        builder.ins().brif(cond, rhs_block, &[], join_block, &[]);
    } else {
        builder.ins().brif(cond, join_block, &[], rhs_block, &[]);
    }

    builder.switch_to_block(rhs_block);
    let rhs = compile_expr(builder, ctx, flow, rhs_expr)?;
    builder.def_var(result_var, rhs);
    builder.ins().jump(join_block, &[]);

    builder.switch_to_block(join_block);
    Ok(builder.use_var(result_var))
}

/// What the compiler already knows about the operands of an arithmetic or
/// bitwise operator, so that `ToNumber` and the constant folds can be skipped.
#[derive(Clone, Copy)]
pub(super) struct Operands {
    pub lhs_numeric: bool,
    pub rhs_numeric: bool,
    /// The right-hand operand is a number literal, so its `ToInt32` and its
    /// value are known at compile time.
    pub rhs_literal: Option<f64>,
}

impl Operands {
    fn new(lhs_numeric: bool, rhs_numeric: bool, rhs_literal: Option<f64>) -> Self {
        Self {
            lhs_numeric,
            rhs_numeric,
            rhs_literal,
        }
    }
}

pub(super) fn compile_arithmetic(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    op: BinaryOperator,
    lhs: Value,
    rhs: Value,
    operands: Operands,
) -> Result<Value, Error> {
    let Operands {
        lhs_numeric,
        rhs_numeric,
        rhs_literal,
    } = operands;
    if op == BinaryOperator::Addition
        && !(lhs_numeric && rhs_numeric)
        && let Some(value) = value::add(builder, lhs, rhs, ctx.strings.as_ref())
    {
        return Ok(value);
    }
    let lhs = number_value(builder, lhs, lhs_numeric, ctx.strings.as_ref());
    let rhs = number_value(builder, rhs, rhs_numeric, ctx.strings.as_ref());
    let value = match op {
        BinaryOperator::Addition => builder.ins().fadd(lhs, rhs),
        BinaryOperator::Subtraction => builder.ins().fsub(lhs, rhs),
        BinaryOperator::Multiplication => builder.ins().fmul(lhs, rhs),
        BinaryOperator::Division => builder.ins().fdiv(lhs, rhs),
        BinaryOperator::Remainder => compile_remainder(builder, ctx, lhs, rhs, rhs_literal),
        BinaryOperator::Exponential => call_pow(builder, ctx.pow_ref, lhs, rhs),
        other => {
            return Err(Error::Unsupported(format!(
                "arithmetic operator not supported: {other:?}"
            )));
        }
    };
    Ok(value)
}

/// `lhs % rhs`, without a libm call when the divisor is a small integer.
///
/// For an integral divisor `c` in `1..=2**21` and a dividend below `2**53` the
/// quotient is exact enough that IEEE division and truncation give exactly the
/// integer `fmod` would return: the rounded quotient is off by at most
/// `q * 2**-53 = |lhs| / c * 2**-53`, which is under the `1/c` distance to the
/// next integer, and `trunc(q) * c` is an integer below `2**53`, so the product
/// and the difference are both exact. One `fdiv`/`trunc`/`fmul`/`fsub` then
/// replaces a call. `fabs(lhs) < 2**53` is false for `NaN` and infinities, which
/// keeps `fmod`'s answers for those, and the sign of the result still follows
/// the dividend.
fn compile_remainder(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    lhs: Value,
    rhs: Value,
    divisor: Option<f64>,
) -> Value {
    let Some(divisor) = divisor
        .filter(|divisor| *divisor >= 1.0 && *divisor <= 2_097_152.0 && divisor.fract() == 0.0)
    else {
        return call_fmod(builder, ctx.fmod_ref, lhs, rhs);
    };
    let limit = builder.ins().f64const(9_007_199_254_740_992.0);
    let magnitude = builder.ins().fabs(lhs);
    let small = builder.ins().fcmp(FloatCC::LessThan, magnitude, limit);

    let quick = builder.create_block();
    let slow = builder.create_block();
    let join = builder.create_block();
    builder.append_block_param(join, types::F64);
    builder.ins().brif(small, quick, &[], slow, &[]);

    builder.switch_to_block(quick);
    let divisor = builder.ins().f64const(divisor);
    let quotient = builder.ins().fdiv(lhs, divisor);
    let whole = builder.ins().trunc(quotient);
    let product = builder.ins().fmul(whole, divisor);
    let remainder = builder.ins().fsub(lhs, product);
    // `-0 - -0` is `+0`, but `%` keeps the sign of the dividend, so a zero
    // remainder is rebuilt as `lhs * 0`, which is `-0` for a negative dividend.
    let zero = builder.ins().f64const(0.0);
    let is_zero = builder.ins().fcmp(FloatCC::Equal, remainder, zero);
    let signed_zero = builder.ins().fmul(lhs, zero);
    let remainder = builder.ins().select(is_zero, signed_zero, remainder);
    builder.ins().jump(join, &[BlockArg::Value(remainder)]);

    builder.switch_to_block(slow);
    let remainder = call_fmod(builder, ctx.fmod_ref, lhs, rhs);
    builder.ins().jump(join, &[BlockArg::Value(remainder)]);

    builder.switch_to_block(join);
    builder.block_params(join)[0]
}

/// What the compiler already knows about one operand of a bitwise operator.
#[derive(Clone, Copy)]
pub(super) struct IntOperand {
    /// The number the source wrote as a literal, if it wrote one.
    pub literal: Option<f64>,
    /// The operand is already a number, so `ToNumber` is a no-op.
    pub numeric: bool,
    /// The operand is an integral number in a known range, so `ToInt32` is one
    /// conversion instruction.
    pub kind: Option<IntKind>,
}

impl IntOperand {
    /// An operand the compiler knows nothing about.
    pub(super) fn unknown() -> Self {
        Self {
            literal: None,
            numeric: false,
            kind: None,
        }
    }

    /// The operand `expr`, with everything the numeric analysis knows of it.
    pub(super) fn of(ctx: &CodegenCtx<'_>, expr: &Expression<'_>) -> Self {
        let literal = number_literal(expr);
        Self {
            literal,
            numeric: literal.is_some() || expr_is_number(ctx, expr),
            kind: expr_int_kind(ctx, expr),
        }
    }

}

/// The 32-bit view of `operand`, folded to a constant when the source wrote a
/// literal. `13` in `x << 13` is the common case, and `ToInt32` of a known
/// number needs no `ToNumber` at all.
fn int32_operand(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    operand: Value,
    spec: IntOperand,
) -> Value {
    if let Some(number) = spec.literal {
        return builder
            .ins()
            .iconst(types::I32, value::to_int32_const(number));
    }
    if let Some(kind) = spec.kind {
        return value::to_int32_of(builder, operand, kind);
    }
    if spec.numeric {
        return value::to_int32_number(builder, ctx.fmod_ref, operand);
    }
    value::to_int32(builder, ctx.fmod_ref, operand, ctx.strings.as_ref())
}

/// Bitwise operators work on `ToInt32`/`ToUint32` views of the operands.
pub(super) fn compile_bitwise(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    op: BinaryOperator,
    lhs: Value,
    rhs: Value,
    lhs_spec: IntOperand,
    rhs_spec: IntOperand,
) -> Value {
    let lhs = int32_operand(builder, ctx, lhs, lhs_spec);
    let rhs = int32_operand(builder, ctx, rhs, rhs_spec);

    // The shift count is `ToUint32(rhs) & 31`, so a literal count folds to the
    // handful of bits the shift actually uses.
    let shift = match rhs_spec.literal {
        Some(number) => builder
            .ins()
            .iconst(types::I32, value::to_int32_const(number) & 31),
        None => builder.ins().band_imm(rhs, 31),
    };

    let result = match op {
        BinaryOperator::BitwiseAnd => builder.ins().band(lhs, rhs),
        BinaryOperator::BitwiseOR => builder.ins().bor(lhs, rhs),
        BinaryOperator::BitwiseXOR => builder.ins().bxor(lhs, rhs),
        BinaryOperator::ShiftLeft => builder.ins().ishl(lhs, shift),
        BinaryOperator::ShiftRight => builder.ins().sshr(lhs, shift),
        BinaryOperator::ShiftRightZeroFill => {
            let shifted = builder.ins().ushr(lhs, shift);
            return value::from_uint32(builder, shifted);
        }
        _ => unreachable!(),
    };
    value::from_int32(builder, result)
}

pub(super) fn compile_compare(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    op: BinaryOperator,
    lhs: Value,
    rhs: Value,
    lhs_numeric: bool,
    rhs_numeric: bool,
) -> Result<Value, Error> {
    if !(lhs_numeric && rhs_numeric)
        && let Some(ordering) = value::compare(builder, lhs, rhs, ctx.strings.as_ref())
    {
        let unordered = builder
            .ins()
            .icmp_imm(IntCC::Equal, ordering, i64::from(i32::MIN));
        let cc = match op {
            BinaryOperator::GreaterThan => IntCC::SignedGreaterThan,
            BinaryOperator::GreaterEqualThan => IntCC::SignedGreaterThanOrEqual,
            BinaryOperator::LessThan => IntCC::SignedLessThan,
            BinaryOperator::LessEqualThan => IntCC::SignedLessThanOrEqual,
            _ => unreachable!(),
        };
        let cond = builder.ins().icmp_imm(cc, ordering, 0);
        let ordered = builder.ins().icmp_imm(IntCC::Equal, unordered, 0);
        let cond = builder.ins().band(cond, ordered);
        return Ok(value::from_bool(builder, cond));
    }

    let lhs = number_value(builder, lhs, lhs_numeric, ctx.strings.as_ref());
    let rhs = number_value(builder, rhs, rhs_numeric, ctx.strings.as_ref());
    let cc = match op {
        BinaryOperator::GreaterThan => FloatCC::GreaterThan,
        BinaryOperator::GreaterEqualThan => FloatCC::GreaterThanOrEqual,
        BinaryOperator::LessThan => FloatCC::LessThan,
        BinaryOperator::LessEqualThan => FloatCC::LessThanOrEqual,
        _ => unreachable!(),
    };
    let cmp = builder.ins().fcmp(cc, lhs, rhs);
    Ok(value::from_bool(builder, cmp))
}

/// Compiles a comparison or equality as an untagged condition. Numeric
/// operands use a direct `fcmp`, avoiding the tagged-boolean round trip that
/// compiling the expression and then calling `truthy` would perform.
pub(super) fn compile_condition_compare<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    binary: &'a BinaryExpression<'a>,
) -> Result<Value, Error> {
    let lhs = compile_expr(builder, ctx, flow, &binary.left)?;
    let rhs = compile_expr(builder, ctx, flow, &binary.right)?;
    let lhs_numeric = expr_is_number(ctx, &binary.left);
    let rhs_numeric = expr_is_number(ctx, &binary.right);
    if lhs_numeric && rhs_numeric {
        let cond = match binary.operator {
            BinaryOperator::LessThan => builder.ins().fcmp(FloatCC::LessThan, lhs, rhs),
            BinaryOperator::LessEqualThan => builder.ins().fcmp(FloatCC::LessThanOrEqual, lhs, rhs),
            BinaryOperator::GreaterThan => builder.ins().fcmp(FloatCC::GreaterThan, lhs, rhs),
            BinaryOperator::GreaterEqualThan => {
                builder.ins().fcmp(FloatCC::GreaterThanOrEqual, lhs, rhs)
            }
            BinaryOperator::Equality | BinaryOperator::StrictEquality => {
                builder.ins().fcmp(FloatCC::Equal, lhs, rhs)
            }
            BinaryOperator::Inequality | BinaryOperator::StrictInequality => {
                let eq = builder.ins().fcmp(FloatCC::Equal, lhs, rhs);
                builder.ins().icmp_imm(IntCC::Equal, eq, 0)
            }
            _ => unreachable!("not a comparison operator"),
        };
        return Ok(cond);
    }
    let tagged = compile_relational(
        builder,
        ctx,
        binary.operator,
        lhs,
        rhs,
        lhs_numeric,
        rhs_numeric,
    )?;
    Ok(value::truthy(builder, tagged, ctx.strings.as_ref()))
}

pub(super) fn compile_relational(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    op: BinaryOperator,
    lhs: Value,
    rhs: Value,
    lhs_numeric: bool,
    rhs_numeric: bool,
) -> Result<Value, Error> {
    match op {
        BinaryOperator::Equality => Ok(value::loose_equal(builder, lhs, rhs, ctx.strings.as_ref())),
        BinaryOperator::StrictEquality => {
            Ok(value::strict_equal(builder, lhs, rhs, ctx.strings.as_ref()))
        }
        BinaryOperator::Inequality | BinaryOperator::StrictInequality => {
            let eq = if op == BinaryOperator::Inequality {
                value::loose_equal(builder, lhs, rhs, ctx.strings.as_ref())
            } else {
                value::strict_equal(builder, lhs, rhs, ctx.strings.as_ref())
            };
            let eq = value::truthy(builder, eq, ctx.strings.as_ref());
            let not = builder.ins().icmp_imm(IntCC::Equal, eq, 0);
            Ok(value::from_bool(builder, not))
        }
        BinaryOperator::GreaterThan
        | BinaryOperator::GreaterEqualThan
        | BinaryOperator::LessThan
        | BinaryOperator::LessEqualThan => {
            compile_compare(builder, ctx, op, lhs, rhs, lhs_numeric, rhs_numeric)
        }
        other => Err(Error::Unsupported(format!(
            "relational operator not supported: {other:?}"
        ))),
    }
}

pub(super) fn compile_unary<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    unary: &'a UnaryExpression<'a>,
) -> Result<Value, Error> {
    if unary.operator == UnaryOperator::Delete {
        return compile_delete(builder, ctx, flow, &unary.argument);
    }
    if unary.operator == UnaryOperator::Typeof {
        return compile_typeof(builder, ctx, flow, &unary.argument);
    }
    let target = compile_expr(builder, ctx, flow, &unary.argument)?;
    match unary.operator {
        UnaryOperator::UnaryNegation => {
            let target = number_value(
                builder,
                target,
                expr_is_number(ctx, &unary.argument),
                ctx.strings.as_ref(),
            );
            Ok(builder.ins().fneg(target))
        }
        UnaryOperator::UnaryPlus => Ok(number_value(
            builder,
            target,
            expr_is_number(ctx, &unary.argument),
            ctx.strings.as_ref(),
        )),
        UnaryOperator::LogicalNot => {
            let cond = value::truthy(builder, target, ctx.strings.as_ref());
            let not = builder.ins().icmp_imm(IntCC::Equal, cond, 0);
            Ok(value::from_bool(builder, not))
        }
        UnaryOperator::BitwiseNot => {
            let int = if !expr_is_number(ctx, &unary.argument) {
                value::to_int32(builder, ctx.fmod_ref, target, ctx.strings.as_ref())
            } else if let Some(kind) = expr_int_kind(ctx, &unary.argument) {
                value::to_int32_of(builder, target, kind)
            } else {
                value::to_int32_number(builder, ctx.fmod_ref, target)
            };
            let inverted = builder.ins().bxor_imm(int, -1);
            Ok(value::from_int32(builder, inverted))
        }
        UnaryOperator::Void => Ok(value::undefined(builder)),
        other => Err(Error::Unsupported(format!(
            "unary operator not supported: {other:?}"
        ))),
    }
}

/// The identifier `typeof` names, looking through parentheses. `typeof` of an
/// unresolvable name is the one read that must not throw.
fn typeof_identifier<'a>(expr: &'a Expression<'a>) -> Option<&'a str> {
    match expr {
        Expression::Identifier(id) => Some(id.name.as_str()),
        Expression::ParenthesizedExpression(paren) => typeof_identifier(&paren.expression),
        _ => None,
    }
}

/// `typeof x`, classified by the NaN-boxing tag. Builtin globals have no
/// runtime value, so they are answered from the compile-time tables.
fn compile_typeof<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    argument: &'a Expression<'a>,
) -> Result<Value, Error> {
    if let Some(name) = typeof_identifier(argument)
        && resolve_binding(ctx.program, ctx.scope, name).is_none()
    {
        let kind = ctx.builtins.typeof_name(name).unwrap_or("undefined");
        return compile_string_data(builder, ctx, kind);
    }

    let value = compile_expr(builder, ctx, flow, argument)?;
    let mut result = compile_string_data(builder, ctx, "object")?;
    for (condition, name) in [
        (value::is_undefined(builder, value), "undefined"),
        (value::is_boolean(builder, value), "boolean"),
        (value::is_string(builder, value), "string"),
        (value::is_function(builder, value), "function"),
        (value::not_tagged(builder, value), "number"),
    ] {
        let text = compile_string_data(builder, ctx, name)?;
        result = builder.ins().select(condition, text, result);
    }
    Ok(result)
}

pub(super) fn compile_delete<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    expr: &'a Expression<'a>,
) -> Result<Value, Error> {
    match expr {
        Expression::ParenthesizedExpression(paren) => {
            compile_delete(builder, ctx, flow, &paren.expression)
        }
        Expression::Identifier(id) => {
            let name = id.name.as_str();
            let deletable = resolve_binding(ctx.program, ctx.scope, name).is_none()
                && !ctx.builtins.is_global(name);
            Ok(value::boolean(builder, deletable))
        }
        Expression::StaticMemberExpression(access) => {
            let object = compile_expr(builder, ctx, flow, &access.object)?;
            let key = object::static_key(builder, ctx, access.property.name.as_str())?;
            object::delete(builder, ctx, flow, object, key)
        }
        Expression::ComputedMemberExpression(member) => {
            let object = compile_expr(builder, ctx, flow, &member.object)?;
            let key = compile_expr(builder, ctx, flow, &member.expression)?;
            object::delete(builder, ctx, flow, object, key)
        }
        Expression::PrivateFieldExpression(_) => Err(Error::Unsupported(
            "private members are not supported".to_string(),
        )),
        other => {
            compile_expr(builder, ctx, flow, other)?;
            Ok(value::boolean(builder, true))
        }
    }
}

/// The key of a member assignment: a name the compiler knows, which can take an
/// inline cache, or a value computed at run time.
enum MemberKey<'a> {
    Named(&'a str),
    Value(Value),
}

fn get_member<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: &MemberKey<'_>,
) -> Result<Value, Error> {
    match key {
        MemberKey::Named(name) => object::get_named(builder, ctx, flow, object, name),
        MemberKey::Value(key) => object::get_computed(builder, ctx, flow, object, *key),
    }
}

fn set_member<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &Flow<'a>,
    object: Value,
    key: &MemberKey<'_>,
    value: Value,
) -> Result<Value, Error> {
    match key {
        MemberKey::Named(name) => object::set_named(builder, ctx, flow, object, name, value),
        MemberKey::Value(key) => object::set_computed(builder, ctx, flow, object, *key, value),
    }
}

pub(super) fn compile_assign<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    assign: &'a AssignmentExpression<'a>,
) -> Result<Value, Error> {
    let (object, key) = match &assign.left {
        // `super.x = v` writes `x` on the receiver, as the specification's
        // `Set` with the receiver as `this` does.
        AssignmentTarget::StaticMemberExpression(access)
            if super::class::is_super(&access.object) =>
        {
            let object = super::support::load_var(builder, ctx, "this")?;
            (object, MemberKey::Named(access.property.name.as_str()))
        }
        AssignmentTarget::StaticMemberExpression(access) => {
            let object = compile_expr(builder, ctx, flow, &access.object)?;
            (object, MemberKey::Named(access.property.name.as_str()))
        }
        AssignmentTarget::ComputedMemberExpression(member)
            if super::class::is_super(&member.object) =>
        {
            let object = super::support::load_var(builder, ctx, "this")?;
            let key = compile_expr(builder, ctx, flow, &member.expression)?;
            (object, MemberKey::Value(key))
        }
        AssignmentTarget::ComputedMemberExpression(member) => {
            let object = compile_expr(builder, ctx, flow, &member.object)?;
            let key = compile_expr(builder, ctx, flow, &member.expression)?;
            (object, MemberKey::Value(key))
        }
        _ => return compile_variable_assign(builder, ctx, flow, assign),
    };
    compile_member_assign(builder, ctx, flow, assign, object, &key)
}

/// Assigns to `object[key]`, honouring the compound and logical forms.
fn compile_member_assign<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    assign: &'a AssignmentExpression<'a>,
    object: Value,
    key: &MemberKey<'_>,
) -> Result<Value, Error> {
    let op = assign.operator;
    if op == AssignmentOperator::Assign {
        let rhs = compile_expr(builder, ctx, flow, &assign.right)?;
        return set_member(builder, ctx, flow, object, key, rhs);
    }

    let short_circuit = match op {
        AssignmentOperator::LogicalAnd => Some((true, true)),
        AssignmentOperator::LogicalOr => Some((false, true)),
        AssignmentOperator::LogicalNullish => Some((true, false)),
        _ => None,
    };
    if let Some((rhs_when_truthy, use_truthy)) = short_circuit {
        let old = get_member(builder, ctx, flow, object, key)?;
        let cond = if use_truthy {
            value::truthy(builder, old, ctx.strings.as_ref())
        } else {
            value::is_nullish(builder, old)
        };

        let result_var = builder.declare_var(types::F64);
        let rhs_block = builder.create_block();
        let join_block = builder.create_block();
        builder.def_var(result_var, old);
        if rhs_when_truthy {
            builder.ins().brif(cond, rhs_block, &[], join_block, &[]);
        } else {
            builder.ins().brif(cond, join_block, &[], rhs_block, &[]);
        }

        builder.switch_to_block(rhs_block);
        let rhs = compile_expr(builder, ctx, flow, &assign.right)?;
        set_member(builder, ctx, flow, object, key, rhs)?;
        builder.def_var(result_var, rhs);
        builder.ins().jump(join_block, &[]);

        builder.switch_to_block(join_block);
        return Ok(builder.use_var(result_var));
    }

    // The old value is read before the right-hand side is evaluated.
    let old = get_member(builder, ctx, flow, object, key)?;
    let rhs = compile_expr(builder, ctx, flow, &assign.right)?;
    let binary = op
        .to_binary_operator()
        .ok_or_else(|| Error::Unsupported(format!("assignment operator not supported: {op:?}")))?;
    let value = if binary.is_arithmetic() {
        compile_arithmetic(
            builder,
            ctx,
            binary,
            old,
            rhs,
            Operands::new(
                false,
                expr_is_number(ctx, &assign.right),
                number_literal(&assign.right),
            ),
        )?
    } else {
        compile_bitwise(
            builder,
            ctx,
            binary,
            old,
            rhs,
            IntOperand::unknown(),
            IntOperand::of(ctx, &assign.right),
        )
    };
    set_member(builder, ctx, flow, object, key, value)
}

fn compile_variable_assign<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    assign: &'a AssignmentExpression<'a>,
) -> Result<Value, Error> {
    let name = match &assign.left {
        AssignmentTarget::AssignmentTargetIdentifier(id) => id.name.as_str(),
        _ => {
            return Err(Error::Unsupported(
                "only identifier assignment is supported".to_string(),
            ));
        }
    };
    if is_const(ctx.program, ctx.scope, name) {
        return Err(Error::Scope(
            "assignment to a constant variable".to_string(),
        ));
    }
    let place = place(builder, ctx, name)?;
    let tdz = needs_tdz_check(ctx.program, ctx.scope, name);
    let op = assign.operator;

    // The logical assignment operators only evaluate and store the right-hand
    // side when the current value calls for it.
    let short_circuit = match op {
        AssignmentOperator::LogicalAnd => Some((true, true)),
        AssignmentOperator::LogicalOr => Some((false, true)),
        AssignmentOperator::LogicalNullish => Some((true, false)),
        _ => None,
    };
    if let Some((rhs_when_truthy, use_truthy)) = short_circuit {
        let old = load_place(builder, place);
        if tdz {
            check_tdz(builder, old);
        }
        let cond = if use_truthy {
            value::truthy(builder, old, ctx.strings.as_ref())
        } else {
            value::is_nullish(builder, old)
        };

        let result_var = builder.declare_var(types::F64);
        let rhs_block = builder.create_block();
        let join_block = builder.create_block();
        builder.def_var(result_var, old);
        if rhs_when_truthy {
            builder.ins().brif(cond, rhs_block, &[], join_block, &[]);
        } else {
            builder.ins().brif(cond, join_block, &[], rhs_block, &[]);
        }

        builder.switch_to_block(rhs_block);
        let rhs = compile_expr(builder, ctx, flow, &assign.right)?;
        store_place(builder, place, rhs);
        super::esm::sync_export(builder, ctx, name, rhs)?;
        builder.def_var(result_var, rhs);
        builder.ins().jump(join_block, &[]);

        builder.switch_to_block(join_block);
        return Ok(builder.use_var(result_var));
    }

    if op == AssignmentOperator::Assign {
        let rhs = compile_expr(builder, ctx, flow, &assign.right)?;
        if tdz {
            let current = load_place(builder, place);
            check_tdz(builder, current);
        }
        store_place(builder, place, rhs);
        super::esm::sync_export(builder, ctx, name, rhs)?;
        return Ok(rhs);
    }

    // Compound assignment reads the old value before evaluating the right-hand
    // side, matching the evaluation order of the specification.
    let old = load_place(builder, place);
    if tdz {
        check_tdz(builder, old);
    }
    let rhs = compile_expr(builder, ctx, flow, &assign.right)?;
    let binary = op
        .to_binary_operator()
        .ok_or_else(|| Error::Unsupported(format!("assignment operator not supported: {op:?}")))?;
    let value = if binary.is_arithmetic() {
        compile_arithmetic(
            builder,
            ctx,
            binary,
            old,
            rhs,
            Operands::new(
                binding_is_number(ctx, name),
                expr_is_number(ctx, &assign.right),
                number_literal(&assign.right),
            ),
        )?
    } else {
        compile_bitwise(
            builder,
            ctx,
            binary,
            old,
            rhs,
            IntOperand {
                literal: None,
                numeric: binding_is_number(ctx, name),
                kind: binding_int_kind(ctx, name),
            },
            IntOperand::of(ctx, &assign.right),
        )
    };
    store_place(builder, place, value);
    super::esm::sync_export(builder, ctx, name, value)?;
    Ok(value)
}

pub(super) fn compile_update<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    update: &'a UpdateExpression<'a>,
) -> Result<Value, Error> {
    let (object, key) = match &update.argument {
        SimpleAssignmentTarget::StaticMemberExpression(access) => {
            let object = compile_expr(builder, ctx, flow, &access.object)?;
            (object, MemberKey::Named(access.property.name.as_str()))
        }
        SimpleAssignmentTarget::ComputedMemberExpression(member) => {
            let object = compile_expr(builder, ctx, flow, &member.object)?;
            let key = compile_expr(builder, ctx, flow, &member.expression)?;
            (object, MemberKey::Value(key))
        }
        _ => return compile_variable_update(builder, ctx, update),
    };
    let old = get_member(builder, ctx, flow, object, &key)?;
    let old = number_value(builder, old, false, ctx.strings.as_ref());
    let one = builder.ins().f64const(1.0);
    let new_value = match update.operator {
        UpdateOperator::Increment => builder.ins().fadd(old, one),
        UpdateOperator::Decrement => builder.ins().fsub(old, one),
    };
    set_member(builder, ctx, flow, object, &key, new_value)?;
    Ok(if update.prefix { new_value } else { old })
}

fn compile_variable_update<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    update: &'a UpdateExpression<'a>,
) -> Result<Value, Error> {
    let name = match &update.argument {
        SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => id.name.as_str(),
        _ => {
            return Err(Error::Unsupported(
                "only identifier updates are supported".to_string(),
            ));
        }
    };
    if is_const(ctx.program, ctx.scope, name) {
        return Err(Error::Scope(
            "assignment to a constant variable".to_string(),
        ));
    }
    let old = load_var(builder, ctx, name)?;
    let old = number_value(
        builder,
        old,
        binding_is_number(ctx, name),
        ctx.strings.as_ref(),
    );
    let one = builder.ins().f64const(1.0);
    let new_value = match update.operator {
        UpdateOperator::Increment => builder.ins().fadd(old, one),
        UpdateOperator::Decrement => builder.ins().fsub(old, one),
    };
    let result = if update.prefix { None } else { Some(old) };
    store_var(builder, ctx, name, new_value)?;
    Ok(result.unwrap_or(new_value))
}
