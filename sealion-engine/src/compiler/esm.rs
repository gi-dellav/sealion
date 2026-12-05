//! Lowering of the ES module statements in the dynamic runtime.
//!
//! An `import` statement calls the host loader and stores the namespace it
//! returns in a hidden module-scope binding; a load of an imported name reads
//! that namespace. An exported binding is a module-level binding whose every
//! store is followed by a write into the module's own namespace, so importers
//! always read the current value.
//!
//! The specification lives in `docs/internals/IMPORT_EXPORT.md`.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use cranelift_frontend::FunctionBuilder;
use oxc_ast::ast::{Class, Declaration, ExportDefaultDeclaration, ExportDefaultDeclarationKind};

use super::expr::{compile_expr, compile_string_data};
use super::flow::emit_exception_check;
use super::{CodegenCtx, Flow, StmtOutcome};
use crate::{
    Error,
    jit::esm::{EXPORT_STAR_SYMBOL, IMPORT_SYMBOL},
    plan::{DEFAULT_BINDING, ImportKind, ImportRequest, NAMESPACE_BINDING, node_key},
    value,
};

fn ops(ctx: &CodegenCtx<'_>) -> Result<value::ObjectOps, Error> {
    ctx.objects
        .ok_or_else(|| Error::Unsupported("ES modules require the dynamic runtime".to_string()))
}

fn helper(
    ctx: &CodegenCtx<'_>,
    symbol: &'static str,
) -> Result<cranelift_codegen::ir::FuncRef, Error> {
    ctx.builtin_refs
        .get(symbol)
        .copied()
        .ok_or_else(|| Error::Unsupported("ES modules require the dynamic runtime".to_string()))
}

/// `namespace.name`, with the site's inline cache on the hit path.
pub(super) fn namespace_read(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    namespace: Value,
    name: &str,
) -> Result<Value, Error> {
    let ops = ops(ctx)?;
    let key = super::object::static_key(builder, ctx, name)?;
    let call = match ctx.inline_cache(builder) {
        Some(cache) => {
            let ways = builder.ins().iconst(types::I64, 1);
            builder
                .ins()
                .call(ops.get_cached, &[namespace, key, cache, ways])
        }
        None => builder.ins().call(ops.get, &[namespace, key]),
    };
    Ok(builder.inst_results(call)[0])
}

/// `namespace.name = value`, with the site's inline cache on the hit path.
pub(super) fn namespace_write(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    namespace: Value,
    name: &str,
    value: Value,
) -> Result<(), Error> {
    let ops = ops(ctx)?;
    let key = super::object::static_key(builder, ctx, name)?;
    match ctx.inline_cache(builder) {
        Some(cache) => {
            let ways = builder.ins().iconst(types::I64, 1);
            builder
                .ins()
                .call(ops.set_cached, &[namespace, key, value, cache, ways]);
        }
        None => {
            builder.ins().call(ops.set, &[namespace, key, value]);
        }
    }
    Ok(())
}

/// The module's own namespace object.
pub(super) fn own_namespace(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
) -> Result<Value, Error> {
    super::support::load_var(builder, ctx, NAMESPACE_BINDING)
}

/// Writes `value` into the namespace under every name `name` is exported by.
///
/// Called after every store to a module-level binding; a name that is not
/// exported, or that resolves to an inner binding, is left alone.
pub(super) fn sync_export(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'_>,
    name: &str,
    value: Value,
) -> Result<(), Error> {
    let Some(exported) = ctx.program.exported_names(ctx.scope, name) else {
        return Ok(());
    };
    let namespace = own_namespace(builder, ctx)?;
    for exported in exported.clone() {
        namespace_write(builder, ctx, namespace, exported, value)?;
    }
    Ok(())
}

fn request<'a>(ctx: &CodegenCtx<'a>, key: usize) -> Result<&'a ImportRequest<'a>, Error> {
    ctx.program
        .requests
        .get(&key)
        .ok_or_else(|| Error::Codegen("missing module request".to_string()))
}

