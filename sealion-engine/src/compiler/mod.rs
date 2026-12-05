use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use cranelift_codegen::ir::{
    Block, BlockArg, FuncRef, Function, InstBuilder, MemFlags, SigRef, Signature, UserFuncName,
    Value, condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataId, FuncId, Module};
use cranelift_object::ObjectModule;
use oxc_ast::ast::BlockStatement;

use crate::{
    Error, IrFunction,
    builtins::Builtins,
    jit::objects::{NAMED_CACHE_STRIDE, NAMED_CACHE_WAYS},
    plan::{FunctionBodyPlan, Program, ScopeId},
    value,
};

mod array;
mod call;
mod chain;
mod class;
mod esm;
mod expr;
mod flow;
mod lists;
mod loops;
mod numeric;
mod object;
mod pattern;
mod signature;
mod stmt;
mod support;

pub(crate) use signature::*;

use expr::{compile_default, compile_expr, compile_string_data};
use flow::emit_exception_check;
use numeric::{analyze_int_bindings, analyze_numeric_bindings};
use pattern::bind_pattern;
use stmt::compile_statements;
use support::{
    alloc_env, declare_vars, hidden_value, init_local_slots, init_slots, new_closure, store_var,
};

/// Bytes per inline cache: the receiver shape and the slot index it served.
pub const INLINE_CACHE_SIZE: usize = 16;
const _: () = assert!(INLINE_CACHE_SIZE == NAMED_CACHE_STRIDE);

/// Cells a statically named access site's cache spans.
pub const NAMED_CACHE_CELLS: usize = NAMED_CACHE_WAYS * NAMED_CACHE_STRIDE / INLINE_CACHE_SIZE;
/// The pool is sized from the module instead of being a fixed constant, so a
/// small program does not carry a large zeroed data section in its artifact.
pub const INLINE_CACHE_MIN_SLOTS: usize = 256;
pub const INLINE_CACHE_MAX_SLOTS: usize = 4096;

/// Eight access sites per distinct string literal, clamped, at
/// [`NAMED_CACHE_WAYS`] cells each. A module with more statically named sites
/// than this gives the rest a single-cell cache.
pub fn inline_cache_slots(strings: usize) -> usize {
    strings
        .saturating_mul(8 * NAMED_CACHE_CELLS)
        .clamp(INLINE_CACHE_MIN_SLOTS, INLINE_CACHE_MAX_SLOTS)
}

pub fn inline_cache_bytes(slots: usize) -> usize {
    slots * INLINE_CACHE_SIZE
}

#[derive(Clone)]
struct CodegenCtx<'a> {
    program: &'a Program<'a>,
    plan_id: usize,
    scope: ScopeId,
    env: Value,
    calloc_ref: FuncRef,
    pow_ref: FuncRef,
    fmod_ref: FuncRef,
    js_sig_ref: SigRef,
    child_refs: &'a HashMap<usize, FuncRef>,
    builtins: &'a Builtins,
    builtin_refs: &'a HashMap<&'static str, FuncRef>,
    vars: &'a HashMap<(ScopeId, usize), Variable>,
    numeric: &'a HashSet<(ScopeId, usize)>,
    ints: &'a HashMap<(ScopeId, usize), Option<value::IntKind>>,
    exception: Value,
    strings: Option<value::StringOps>,
    objects: Option<value::ObjectOps>,
    arrays: Option<value::ArrayOps>,
    /// The address, length and interned-value cache slot of every literal.
    string_literals: Rc<HashMap<String, (Value, i64, Value)>>,
    /// The module's inline-cache pool base and the next free slot.
    inline_caches: Option<(Value, Rc<Cell<usize>>)>,
    /// How many cells that pool holds.
    inline_cache_slots: usize,
}

impl<'a> CodegenCtx<'a> {
    /// The same function, entered through another scope's environment.
    fn enter(&self, scope: ScopeId, env: Value) -> Self {
        Self {
            program: self.program,
            plan_id: self.plan_id,
            scope,
            env,
            calloc_ref: self.calloc_ref,
            pow_ref: self.pow_ref,
            fmod_ref: self.fmod_ref,
            js_sig_ref: self.js_sig_ref,
            child_refs: self.child_refs,
            builtins: self.builtins,
            builtin_refs: self.builtin_refs,
            vars: self.vars,
            numeric: self.numeric,
            ints: self.ints,
            exception: self.exception,
            strings: self.strings,
            objects: self.objects,
            arrays: self.arrays,
            string_literals: Rc::clone(&self.string_literals),
            inline_caches: self.inline_caches.clone(),
            inline_cache_slots: self.inline_cache_slots,
        }
    }

    /// The address of a fresh inline-cache cell, or `None` once the module's
    /// pool is exhausted (the access then stays on the call path).
    fn inline_cache(&self, builder: &mut FunctionBuilder) -> Option<Value> {
        self.inline_cache_of(builder, 1)
    }

    /// The cache of a statically named property site and the number of shapes
    /// it remembers. The pool gives a site [`NAMED_CACHE_WAYS`] cells while it
    /// can and one cell afterwards, so a site never probes or fills more ways
    /// than it owns.
    fn named_inline_cache(&self, builder: &mut FunctionBuilder) -> Option<(Value, usize)> {
        if let Some(cache) = self.inline_cache_of(builder, NAMED_CACHE_CELLS) {
            return Some((cache, NAMED_CACHE_WAYS));
        }
        self.inline_cache(builder).map(|cache| (cache, 1))
    }

    /// The address of `cells` fresh inline-cache cells, for a site whose cache
    /// holds more than the shape and the slot.
    fn inline_cache_of(&self, builder: &mut FunctionBuilder, cells: usize) -> Option<Value> {
        let (base, next) = self.inline_caches.as_ref()?;
        let index = next.get();
        if index + cells > self.inline_cache_slots {
            return None;
        }
        next.set(index + cells);
        Some(
            builder
                .ins()
                .iadd_imm(*base, (index * INLINE_CACHE_SIZE) as i64),
        )
    }
}

fn string_ops(refs: &HashMap<&'static str, FuncRef>) -> Option<value::StringOps> {
    Some(value::StringOps {
        from_utf8: *refs.get("sealion_string_from_utf8")?,
        key: *refs.get("sealion_string_key")?,
        add: *refs.get("sealion_string_add")?,
        strict_equal: *refs.get("sealion_string_strict_equal")?,
        loose_equal: *refs.get("sealion_string_loose_equal")?,
        same_value: *refs.get("sealion_string_same_value")?,
        truthy: *refs.get("sealion_string_truthy")?,
        to_number: *refs.get("sealion_string_to_number")?,
        to_string: *refs.get("sealion_string_to_string")?,
        compare: *refs.get("sealion_string_compare")?,
    })
}

fn array_ops(refs: &HashMap<&'static str, FuncRef>) -> Option<value::ArrayOps> {
    Some(value::ArrayOps {
        new: *refs.get("sealion_array_new")?,
    })
}

fn object_ops(refs: &HashMap<&'static str, FuncRef>) -> Option<value::ObjectOps> {
    Some(value::ObjectOps {
        new: *refs.get("sealion_object_new")?,
        literal: *refs.get("sealion_object_literal")?,
        get: *refs.get("sealion_object_get")?,
        set: *refs.get("sealion_object_set")?,
        get_cached: *refs.get("sealion_object_get_cached")?,
        set_cached: *refs.get("sealion_object_set_cached")?,
        get_keyed: *refs.get("sealion_object_get_keyed")?,
        set_keyed: *refs.get("sealion_object_set_keyed")?,
        has: *refs.get("sealion_object_has")?,
        delete: *refs.get("sealion_object_delete")?,
        new_instance: *refs.get("sealion_object_new_instance")?,
        set_prototype: *refs.get("sealion_object_set_prototype")?,
        instance_of: *refs.get("sealion_instanceof")?,
        for_in_keys: *refs.get("sealion_object_for_in_keys")?,
        iter_new: *refs.get("sealion_iter_new")?,
        iter_next: *refs.get("sealion_iter_next")?,
        iter_value: *refs.get("sealion_iter_value")?,
    })
}