/// Compiles an `import`, `export ... from` or `export * ... from` statement:
/// the loader call, then whatever the statement does with the namespace.
pub(super) fn compile_module_request<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    key: usize,
) -> Result<StmtOutcome, Error> {
    let request = request(ctx, key)?;
    let import = helper(ctx, IMPORT_SYMBOL)?;
    let specifier = compile_string_data(builder, ctx, &request.specifier)?;
    let dir = match ctx.program.module_dir {
        Some(dir) => compile_string_data(builder, ctx, dir)?,
        // A module compiled without a path resolves like a `require` without a
        // `__dirname`: against the working directory.
        None => value::undefined(builder),
    };
    let call = builder.ins().call(import, &[specifier, dir, ctx.exception]);
    let namespace = builder.inst_results(call)[0];
    emit_exception_check(builder, ctx, flow)?;
    super::support::store_var(builder, ctx, request.namespace, namespace)?;

    match &request.kind {
        ImportKind::Import(locals) => {
            for local in locals {
                super::support::store_var(builder, ctx, local, namespace)?;
            }
        }
        ImportKind::Reexports(pairs) => {
            let own = own_namespace(builder, ctx)?;
            for (source, exported) in pairs {
                let value = namespace_read(builder, ctx, namespace, source)?;
                namespace_write(builder, ctx, own, exported, value)?;
            }
        }
        ImportKind::All => {
            let star = helper(ctx, EXPORT_STAR_SYMBOL)?;
            let own = own_namespace(builder, ctx)?;
            builder.ins().call(star, &[own, namespace]);
        }
        ImportKind::NamespaceAs(name) => {
            let own = own_namespace(builder, ctx)?;
            namespace_write(builder, ctx, own, name, namespace)?;
        }
    }
    Ok(StmtOutcome::default())
}

/// Compiles `export <declaration>`. The write-through that publishes the
/// bindings happens in the store path, so only the declaration is lowered here.
pub(super) fn compile_exported_declaration<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    declaration: &'a Declaration<'a>,
) -> Result<StmtOutcome, Error> {
    match declaration {
        Declaration::VariableDeclaration(decl) => {
            super::stmt::compile_var_list(builder, ctx, decl, flow)?;
            Ok(StmtOutcome::default())
        }
        // A function declaration is hoisted: its closure is stored at module
        // entry, before any statement runs, and that store publishes it.
        Declaration::FunctionDeclaration(_) => Ok(StmtOutcome::default()),
        Declaration::ClassDeclaration(class) => {
            compile_class_statement(builder, ctx, flow, class)?;
            Ok(StmtOutcome::default())
        }
        other => Err(Error::Unsupported(format!(
            "export of this declaration is not supported: {other:?}"
        ))),
    }
}

fn compile_class_statement<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    class: &'a Class<'a>,
) -> Result<(), Error> {
    let value = super::class::compile_class(builder, ctx, flow, node_key(class))?;
    let name = match &class.id {
        Some(id) => id.name.as_str(),
        None => DEFAULT_BINDING,
    };
    super::support::store_var(builder, ctx, name, value)
}

/// Compiles `export default ...`. A default function declaration is hoisted and
/// published at module entry; the other two forms are evaluated in place.
pub(super) fn compile_export_default<'a>(
    builder: &mut FunctionBuilder,
    ctx: &CodegenCtx<'a>,
    flow: &mut Flow<'a>,
    decl: &'a ExportDefaultDeclaration<'a>,
) -> Result<StmtOutcome, Error> {
    match &decl.declaration {
        ExportDefaultDeclarationKind::FunctionDeclaration(_) => Ok(StmtOutcome::default()),
        ExportDefaultDeclarationKind::ClassDeclaration(class) => {
            compile_class_statement(builder, ctx, flow, class)?;
            Ok(StmtOutcome::default())
        }
        other => {
            let expression = other.as_expression().ok_or_else(|| {
                Error::Unsupported("this default export is not supported".to_string())
            })?;
            let value = compile_expr(builder, ctx, flow, expression)?;
            super::support::store_var(builder, ctx, DEFAULT_BINDING, value)?;
            Ok(StmtOutcome::default())
        }
    }
}