#[derive(Default)]
struct StmtOutcome {
    last: Option<Value>,
    terminated: bool,
}

#[derive(Clone)]
struct LoopTarget<'a> {
    labels: Vec<&'a str>,
    break_block: Block,
    continue_block: Option<Block>,
    /// `break;` without a label may target this entry (loops and `switch`).
    breakable: bool,
    cleanup_depth: usize,
}

#[derive(Clone, Copy)]
struct ExceptionTarget {
    block: Block,
    cleanup_depth: usize,
}

#[derive(Clone)]
struct Cleanup<'a> {
    finalizer: &'a BlockStatement<'a>,
    loop_depth: usize,
    scope: ScopeId,
    env: Value,
    exception: Option<ExceptionTarget>,
}

struct Flow<'a> {
    loops: Vec<LoopTarget<'a>>,
    cleanups: Vec<Cleanup<'a>>,
    exception: Option<ExceptionTarget>,
}

impl<'a> Flow<'a> {
    fn new() -> Self {
        Self {
            loops: Vec::new(),
            cleanups: Vec::new(),
            exception: None,
        }
    }
}

#[derive(Clone, Copy)]
enum Place {
    Env { ptr: Value, offset: i32 },
    Local { var: Variable },
}

/// The libc entry points every compiled function may call.
pub struct Imports {
    pub calloc: FuncId,
    pub pow: FuncId,
    pub fmod: FuncId,
    pub exception: DataId,
    /// The writable pool of per-site inline caches; `None` without the dynamic
    /// runtime, where property access does not exist.
    pub inline_caches: Option<DataId>,
    /// Cells in that pool, from [`inline_cache_slots`].
    pub inline_cache_slots: usize,
}

#[allow(clippy::too_many_arguments)]
pub fn compile_functions<'a>(
    module: &mut ObjectModule,
    program: &'a Program<'a>,
    func_ids: &[FuncId],
    js_sig: &Signature,
    imports: &Imports,
    builtins: &'a Builtins,
    string_ids: &HashMap<String, DataId>,
    key_ids: &HashMap<String, DataId>,
    dynamic: bool,
) -> Result<Vec<IrFunction>, Error> {
    let (numeric, writes) = analyze_numeric_bindings(program, builtins);
    let ints = analyze_int_bindings(program, builtins, &numeric, &writes);
    let mut raws = Vec::new();
    let next_inline_cache = Rc::new(Cell::new(0));

    for plan in &program.functions {
        let mut func =
            Function::with_name_signature(UserFuncName::user(0, plan.id as u32), js_sig.clone());

        let calloc_ref = module.declare_func_in_func(imports.calloc, &mut func);
        let pow_ref = module.declare_func_in_func(imports.pow, &mut func);
        let fmod_ref = module.declare_func_in_func(imports.fmod, &mut func);
        let exception_global = module.declare_data_in_func(imports.exception, &mut func);
        let builtin_refs = builtins.declare_in(module, &mut func);
        let mut child_refs = HashMap::new();
        for &child in plan
            .children
            .iter()
            .chain(plan.nested.values())
            .chain(plan.members.iter())
        {
            let child_ref = module.declare_func_in_func(func_ids[child], &mut func);
            child_refs.insert(child, child_ref);
        }
        // A recursive call is as direct as any other: the binding still names
        // this very function, so the site calls it instead of going through the
        // closure record.
        let self_ref = module.declare_func_in_func(func_ids[plan.id], &mut func);
        child_refs.insert(plan.id, self_ref);

        let string_data: Vec<(
            String,
            cranelift_codegen::ir::GlobalValue,
            i64,
            cranelift_codegen::ir::GlobalValue,
        )> = string_ids
            .iter()
            .map(|(text, &id)| {
                let data = module.declare_data_in_func(id, &mut func);
                let slot = module.declare_data_in_func(key_ids[text], &mut func);
                (text.clone(), data, text.len() as i64, slot)
            })
            .collect();
        let inline_cache_data = imports
            .inline_caches
            .map(|id| module.declare_data_in_func(id, &mut func));

        let mut builder_ctx = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut func, &mut builder_ctx);
        let js_sig_ref = builder.import_signature(js_sig.clone());

        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);

        let env_param = builder.block_params(entry)[0];
        let args_param = builder.block_params(entry)[1];
        let self_param = builder.block_params(entry)[2];
        let this_param = builder.block_params(entry)[3];
        let exception = builder.ins().global_value(types::I64, exception_global);
        let string_literals: HashMap<String, (Value, i64, Value)> = string_data
            .into_iter()
            .map(|(text, data, len, slot)| {
                let pointer = builder.ins().global_value(types::I64, data);
                let slot = builder.ins().global_value(types::I64, slot);
                (text, (pointer, len, slot))
            })
            .collect();
        let string_literals = Rc::new(string_literals);
        let inline_caches = inline_cache_data.map(|data| {
            let base = builder.ins().global_value(types::I64, data);
            (base, Rc::clone(&next_inline_cache))
        });
        let strings = if dynamic {
            Some(
                string_ops(&builtin_refs)
                    .ok_or_else(|| Error::Codegen("missing string runtime".to_string()))?,
            )
        } else {
            None
        };
        let objects = if dynamic {
            Some(
                object_ops(&builtin_refs)
                    .ok_or_else(|| Error::Codegen("missing object runtime".to_string()))?,
            )
        } else {
            None
        };
        let arrays = if dynamic {
            Some(
                array_ops(&builtin_refs)
                    .ok_or_else(|| Error::Codegen("missing array runtime".to_string()))?,
            )
        } else {
            None
        };
        let root_scope = program.scope(plan.root_scope);
        let vars = declare_vars(&mut builder, program, plan.id);
        let env = if root_scope.has_env() {
            let env = alloc_env(&mut builder, calloc_ref, root_scope.slot_count(), env_param);
            init_slots(&mut builder, env, root_scope);
            env
        } else {
            init_local_slots(&mut builder, &vars, plan.root_scope, root_scope);
            env_param
        };

        let ctx = CodegenCtx {
            program,
            plan_id: plan.id,
            scope: plan.root_scope,
            env,
            calloc_ref,
            pow_ref,
            fmod_ref,
            js_sig_ref,
            child_refs: &child_refs,
            builtins,
            builtin_refs: &builtin_refs,
            vars: &vars,
            numeric: &numeric,
            ints: &ints,
            exception,
            strings,
            objects,
            arrays,
            string_literals,
            inline_caches,
            inline_cache_slots: imports.inline_cache_slots,
        };

        let mut flow = Flow::new();
        if root_scope.bindings.contains_key("this") {
            store_var(&mut builder, &ctx, "this", this_param)?;
        }
        if let Some(self_name) = plan.self_binding {
            store_var(&mut builder, &ctx, self_name, self_param)?;
        }

        // An ES module's namespace is created before anything else runs, so the
        // hoisted function declarations below are published into it and a module
        // that is still evaluating already has one.
        if plan.is_script
            && let Some(path) = program.module_path
        {
            let key = compile_string_data(&mut builder, &ctx, path)?;
            let namespace = *builtin_refs
                .get("sealion_module_namespace")
                .ok_or_else(|| {
                    Error::Unsupported("ES modules require the dynamic runtime".to_string())
                })?;
            let call = builder.ins().call(namespace, &[key]);
            let namespace = builder.inst_results(call)[0];
            store_var(
                &mut builder,
                &ctx,
                crate::plan::NAMESPACE_BINDING,
                namespace,
            )?;
        }

        if !plan.is_script {
            // Every call site passes this many arguments, so none of them can be
            // `undefined` for a missing one.
            let complete = program.direct_calls.full.contains(&plan.id);
            let undef = value::undefined(&mut builder);
            let len = (!complete).then(|| {
                builder
                    .ins()
                    .load(types::I64, MemFlags::new(), args_param, 0i32)
            });
            for (i, param) in plan.params.iter().enumerate() {
                let idx = builder.ins().iconst(types::I64, i as i64);
                // The block holds one word per argument the caller passed, so a
                // missing one is not in it: branch before loading rather than
                // selecting a value from beyond the end.
                let arg = match len {
                    Some(len) => {
                        let present = builder.ins().icmp(IntCC::UnsignedLessThan, idx, len);
                        let given = builder.create_block();
                        let missing = builder.create_block();
                        let join = builder.create_block();
                        builder.append_block_param(join, types::F64);
                        builder.ins().brif(present, given, &[], missing, &[]);

                        builder.switch_to_block(given);
                        let loaded = builder.ins().load(
                            types::F64,
                            MemFlags::new(),
                            args_param,
                            (8 + 8 * i) as i32,
                        );
                        builder.ins().jump(join, &[BlockArg::Value(loaded)]);

                        builder.switch_to_block(missing);
                        builder.ins().jump(join, &[BlockArg::Value(undef)]);

                        builder.switch_to_block(join);
                        builder.block_params(join)[0]
                    }
                    None => builder.ins().load(
                        types::F64,
                        MemFlags::new(),
                        args_param,
                        (8 + 8 * i) as i32,
                    ),
                };
                let value = match &param.init {
                    Some(init) => compile_default(&mut builder, &ctx, &mut flow, arg, init)?,
                    None => arg,
                };
                match param.pattern {
                    Some(pattern) => bind_pattern(&mut builder, &ctx, &mut flow, pattern, value)?,
                    None => store_var(&mut builder, &ctx, param.name, value)?,
                }
            }
            if let Some(pattern) = plan.rest {
                let value = lists::rest_args(&mut builder, &ctx, args_param, plan.params.len())?;
                bind_pattern(&mut builder, &ctx, &mut flow, pattern, value)?;
            }
            if plan.uses_arguments {
                let value = lists::arguments_object(&mut builder, &ctx, args_param)?;
                store_var(&mut builder, &ctx, "arguments", value)?;
            }
        }

        for &child_id in &plan.children {
            let child_plan = program.function(child_id);
            let name = child_plan
                .binding_name
                .ok_or_else(|| Error::Codegen("missing function binding".to_string()))?;
            let code = builder.ins().func_addr(types::I64, child_refs[&child_id]);
            let closure = new_closure(&mut builder, calloc_ref, code, ctx.env, true);
            store_var(&mut builder, &ctx, name, closure)?;
        }

        // A synthesised derived-class constructor forwards its arguments to the
        // parent constructor, which initialises the receiver `new` allocated.
        if plan.forwards_super
            && let Some(home) = plan.super_home
        {
            let parent = hidden_value(&mut builder, &ctx, home.scope, home.ctor_slot)?;
            let callable = value::is_function(&mut builder, parent);
            let forward = builder.create_block();
            let skip = builder.create_block();
            builder.ins().brif(callable, forward, &[], skip, &[]);
            builder.switch_to_block(forward);
            let payload = value::payload(&mut builder, parent);
            let code = builder
                .ins()
                .load(types::I64, MemFlags::new(), payload, 0i32);
            let captured = builder
                .ins()
                .load(types::I64, MemFlags::new(), payload, 8i32);
            builder.ins().call_indirect(
                js_sig_ref,
                code,
                &[captured, args_param, parent, this_param],
            );
            emit_exception_check(&mut builder, &ctx, &flow)?;
            builder.ins().jump(skip, &[]);
            builder.switch_to_block(skip);
        }

        // Class fields that belong to this constructor initialise after
        // `super(...)` has run and before the constructor body, as the
        // specification orders them.
        if !plan.instance_fields.is_empty() {
            let this = support::load_var(&mut builder, &ctx, "this")?;
            for field in &plan.instance_fields {
                let value = match field.value {
                    Some(expression) => compile_expr(&mut builder, &ctx, &mut flow, expression)?,
                    None => value::undefined(&mut builder),
                };
                object::set_named(&mut builder, &ctx, &flow, this, field.name, value)?;
            }
        }

        let out = match plan.body {
            FunctionBodyPlan::Statements(statements) => {
                compile_statements(&mut builder, &ctx, statements, &mut flow)?
            }
            FunctionBodyPlan::Expression(expression) => StmtOutcome {
                last: Some(compile_expr(&mut builder, &ctx, &mut flow, expression)?),
                terminated: false,
            },
        };
        if !out.terminated {
            // Only the script (whose result is the process exit code) and an
            // arrow expression body fall off the end with a value; an ordinary
            // function returns `undefined`, so `new` keeps the receiver it
            // allocated unless the constructor returns an object of its own.
            let implicit = match plan.body {
                // An ES module's exit code is 0 unless it threw: its completion
                // value is not a status.
                _ if plan.is_script && program.module_path.is_some() => None,
                FunctionBodyPlan::Statements(_) if !plan.is_script => None,
                _ => out.last,
            };
            let ret = match implicit {
                Some(value) => value,
                None => value::undefined(&mut builder),
            };
            builder.ins().return_(&[ret]);
        }

        builder.seal_all_blocks();
        builder.finalize();

        raws.push(IrFunction {
            name: plan.name.clone(),
            function: func.clone(),
        });

        let mut context = module.make_context();
        context.func = func;
        module.define_function(func_ids[plan.id], &mut context)?;
    }

    Ok(raws)
}

pub fn compile_main(
    module: &mut ObjectModule,
    script_id: FuncId,
    main_id: FuncId,
    main_sig: &Signature,
    exception_id: DataId,
    builtins: &Builtins,
    dynamic: bool,
) -> Result<IrFunction, Error> {
    let mut func = Function::with_name_signature(UserFuncName::testcase("main"), main_sig.clone());
    let script_ref = module.declare_func_in_func(script_id, &mut func);
    let exception_global = module.declare_data_in_func(exception_id, &mut func);
    let builtin_refs = if dynamic {
        builtins.declare_in(module, &mut func)
    } else {
        HashMap::new()
    };
    let strings = if dynamic {
        string_ops(&builtin_refs)
    } else {
        None
    };

    let mut builder_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut func, &mut builder_ctx);

    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);

    let exception = builder.ins().global_value(types::I64, exception_global);
    let zero = builder.ins().iconst(types::I64, 0);
    let self_value = value::undefined(&mut builder);
    let call = builder
        .ins()
        .call(script_ref, &[zero, zero, self_value, self_value]);
    let result = builder.inst_results(call)[0];

    let pending = builder
        .ins()
        .load(types::I64, MemFlags::new(), exception, 0i32);
    let pending = builder.ins().icmp_imm(IntCC::NotEqual, pending, 0);
    let failed = builder.create_block();
    let ok = builder.create_block();
    builder.ins().brif(pending, failed, &[], ok, &[]);

    builder.switch_to_block(failed);
    // Report the uncaught value before clearing the slot: the dynamic runtime
    // otherwise exits silently.
    if let Some(&report) = builtin_refs.get("sealion_report_exception") {
        let value = builder
            .ins()
            .load(types::F64, MemFlags::new(), exception, 8i32);
        builder.ins().call(report, &[value]);
    }
    builder.ins().store(MemFlags::new(), zero, exception, 0i32);
    let failure = builder.ins().iconst(types::I32, 1);
    builder.ins().return_(&[failure]);

    builder.switch_to_block(ok);
    let result = value::to_number(&mut builder, result, strings.as_ref());
    let code = builder.ins().fcvt_to_sint_sat(types::I32, result);
    builder.ins().return_(&[code]);

    builder.seal_all_blocks();
    builder.finalize();

    let raw = IrFunction {
        name: "main".to_string(),
        function: func.clone(),
    };

    let mut context = module.make_context();
    context.func = func;
    module.define_function(main_id, &mut context)?;

    Ok(raw)
}
