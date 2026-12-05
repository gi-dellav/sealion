use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use oxc_ast::ast::{
    AssignmentTarget, BindingPattern, CatchClause, ChainElement, Class, ClassElement, Declaration,
    ExportDefaultDeclarationKind, Expression, ForStatement, ForStatementInit, ForStatementLeft,
    FormalParameters, Function, ImportDeclaration, ImportDeclarationSpecifier,
    MethodDefinitionKind, ModuleExportName, ObjectPropertyKind, PropertyKey,
    SimpleAssignmentTarget, Statement, UnaryOperator, VariableDeclaration, VariableDeclarationKind,
};

use crate::Error;

use super::{
    ANONYMOUS_MODULE, ClassMethodPlan, ClassPlan, DEFAULT_BINDING, FieldPlan, FunctionBodyPlan,
    FunctionPlan, ImportBinding, ImportKind, ImportRequest, MemberKind, NAMESPACE_BINDING,
    ParamPlan, Program, ScopeId, ScopePlan, StaticInitPlan, SuperHome, node_key,
};

pub fn build_program_plan<'a>(
    program: &'a oxc_ast::ast::Program<'a>,
    esm: bool,
    module_path: Option<&str>,
) -> Result<Program<'a>, Error> {
    // The plans borrow the parsed tree, so the options a program needs are
    // interned here and then live as long as the AST.
    let module_path: Option<&'a str> = esm.then(|| intern(module_path.unwrap_or(ANONYMOUS_MODULE)));
    let module_dir: Option<&'a str> = module_path.map(|path| {
        let dir = dir_name(Path::new(path)).to_string_lossy().into_owned();
        intern(&dir)
    });
    let mut planner = Planner {
        functions: Vec::new(),
        scopes: Vec::new(),
        classes: HashMap::new(),
        strings: Vec::new(),
        seen_strings: HashSet::new(),
        exports: HashMap::new(),
        imports: HashMap::new(),
        requests: HashMap::new(),
    };
    planner.build_function_plan(
        None,
        "__script".to_string(),
        Vec::new(),
        None,
        FunctionBodyPlan::Statements(program.body.as_slice()),
        true,
        false,
        None,
    )?;
    if module_path.is_some() {
        let scope = planner.functions[0].root_scope;
        planner.add_binding(scope, NAMESPACE_BINDING);
    }

    if let Some(path) = module_path {
        planner.add_string(path.to_string());
        planner.add_string(module_dir.unwrap_or("").to_string());
        planner.add_module_strings();
    }

    let mut program = Program {
        functions: planner.functions,
        scopes: planner.scopes,
        strings: planner.strings,
        direct_calls: Default::default(),
        no_tdz: HashSet::new(),
        classes: planner.classes,
        module_path,
        module_dir,
        exports: planner.exports,
        imports: planner.imports,
        requests: planner.requests,
    };
    let (direct_calls, no_tdz) = super::calls::analyze(&program);
    program.direct_calls = direct_calls;
    program.no_tdz = no_tdz;
    Ok(program)
}

/// A name that has to outlive the parse: hidden bindings and the module path.
fn intern(text: &str) -> &'static str {
    Box::leak(text.to_string().into_boxed_str())
}

fn dir_name(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

struct Planner<'a> {
    functions: Vec<FunctionPlan<'a>>,
    scopes: Vec<ScopePlan<'a>>,
    classes: HashMap<usize, ClassPlan<'a>>,
    strings: Vec<String>,
    seen_strings: HashSet<String>,
    exports: HashMap<&'a str, Vec<&'a str>>,
    imports: HashMap<&'a str, ImportBinding<'a>>,
    requests: HashMap<usize, ImportRequest<'a>>,
}

impl<'a> Planner<'a> {
    fn add_string(&mut self, text: String) {
        if self.seen_strings.insert(text.clone()) {
            self.strings.push(text);
        }
    }

    fn new_scope(&mut self, owner: usize, parent: Option<ScopeId>) -> ScopeId {
        let id = ScopeId(self.scopes.len());
        self.scopes.push(ScopePlan {
            parent,
            owner,
            bindings: HashMap::new(),
            consts: HashSet::new(),
            tdz: HashSet::new(),
            captured: false,
            extra: 0,
        });
        id
    }

    /// Marks a scope and every lexical ancestor as potentially captured by a
    /// closure, so their bindings stay in environment records.
    fn mark_captured(&mut self, start: ScopeId) {
        let mut current = Some(start);
        while let Some(id) = current {
            let scope = &mut self.scopes[id.0];
            scope.captured = true;
            current = scope.parent;
        }
    }

    fn add_binding(&mut self, scope: ScopeId, name: &'a str) -> usize {
        let bindings = &mut self.scopes[scope.0].bindings;
        if let Some(slot) = bindings.get(name).copied() {
            return slot;
        }
        let slot = bindings.len();
        bindings.insert(name, slot);
        slot
    }

    fn add_variables(
        &mut self,
        scope: ScopeId,
        decl: &'a VariableDeclaration<'a>,
    ) -> Result<(), Error> {
        let lexical = decl.kind != VariableDeclarationKind::Var;
        let is_const = decl.kind == VariableDeclarationKind::Const;
        for var in &decl.declarations {
            self.add_pattern_bindings(scope, &var.id, lexical, is_const);
        }
        Ok(())
    }

    /// Adds every name a binding pattern names to `scope`, giving each the
    /// temporal dead zone and immutability the declaration kind asks for.
    fn add_pattern_bindings(
        &mut self,
        scope: ScopeId,
        pattern: &'a BindingPattern<'a>,
        lexical: bool,
        is_const: bool,
    ) {
        let mut names = Vec::new();
        collect_pattern_names(pattern, &mut names);
        let mut tdz_slots = Vec::new();
        let mut consts = Vec::new();
        for name in names {
            let slot = self.add_binding(scope, name);
            if lexical {
                tdz_slots.push(slot);
            }
            if is_const {
                consts.push(name);
            }
        }
        let scope_plan = &mut self.scopes[scope.0];
        scope_plan.tdz.extend(tdz_slots);
        scope_plan.consts.extend(consts);
    }

    fn root_scope(&self, plan_id: usize) -> ScopeId {
        self.functions[plan_id].root_scope
    }

    #[allow(clippy::too_many_arguments)]
    fn build_function_plan(
        &mut self,
        parent_scope: Option<ScopeId>,
        name: String,
        params: Vec<ParamPlan<'a>>,
        rest: Option<&'a BindingPattern<'a>>,
        body: FunctionBodyPlan<'a>,
        is_script: bool,
        is_arrow: bool,
        self_binding: Option<&'a str>,
    ) -> Result<usize, Error> {
        let id = self.functions.len();
        let root_scope = self.new_scope(id, parent_scope);
        self.functions.push(FunctionPlan {
            id,
            name,
            root_scope,
            params: Vec::new(),
            body,
            children: Vec::new(),
            members: Vec::new(),
            nested: HashMap::new(),
            blocks: HashMap::new(),
            is_script,
            binding_name: None,
            self_binding,
            parent: parent_scope.map(|scope| self.scopes[scope.0].owner),
            is_arrow,
            super_home: None,
            forwards_super: false,
            rest: None,
            uses_arguments: false,
            instance_fields: Vec::new(),
        });

        for param in &params {
            match param.pattern {
                Some(pattern) => self.add_pattern_bindings(root_scope, pattern, true, false),
                None => {
                    let slot = self.add_binding(root_scope, param.name);
                    self.scopes[root_scope.0].tdz.insert(slot);
                }
            }
        }
        if let Some(pattern) = rest {
            self.add_pattern_bindings(root_scope, pattern, true, false);
        }
        if let Some(name) = self_binding {
            self.add_binding(root_scope, name);
        }
        // Arrow functions inherit `this` lexically, so only ordinary functions
        // (and the script) get a binding of their own.
        if !is_arrow {
            self.add_binding(root_scope, "this");
        }

        for param in &params {
            if let Some(pattern) = param.pattern {
                self.scan_pattern(id, root_scope, pattern)?;
            }
            if let Some(init) = param.init {
                self.scan_expression(id, root_scope, init)?;
            }
        }
        match body {
            FunctionBodyPlan::Statements(statements) => {
                self.scan_statements(id, root_scope, statements)?;
            }
            FunctionBodyPlan::Expression(expression) => {
                self.scan_expression(id, root_scope, expression)?;
            }
        }
        if self.functions[id].uses_arguments {
            // Only a function that reads `arguments` pays for the object.
            self.add_binding(root_scope, "arguments");
        }
        self.functions[id].params = params;
        self.functions[id].rest = rest;
        Ok(id)
    }

    /// Builds a plan for a function or arrow expression nested in `scope`.
    #[allow(clippy::too_many_arguments)]
    fn add_nested_function(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        key: usize,
        params: &'a FormalParameters<'a>,
        body: FunctionBodyPlan<'a>,
        is_arrow: bool,
        self_binding: Option<&'a str>,
    ) -> Result<(), Error> {
        let params = collect_params(params)?;
        let name = format!("js_fn_{}", self.functions.len());
        let child = self.build_function_plan(
            Some(scope),
            name,
            params.list,
            params.rest,
            body,
            false,
            is_arrow,
            self_binding,
        )?;
        self.mark_captured(scope);
        self.functions[plan_id].nested.insert(key, child);
        Ok(())
    }

    fn scan_statements(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        list: &'a [Statement<'a>],
    ) -> Result<(), Error> {
        for stmt in list {
            self.scan_statement(plan_id, scope, stmt)?;
        }
        Ok(())
    }

    fn scan_statement(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        stmt: &'a Statement<'a>,
    ) -> Result<(), Error> {
        match stmt {
            Statement::BlockStatement(block) => {
                self.scan_block(plan_id, scope, block)?;
            }
            Statement::VariableDeclaration(decl) => {
                self.scan_variable_declaration(plan_id, scope, decl)?;
            }
            Statement::FunctionDeclaration(func) => {
                self.add_function_declaration(plan_id, func, None)?;
            }
            Statement::ExpressionStatement(expr) => {
                self.scan_expression(plan_id, scope, &expr.expression)?;
            }
            Statement::IfStatement(if_stmt) => {
                self.scan_expression(plan_id, scope, &if_stmt.test)?;
                self.scan_statement(plan_id, scope, &if_stmt.consequent)?;
                if let Some(else_node) = &if_stmt.alternate {
                    self.scan_statement(plan_id, scope, else_node)?;
                }
            }
            Statement::WhileStatement(while_stmt) => {
                self.scan_expression(plan_id, scope, &while_stmt.test)?;
                self.scan_statement(plan_id, scope, &while_stmt.body)?;
            }
            Statement::DoWhileStatement(do_while) => {
                self.scan_statement(plan_id, scope, &do_while.body)?;
                self.scan_expression(plan_id, scope, &do_while.test)?;
            }
            Statement::ForStatement(for_stmt) => self.scan_for_loop(plan_id, scope, for_stmt)?,
            Statement::ForInStatement(for_in) => self.scan_for_each(
                plan_id,
                scope,
                &for_in.left,
                &for_in.right,
                &for_in.body,
                node_key(&**for_in),
            )?,
            Statement::ForOfStatement(for_of) => {
                if for_of.r#await {
                    return Err(Error::Unsupported(
                        "`for await` is not supported".to_string(),
                    ));
                }
                self.scan_for_each(
                    plan_id,
                    scope,
                    &for_of.left,
                    &for_of.right,
                    &for_of.body,
                    node_key(&**for_of),
                )?
            }
            Statement::ClassDeclaration(class) => {
                self.scan_class_declaration(plan_id, scope, class)?;
            }
            Statement::ImportDeclaration(decl) => {
                self.scan_import_declaration(scope, decl)?;
            }
            Statement::ExportDeclaration(decl) => match &decl.declaration {
                Declaration::VariableDeclaration(var) => {
                    self.scan_variable_declaration(plan_id, scope, var)?;
                    for name in declared_names(var) {
                        self.add_export(name, name);
                    }
                }
                Declaration::FunctionDeclaration(func) => {
                    let name = function_name(func)?;
                    self.add_function_declaration(plan_id, func, None)?;
                    self.add_export(name, name);
                }
                Declaration::ClassDeclaration(class) => {
                    let name = class_name(class)?;
                    self.scan_class_declaration(plan_id, scope, class)?;
                    self.add_export(name, name);
                }
                other => {
                    return Err(Error::Unsupported(format!(
                        "export of this declaration is not supported: {other:?}"
                    )));
                }
            },
            Statement::ExportNamedDeclaration(decl) => {
                for specifier in &decl.specifiers {
                    let local = export_name(&specifier.local)?;
                    let exported = export_name(&specifier.exported)?;
                    self.add_export(local, exported);
                }
            }
            Statement::ExportFromDeclaration(decl) => {
                let namespace = self.new_request();
                self.add_binding(scope, namespace);
                let mut pairs = Vec::with_capacity(decl.specifiers.len());
                for specifier in &decl.specifiers {
                    let local = export_name(&specifier.local)?;
                    let exported = export_name(&specifier.exported)?;
                    pairs.push((local, exported));
                }
                self.requests.insert(
                    node_key(&**decl),
                    ImportRequest {
                        specifier: decl.source.value.display().to_string(),
                        namespace,
                        kind: ImportKind::Reexports(pairs),
                    },
                );
            }
            Statement::ExportAllDeclaration(decl) => {
                let namespace = self.new_request();
                self.add_binding(scope, namespace);
                let kind = match &decl.exported {
                    Some(name) => ImportKind::NamespaceAs(export_name(name)?),
                    None => ImportKind::All,
                };
                self.requests.insert(
                    node_key(&**decl),
                    ImportRequest {
                        specifier: decl.source.value.display().to_string(),
                        namespace,
                        kind,
                    },
                );
            }
            Statement::ExportDefaultDeclaration(decl) => {
                self.scan_default_export(plan_id, scope, decl)?;
            }
            Statement::SwitchStatement(switch_stmt) => {
                let switch_scope = self.new_scope(plan_id, Some(scope));
                self.functions[plan_id]
                    .blocks
                    .insert(node_key(&**switch_stmt), switch_scope);
                self.scan_expression(plan_id, scope, &switch_stmt.discriminant)?;
                for case in &switch_stmt.cases {
                    if let Some(condition) = &case.test {
                        self.scan_expression(plan_id, switch_scope, condition)?;
                    }
                    self.scan_statements(plan_id, switch_scope, case.consequent.as_slice())?;
                }
            }
            Statement::ReturnStatement(ret) => {
                if let Some(target) = &ret.argument {
                    self.scan_expression(plan_id, scope, target)?;
                }
            }
            Statement::LabeledStatement(labelled) => {
                if matches!(&labelled.body, Statement::FunctionDeclaration(_)) {
                    return Err(Error::Unsupported(
                        "labelled function declarations are not supported".to_string(),
                    ));
                }
                self.scan_statement(plan_id, scope, &labelled.body)?;
            }
            Statement::ThrowStatement(throw) => {
                self.scan_expression(plan_id, scope, &throw.argument)?;
            }
            Statement::TryStatement(try_stmt) => {
                self.scan_block(plan_id, scope, &try_stmt.block)?;
                if let Some(handler) = &try_stmt.handler {
                    self.scan_catch(plan_id, scope, handler)?;
                }
                if let Some(finalizer) = &try_stmt.finalizer {
                    self.scan_block(plan_id, scope, finalizer)?;
                }
            }
            Statement::EmptyStatement(_)
            | Statement::DebuggerStatement(_)
            | Statement::BreakStatement(_)
            | Statement::ContinueStatement(_) => {}
            other => {
                return Err(Error::Unsupported(format!(
                    "statement not supported: {other:?}"
                )));
            }
        }
        Ok(())
    }

    fn scan_variable_declaration(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        decl: &'a VariableDeclaration<'a>,
    ) -> Result<(), Error> {
        if decl.kind == VariableDeclarationKind::Var {
            let root = self.root_scope(plan_id);
            self.add_variables(root, decl)?;
        } else {
            self.add_variables(scope, decl)?;
        }
        self.scan_initializers(plan_id, scope, decl)
    }

    fn scan_class_declaration(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        class: &'a Class<'a>,
    ) -> Result<(), Error> {
        if let Some(id) = &class.id {
            let name = id.name.as_str();
            self.add_binding(scope, name);
            self.scopes[scope.0].consts.insert(name);
        }
        self.scan_class(plan_id, scope, class)
    }

    /// Adds the strings the module statements use as property keys, so that the
    /// literal data exists for the namespace reads and writes they compile to.
    fn add_module_strings(&mut self) {
        let mut texts: Vec<String> = Vec::new();
        for names in self.exports.values() {
            texts.extend(names.iter().map(|name| (*name).to_string()));
        }
        for import in self.imports.values() {
            texts.push(import.name.to_string());
        }
        for request in self.requests.values() {
            texts.push(request.specifier.clone());
            match &request.kind {
                ImportKind::Import(_) | ImportKind::All => {}
                ImportKind::Reexports(pairs) => {
                    for (source, exported) in pairs {
                        texts.push((*source).to_string());
                        texts.push((*exported).to_string());
                    }
                }
                ImportKind::NamespaceAs(name) => texts.push((*name).to_string()),
            }
        }
        for text in texts {
            self.add_string(text);
        }
    }

    /// Records that stores to `local` must also write the name `exported`.
    fn add_export(&mut self, local: &'a str, exported: &'a str) {
        let names = self.exports.entry(local).or_default();
        if !names.contains(&exported) {
            names.push(exported);
        }
    }

    /// The hidden module-scope binding the next module statement loads into.
    fn new_request(&mut self) -> &'a str {
        intern(&format!("__sealion_import_{}", self.requests.len()))
    }

    fn scan_import_declaration(
        &mut self,
        scope: ScopeId,
        decl: &'a ImportDeclaration<'a>,
    ) -> Result<(), Error> {
        let namespace = self.new_request();
        self.add_binding(scope, namespace);
        let mut locals = Vec::new();
        if let Some(specifiers) = &decl.specifiers {
            for specifier in specifiers {
                match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                        let local = specifier.local.name.as_str();
                        let imported = export_name(&specifier.imported)?;
                        self.add_import_binding(scope, local, namespace, imported);
                    }
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                        let local = specifier.local.name.as_str();
                        self.add_import_binding(scope, local, namespace, "default");
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                        let local = specifier.local.name.as_str();
                        self.add_binding(scope, local);
                        self.scopes[scope.0].consts.insert(local);
                        locals.push(local);
                    }
                }
            }
        }
        self.requests.insert(
            node_key(decl),
            ImportRequest {
                specifier: decl.source.value.display().to_string(),
                namespace,
                kind: ImportKind::Import(locals),
            },
        );
        Ok(())
    }

    /// A named import is a constant whose every load reads the namespace.
    fn add_import_binding(
        &mut self,
        scope: ScopeId,
        local: &'a str,
        namespace: &'a str,
        name: &'a str,
    ) {
        self.add_binding(scope, local);
        self.scopes[scope.0].consts.insert(local);
        self.imports
            .insert(local, ImportBinding { namespace, name });
    }

    fn scan_default_export(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        decl: &'a oxc_ast::ast::ExportDefaultDeclaration<'a>,
    ) -> Result<(), Error> {
        match &decl.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
                let named = func.id.is_some();
                let name = match &func.id {
                    Some(id) => id.name.as_str(),
                    None => DEFAULT_BINDING,
                };
                let override_name = (!named).then_some(DEFAULT_BINDING);
                self.add_function_declaration(plan_id, func, override_name)?;
                self.add_export(name, "default");
            }
            ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                let name = match &class.id {
                    Some(id) => {
                        let name = id.name.as_str();
                        self.scan_class_declaration(plan_id, scope, class)?;
                        name
                    }
                    None => {
                        self.add_binding(scope, DEFAULT_BINDING);
                        self.scopes[scope.0].consts.insert(DEFAULT_BINDING);
                        self.scan_class(plan_id, scope, class)?;
                        DEFAULT_BINDING
                    }
                };
                self.add_export(name, "default");
            }
            other => {
                let expression = other.as_expression().ok_or_else(|| {
                    Error::Unsupported("this default export is not supported".to_string())
                })?;
                // `export default <expression>` evaluates in place and is bound
                // like a `var`: only one default export can exist per module.
                self.add_binding(scope, DEFAULT_BINDING);
                self.scan_expression(plan_id, scope, expression)?;
                self.add_export(DEFAULT_BINDING, "default");
            }
        }
        Ok(())
    }

    /// A `for (init; cond; update)` loop. A lexical initializer opens a scope of
    /// its own that covers the condition, the update and the body.
    fn scan_for_loop(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        for_stmt: &'a ForStatement<'a>,
    ) -> Result<(), Error> {
        let mut loop_scope = scope;
        match &for_stmt.init {
            Some(ForStatementInit::VariableDeclaration(decl))
                if decl.kind != VariableDeclarationKind::Var =>
            {
                let inner = self.new_scope(plan_id, Some(scope));
                self.functions[plan_id]
                    .blocks
                    .insert(node_key(for_stmt), inner);
                self.add_variables(inner, decl)?;
                self.scan_initializers(plan_id, inner, decl)?;
                loop_scope = inner;
            }
            Some(ForStatementInit::VariableDeclaration(decl)) => {
                let root = self.root_scope(plan_id);
                self.add_variables(root, decl)?;
                self.scan_initializers(plan_id, loop_scope, decl)?;
            }
            Some(init) => {
                if let Some(expr) = init.as_expression() {
                    self.scan_expression(plan_id, loop_scope, expr)?;
                }
            }
            None => {}
        }
        if let Some(condition) = &for_stmt.test {
            self.scan_expression(plan_id, loop_scope, condition)?;
        }
        if let Some(update) = &for_stmt.update {
            self.scan_expression(plan_id, loop_scope, update)?;
        }
        self.scan_statement(plan_id, loop_scope, &for_stmt.body)?;
        Ok(())
    }

    /// A `for (head in source)` or `for (head of source)` loop. A lexical head
    /// opens a scope of its own that the body sees once per iteration.
    fn scan_for_each(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        left: &'a ForStatementLeft<'a>,
        source: &'a Expression<'a>,
        body: &'a Statement<'a>,
        node: usize,
    ) -> Result<(), Error> {
        self.scan_expression(plan_id, scope, source)?;
        let mut loop_scope = scope;
        match left {
            ForStatementLeft::VariableDeclaration(decl) => {
                if decl.kind == VariableDeclarationKind::Var {
                    let root = self.root_scope(plan_id);
                    self.add_variables(root, decl)?;
                } else {
                    let inner = self.new_scope(plan_id, Some(scope));
                    self.functions[plan_id].blocks.insert(node, inner);
                    self.add_variables(inner, decl)?;
                    loop_scope = inner;
                }
                for var in &decl.declarations {
                    self.scan_pattern(plan_id, loop_scope, &var.id)?;
                }
            }
            ForStatementLeft::AssignmentTargetIdentifier(_) => {}
            ForStatementLeft::StaticMemberExpression(access) => {
                self.add_string(access.property.name.as_str().to_string());
                self.scan_expression(plan_id, scope, &access.object)?;
            }
            ForStatementLeft::ComputedMemberExpression(member) => {
                self.scan_expression(plan_id, scope, &member.object)?;
                self.scan_expression(plan_id, scope, &member.expression)?;
            }
            _ => {
                return Err(Error::Unsupported(
                    "destructuring loop targets are not supported".to_string(),
                ));
            }
        }
        self.scan_statement(plan_id, loop_scope, body)
    }

    /// Lowers a `class` node: one function plan per method plus a constructor,
    /// and a hidden scope holding the parent constructor and its prototype.
    fn scan_class(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        class: &'a Class<'a>,
    ) -> Result<(), Error> {
        let key = node_key(class);
        if self.classes.contains_key(&key) {
            return Ok(());
        }
        let class_scope = self.new_scope(plan_id, Some(scope));
        {
            let plan = &mut self.scopes[class_scope.0];
            plan.captured = true;
            plan.extra = 2;
        }
        self.functions[plan_id].blocks.insert(key, class_scope);
        self.add_string("prototype".to_string());
        if let Some(id) = &class.id {
            self.add_binding(class_scope, id.name.as_str());
        }
        let parent = class.heritage.as_ref().map(|h| &h.expression);
        if let Some(expression) = parent {
            self.scan_expression(plan_id, scope, expression)?;
        }

        // The two anonymous slots follow the named bindings of the class scope.
        let ctor_slot = self.scopes[class_scope.0].bindings.len();
        let proto_slot = ctor_slot + 1;
        let mut ctor = None;
        let mut methods = Vec::new();
        let mut instance_fields = Vec::new();
        let mut static_inits = Vec::new();
        for element in &class.body.body {
            match element {
                ClassElement::MethodDefinition(method) => {
                    let name = class_member_name(&method.key).ok_or_else(|| {
                        Error::Unsupported("computed class members are not supported".to_string())
                    })?;
                    let body = method.value.body.as_ref().ok_or_else(|| {
                        Error::Unsupported("class method without a body".to_string())
                    })?;
                    let plan =
                        self.build_method_plan(plan_id, class_scope, name, &method.value, body)?;
                    let home = SuperHome {
                        scope: class_scope,
                        ctor_slot,
                        proto_slot,
                        is_static: method.r#static,
                    };
                    self.functions[plan].super_home = Some(home);
                    self.functions[plan_id].members.push(plan);
                    self.mark_captured(class_scope);
                    if method.kind == MethodDefinitionKind::Constructor {
                        if method.r#static {
                            return Err(Error::Unsupported(
                                "static constructors are not supported".to_string(),
                            ));
                        }
                        ctor = Some(plan);
                    } else {
                        self.add_string(name.to_string());
                        methods.push(ClassMethodPlan {
                            name,
                            plan,
                            is_static: method.r#static,
                            kind: match method.kind {
                                MethodDefinitionKind::Get => MemberKind::Get,
                                MethodDefinitionKind::Set => MemberKind::Set,
                                _ => MemberKind::Method,
                            },
                        });
                    }
                }
                ClassElement::PropertyDefinition(field) => {
                    let name = class_member_name(&field.key).ok_or_else(|| {
                        Error::Unsupported(
                            "computed and private class fields are not supported".to_string(),
                        )
                    })?;
                    self.add_string(name.to_string());
                    if field.r#static {
                        let body = match &field.value {
                            Some(value) => FunctionBodyPlan::Expression(value),
                            None => FunctionBodyPlan::Statements(&[]),
                        };
                        let plan = self.build_function_plan(
                            Some(class_scope),
                            format!("js_static_{}", self.functions.len()),
                            Vec::new(),
                            None,
                            body,
                            false,
                            false,
                            None,
                        )?;
                        self.functions[plan].super_home = Some(SuperHome {
                            scope: class_scope,
                            ctor_slot,
                            proto_slot,
                            is_static: true,
                        });
                        self.functions[plan_id].members.push(plan);
                        self.mark_captured(class_scope);
                        static_inits.push(StaticInitPlan {
                            name: Some(name),
                            plan,
                        });
                    } else {
                        instance_fields.push(FieldPlan {
                            name,
                            value: field.value.as_ref(),
                        });
                    }
                }
                ClassElement::StaticBlock(block) => {
                    let plan = self.build_function_plan(
                        Some(class_scope),
                        format!("js_static_{}", self.functions.len()),
                        Vec::new(),
                        None,
                        FunctionBodyPlan::Statements(block.body.as_slice()),
                        false,
                        false,
                        None,
                    )?;
                    self.functions[plan].super_home = Some(SuperHome {
                        scope: class_scope,
                        ctor_slot,
                        proto_slot,
                        is_static: true,
                    });
                    self.functions[plan_id].members.push(plan);
                    self.mark_captured(class_scope);
                    static_inits.push(StaticInitPlan { name: None, plan });
                }
                other => {
                    return Err(Error::Unsupported(format!(
                        "class element not supported: {other:?}"
                    )));
                }
            }
        }

        let ctor = match ctor {
            Some(ctor) => ctor,
            None => {
                let name = format!("js_ctor_{}", self.functions.len());
                let plan = self.build_function_plan(
                    Some(class_scope),
                    name,
                    Vec::new(),
                    None,
                    FunctionBodyPlan::Statements(&[]),
                    false,
                    false,
                    None,
                )?;
                if parent.is_some() {
                    self.functions[plan].forwards_super = true;
                }
                self.functions[plan].super_home = Some(SuperHome {
                    scope: class_scope,
                    ctor_slot,
                    proto_slot,
                    is_static: false,
                });
                self.functions[plan_id].members.push(plan);
                self.mark_captured(class_scope);
                plan
            }
        };

        // Field initializers run in the constructor, so their nested functions
        // belong to the constructor's plan.
        for field in &instance_fields {
            if let Some(value) = field.value {
                let scope = self.functions[ctor].root_scope;
                self.scan_expression(ctor, scope, value)?;
            }
        }
        self.functions[ctor].instance_fields = instance_fields.clone();

        self.classes.insert(
            key,
            ClassPlan {
                scope: class_scope,
                parent,
                ctor,
                methods,
                name_binding: class.id.as_ref().map(|id| id.name.as_str()),
                ctor_slot,
                proto_slot,
                static_inits,
            },
        );
        Ok(())
    }

    /// Plans one class constructor or method body inside `class_scope`.
    fn build_method_plan(
        &mut self,
        _plan_id: usize,
        class_scope: ScopeId,
        name: &str,
        function: &'a Function<'a>,
        body: &'a oxc_ast::ast::FunctionBody<'a>,
    ) -> Result<usize, Error> {
        let params = collect_params(&function.params)?;
        let child_name = format!("js_member_{}_{}", self.functions.len(), name);
        self.build_function_plan(
            Some(class_scope),
            child_name,
            params.list,
            params.rest,
            FunctionBodyPlan::Statements(body.statements.as_slice()),
            false,
            false,
            None,
        )
    }

    fn scan_block(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        block: &'a oxc_ast::ast::BlockStatement<'a>,
    ) -> Result<ScopeId, Error> {
        let block_scope = self.new_scope(plan_id, Some(scope));
        self.functions[plan_id]
            .blocks
            .insert(node_key(block), block_scope);
        self.scan_statements(plan_id, block_scope, block.body.as_slice())?;
        Ok(block_scope)
    }

    fn scan_catch(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        handler: &'a CatchClause<'a>,
    ) -> Result<(), Error> {
        let catch_scope = self.new_scope(plan_id, Some(scope));
        self.functions[plan_id]
            .blocks
            .insert(node_key(handler), catch_scope);
        if let Some(param) = &handler.param {
            self.add_pattern_bindings(catch_scope, &param.pattern, false, false);
            self.scan_pattern(plan_id, catch_scope, &param.pattern)?;
        }
        self.scan_statements(plan_id, catch_scope, handler.body.body.as_slice())
    }

    fn scan_chain_element(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        element: &'a ChainElement<'a>,
    ) -> Result<(), Error> {
        match element {
            ChainElement::CallExpression(call) => {
                self.scan_expression(plan_id, scope, &call.callee)?;
                for arg in &call.arguments {
                    if let Some(expr) = arg.as_expression() {
                        self.scan_expression(plan_id, scope, expr)?;
                    }
                }
            }
            ChainElement::ComputedMemberExpression(member) => {
                self.scan_expression(plan_id, scope, &member.object)?;
                self.scan_expression(plan_id, scope, &member.expression)?;
            }
            ChainElement::StaticMemberExpression(member) => {
                self.add_string(member.property.name.as_str().to_string());
                self.scan_expression(plan_id, scope, &member.object)?;
            }
            ChainElement::PrivateFieldExpression(member) => {
                self.scan_expression(plan_id, scope, &member.object)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn add_function_declaration(
        &mut self,
        plan_id: usize,
        func: &'a Function<'a>,
        override_name: Option<&'a str>,
    ) -> Result<(), Error> {
        let name = match override_name {
            Some(name) => name,
            None => function_name(func)?,
        };
        let root = self.root_scope(plan_id);
        self.add_binding(root, name);

        let params = collect_params(&func.params)?;
        let child_name = format!("js_fn_{}", self.functions.len());
        let body = func
            .body
            .as_ref()
            .ok_or_else(|| Error::Unsupported("function without a body".to_string()))?;
        let child = self.build_function_plan(
            Some(root),
            child_name,
            params.list,
            params.rest,
            FunctionBodyPlan::Statements(body.statements.as_slice()),
            false,
            false,
            None,
        )?;
        self.mark_captured(root);
        self.functions[child].binding_name = Some(name);
        self.functions[plan_id].children.push(child);
        Ok(())
    }

    fn scan_initializers(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        decl: &'a VariableDeclaration<'a>,
    ) -> Result<(), Error> {
        for var in &decl.declarations {
            self.scan_pattern(plan_id, scope, &var.id)?;
            if let Some(init) = &var.init {
                self.scan_expression(plan_id, scope, init)?;
            }
        }
        Ok(())
    }

    /// Walks a binding pattern for the function expressions, string literals
    /// and computed keys its defaults may contain.
    fn scan_pattern(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        pattern: &'a BindingPattern<'a>,
    ) -> Result<(), Error> {
        match pattern {
            BindingPattern::BindingIdentifier(_) => {}
            BindingPattern::AssignmentPattern(assignment) => {
                self.scan_pattern(plan_id, scope, &assignment.left)?;
                self.scan_expression(plan_id, scope, &assignment.right)?;
            }
            BindingPattern::ObjectPattern(object) => {
                for property in &object.properties {
                    match &property.key {
                        PropertyKey::StaticIdentifier(id) => {
                            self.add_string(id.name.as_str().to_string());
                        }
                        key => {
                            if let Some(name) = key.static_name() {
                                self.add_string(name.display().to_string());
                            } else if let Some(expression) = key.as_expression() {
                                self.scan_expression(plan_id, scope, expression)?;
                            }
                        }
                    }
                    self.scan_pattern(plan_id, scope, &property.value)?;
                }
                if let Some(rest) = &object.rest {
                    self.scan_pattern(plan_id, scope, &rest.argument)?;
                }
            }
            BindingPattern::ArrayPattern(array) => {
                for element in array.elements.iter().flatten() {
                    self.scan_pattern(plan_id, scope, element)?;
                }
                if let Some(rest) = &array.rest {
                    self.scan_pattern(plan_id, scope, &rest.argument)?;
                }
            }
        }
        Ok(())
    }

    /// Walks an expression looking for function/arrow expressions, which need a
    /// plan of their own. Unsupported nodes are left for code generation to
    /// reject with a better error.
    fn scan_expression(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        expr: &'a Expression<'a>,
    ) -> Result<(), Error> {
        match expr {
            Expression::Identifier(id) => self.note_identifier(plan_id, id.name.as_str()),
            Expression::StringLiteral(lit) => self.add_string(lit.value.display().to_string()),
            Expression::TemplateLiteral(template) => {
                for quasi in &template.quasis {
                    if let Some(cooked) = &quasi.value.cooked {
                        self.add_string(cooked.display().to_string());
                    }
                }
                for expression in &template.expressions {
                    self.scan_expression(plan_id, scope, expression)?;
                }
            }
            Expression::FunctionExpression(func) => {
                let body = func
                    .body
                    .as_ref()
                    .ok_or_else(|| Error::Unsupported("function without a body".to_string()))?;
                self.add_nested_function(
                    plan_id,
                    scope,
                    node_key(&**func),
                    &func.params,
                    FunctionBodyPlan::Statements(body.statements.as_slice()),
                    false,
                    func.id.as_ref().map(|id| id.name.as_str()),
                )?;
            }
            Expression::ArrowFunctionExpression(arrow) => {
                let body = match &arrow.body {
                    oxc_ast::ast::ArrowFunctionBody::FunctionBody(body) => {
                        FunctionBodyPlan::Statements(body.statements.as_slice())
                    }
                    expression => FunctionBodyPlan::Expression(expression.to_expression()),
                };
                self.add_nested_function(
                    plan_id,
                    scope,
                    node_key(&**arrow),
                    &arrow.params,
                    body,
                    true,
                    None,
                )?;
            }
            Expression::ParenthesizedExpression(paren) => {
                self.scan_expression(plan_id, scope, &paren.expression)?;
            }
            Expression::BinaryExpression(binary) => {
                self.scan_expression(plan_id, scope, &binary.left)?;
                self.scan_expression(plan_id, scope, &binary.right)?;
            }
            Expression::LogicalExpression(logical) => {
                self.scan_expression(plan_id, scope, &logical.left)?;
                self.scan_expression(plan_id, scope, &logical.right)?;
            }
            Expression::UnaryExpression(unary) => {
                if unary.operator == UnaryOperator::Typeof {
                    for name in [
                        "undefined",
                        "boolean",
                        "number",
                        "string",
                        "function",
                        "object",
                    ] {
                        self.add_string(name.to_string());
                    }
                }
                self.scan_expression(plan_id, scope, &unary.argument)?;
            }
            Expression::UpdateExpression(update) => {
                self.scan_target(plan_id, scope, &update.argument)?;
            }
            Expression::ArrayExpression(array) => {
                for element in &array.elements {
                    if let Some(expression) = element.as_expression() {
                        self.scan_expression(plan_id, scope, expression)?;
                    }
                }
            }
            Expression::NewExpression(new) => {
                // `new C(...)` reads `C.prototype`, so the key must be interned.
                self.add_string("prototype".to_string());
                self.scan_expression(plan_id, scope, &new.callee)?;
                for arg in &new.arguments {
                    if let Some(expression) = arg.as_expression() {
                        self.scan_expression(plan_id, scope, expression)?;
                    }
                }
            }
            Expression::ClassExpression(class) => self.scan_class(plan_id, scope, class)?,
            Expression::Super(_) => {}
            Expression::ObjectExpression(object) => {
                for property in &object.properties {
                    let ObjectPropertyKind::ObjectProperty(property) = property else {
                        if let ObjectPropertyKind::SpreadProperty(spread) = property {
                            self.scan_expression(plan_id, scope, &spread.argument)?;
                        }
                        continue;
                    };
                    match &property.key {
                        PropertyKey::StaticIdentifier(id) => {
                            self.add_string(id.name.as_str().to_string());
                        }
                        key => {
                            if let Some(name) = key.static_name() {
                                self.add_string(name.display().to_string());
                            } else if let Some(expression) = key.as_expression() {
                                self.scan_expression(plan_id, scope, expression)?;
                            }
                        }
                    }
                    self.scan_expression(plan_id, scope, &property.value)?;
                }
            }
            Expression::ConditionalExpression(conditional) => {
                self.scan_expression(plan_id, scope, &conditional.test)?;
                self.scan_expression(plan_id, scope, &conditional.consequent)?;
                self.scan_expression(plan_id, scope, &conditional.alternate)?;
            }
            Expression::AssignmentExpression(assign) => {
                match &assign.left {
                    AssignmentTarget::StaticMemberExpression(access) => {
                        self.add_string(access.property.name.as_str().to_string());
                        self.scan_expression(plan_id, scope, &access.object)?;
                    }
                    AssignmentTarget::ComputedMemberExpression(member) => {
                        self.scan_expression(plan_id, scope, &member.object)?;
                        self.scan_expression(plan_id, scope, &member.expression)?;
                    }
                    _ => {}
                }
                self.scan_expression(plan_id, scope, &assign.right)?;
            }
            Expression::SequenceExpression(sequence) => {
                for expr in &sequence.expressions {
                    self.scan_expression(plan_id, scope, expr)?;
                }
            }
            Expression::CallExpression(call) => {
                self.scan_expression(plan_id, scope, &call.callee)?;
                for arg in &call.arguments {
                    if let Some(expr) = arg.as_expression() {
                        self.scan_expression(plan_id, scope, expr)?;
                    }
                }
            }
            Expression::ChainExpression(chain) => {
                self.scan_chain_element(plan_id, scope, &chain.expression)?;
            }
            Expression::StaticMemberExpression(simple) => {
                self.add_string(simple.property.name.as_str().to_string());
                self.scan_expression(plan_id, scope, &simple.object)?;
            }
            Expression::ComputedMemberExpression(computed) => {
                self.scan_expression(plan_id, scope, &computed.object)?;
                self.scan_expression(plan_id, scope, &computed.expression)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Records that `name` is read, which for `arguments` means the enclosing
    /// function has to build the object. An arrow inherits `arguments` from the
    /// nearest enclosing ordinary function, so the flag lands there.
    fn note_identifier(&mut self, plan_id: usize, name: &str) {
        if name != "arguments" {
            return;
        }
        let mut current = Some(plan_id);
        while let Some(id) = current {
            if !self.functions[id].is_arrow {
                self.functions[id].uses_arguments = true;
                return;
            }
            current = self.functions[id].parent;
        }
    }

    /// Walks an assignment target's object and computed key, which may contain
    /// function expressions or string literals of their own.
    fn scan_target(
        &mut self,
        plan_id: usize,
        scope: ScopeId,
        target: &'a SimpleAssignmentTarget<'a>,
    ) -> Result<(), Error> {
        match target {
            SimpleAssignmentTarget::StaticMemberExpression(access) => {
                self.add_string(access.property.name.as_str().to_string());
                self.scan_expression(plan_id, scope, &access.object)?;
            }
            SimpleAssignmentTarget::ComputedMemberExpression(member) => {
                self.scan_expression(plan_id, scope, &member.object)?;
                self.scan_expression(plan_id, scope, &member.expression)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// The static name of a class member, which must be a plain identifier or a
/// string literal for the class to be lowered.
fn class_member_name<'a>(key: &'a PropertyKey<'a>) -> Option<&'a str> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.as_str()),
        PropertyKey::StringLiteral(lit) => lit.value.as_str(),
        _ => None,
    }
}

/// A parameter list: the declared parameters and the `...rest` name, if any.
struct Params<'a> {
    list: Vec<ParamPlan<'a>>,
    rest: Option<&'a BindingPattern<'a>>,
}

fn collect_params<'a>(params: &'a FormalParameters<'a>) -> Result<Params<'a>, Error> {
    let mut out = Vec::new();
    for param in &params.items {
        let pattern = match &param.pattern {
            BindingPattern::BindingIdentifier(id) => {
                out.push(ParamPlan {
                    name: id.name.as_str(),
                    pattern: None,
                    init: param.initializer.as_deref(),
                });
                continue;
            }
            pattern => pattern,
        };
        out.push(ParamPlan {
            name: "",
            pattern: Some(pattern),
            init: param.initializer.as_deref(),
        });
    }
    let rest = params.rest.as_ref().map(|rest| &rest.rest.argument);
    Ok(Params { list: out, rest })
}

/// Every name a binding pattern binds, in source order.
fn collect_pattern_names<'a>(pattern: &'a BindingPattern<'a>, out: &mut Vec<&'a str>) {
    match pattern {
        BindingPattern::BindingIdentifier(id) => out.push(id.name.as_str()),
        BindingPattern::AssignmentPattern(assignment) => {
            collect_pattern_names(&assignment.left, out);
        }
        BindingPattern::ObjectPattern(object) => {
            for property in &object.properties {
                collect_pattern_names(&property.value, out);
            }
            if let Some(rest) = &object.rest {
                collect_pattern_names(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(array) => {
            for element in array.elements.iter().flatten() {
                collect_pattern_names(element, out);
            }
            if let Some(rest) = &array.rest {
                collect_pattern_names(&rest.argument, out);
            }
        }
    }
}

/// The name a function declaration binds, or an error for an anonymous one.
fn function_name<'a>(func: &'a Function<'a>) -> Result<&'a str, Error> {
    func.id
        .as_ref()
        .map(|id| id.name.as_str())
        .ok_or_else(|| Error::Unsupported("function declaration without a name".to_string()))
}

/// The name a class declaration binds, or an error for an anonymous one.
fn class_name<'a>(class: &'a Class<'a>) -> Result<&'a str, Error> {
    class
        .id
        .as_ref()
        .map(|id| id.name.as_str())
        .ok_or_else(|| Error::Unsupported("class declaration without a name".to_string()))
}

/// The names a `var`/`let`/`const` declaration binds.
fn declared_names<'a>(decl: &'a VariableDeclaration<'a>) -> Vec<&'a str> {
    let mut names = Vec::with_capacity(decl.declarations.len());
    for declarator in &decl.declarations {
        collect_pattern_names(&declarator.id, &mut names);
    }
    names
}

/// The name an import or export names a binding by.
fn export_name<'a>(name: &'a ModuleExportName<'a>) -> Result<&'a str, Error> {
    match name {
        ModuleExportName::IdentifierName(id) => Ok(id.name.as_str()),
        ModuleExportName::IdentifierReference(id) => Ok(id.name.as_str()),
        ModuleExportName::StringLiteral(lit) => Ok(intern(&lit.value.display().to_string())),
    }
}

#[cfg(test)]
mod tests {
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    use super::build_program_plan;
    use crate::plan::{DEFAULT_BINDING, ImportKind, ImportRequest, NAMESPACE_BINDING, Program};

    /// Plans `source` as the module `/tmp/dir/mod.mjs`.
    fn with_plan<R>(source: &str, f: impl FnOnce(&Program<'_>) -> R) -> R {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let program = build_program_plan(&parsed.program, true, Some("/tmp/dir/mod.mjs"))
            .expect("plan failed");
        f(&program)
    }

    fn request<'a>(program: &'a Program<'a>) -> &'a ImportRequest<'a> {
        let mut requests: Vec<&'a ImportRequest<'a>> = program.requests.values().collect();
        assert_eq!(requests.len(), 1);
        requests.pop().unwrap()
    }

    #[test]
    fn a_module_keeps_its_path_and_directory() {
        with_plan("export const a = 1;", |program| {
            assert_eq!(program.module_path, Some("/tmp/dir/mod.mjs"));
            assert_eq!(program.module_dir, Some("/tmp/dir"));
        });
    }

    #[test]
    fn a_script_has_no_module_state() {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, "var a = 1;", SourceType::script()).parse();
        let program = build_program_plan(&parsed.program, false, Some("/tmp/dir/mod.mjs")).unwrap();
        assert_eq!(program.module_path, None);
        assert!(program.exports.is_empty());
        assert!(program.imports.is_empty());
        assert!(program.requests.is_empty());
        let scope = program.scope(program.module_scope());
        assert!(!scope.bindings.contains_key(NAMESPACE_BINDING));
    }

    #[test]
    fn a_module_binds_its_namespace() {
        with_plan("export const a = 1;", |program| {
            let scope = program.scope(program.module_scope());
            assert!(scope.bindings.contains_key(NAMESPACE_BINDING));
        });
    }

    #[test]
    fn a_declaration_export_records_the_local_name() {
        with_plan("export const a = 1;", |program| {
            assert_eq!(program.exports.get("a"), Some(&vec!["a"]));
        });
    }

    #[test]
    fn an_aliased_export_records_both_names() {
        with_plan(
            "const local = 1;\nexport { local, local as alias };",
            |program| {
                assert_eq!(program.exports.get("local"), Some(&vec!["local", "alias"]));
            },
        );
    }

    #[test]
    fn an_exported_function_and_class_are_recorded() {
        with_plan("export function f() {}\nexport class C {}", |program| {
            assert_eq!(program.exports.get("f"), Some(&vec!["f"]));
            assert_eq!(program.exports.get("C"), Some(&vec!["C"]));
        });
    }

    #[test]
    fn a_default_expression_export_uses_the_default_binding() {
        with_plan("export default 41 + 1;", |program| {
            assert_eq!(program.exports.get(DEFAULT_BINDING), Some(&vec!["default"]));
        });
    }

    #[test]
    fn a_named_default_function_exports_its_own_name() {
        with_plan("export default function named() {}", |program| {
            assert_eq!(program.exports.get("named"), Some(&vec!["default"]));
        });
    }

    #[test]
    fn an_anonymous_default_declaration_uses_the_default_binding() {
        with_plan("export default function () {}", |program| {
            assert_eq!(program.exports.get(DEFAULT_BINDING), Some(&vec!["default"]));
        });
    }

    #[test]
    fn a_named_import_is_a_constant_read_through() {
        with_plan("import { x as y } from './m.mjs';", |program| {
            let import = program.imports.get("y").expect("missing import");
            assert_eq!(import.name, "x");
            let scope = program.scope(program.module_scope());
            assert!(scope.consts.contains("y"));
            assert!(scope.bindings.contains_key(import.namespace));
        });
    }

    #[test]
    fn a_default_import_reads_the_default_name() {
        with_plan("import d from './m.mjs';", |program| {
            assert_eq!(program.imports.get("d").unwrap().name, "default");
        });
    }

    #[test]
    fn a_namespace_import_is_a_plain_binding() {
        with_plan("import * as ns from './m.mjs';", |program| {
            assert!(!program.imports.contains_key("ns"));
            let scope = program.scope(program.module_scope());
            assert!(scope.consts.contains("ns"));
            match &request(program).kind {
                ImportKind::Import(locals) => assert_eq!(locals.as_slice(), &["ns"]),
                other => panic!("unexpected kind: {other:?}"),
            }
        });
    }

    #[test]
    fn a_side_effect_import_binds_nothing() {
        with_plan("import './m.mjs';", |program| {
            assert!(program.imports.is_empty());
            match &request(program).kind {
                ImportKind::Import(locals) => assert!(locals.is_empty()),
                other => panic!("unexpected kind: {other:?}"),
            }
        });
    }

    #[test]
    fn a_re_export_records_its_pairs() {
        with_plan(
            "export { a as b } from './m.mjs';",
            |program| match &request(program).kind {
                ImportKind::Reexports(pairs) => {
                    assert_eq!(pairs.as_slice(), &[("a", "b")]);
                }
                other => panic!("unexpected kind: {other:?}"),
            },
        );
    }

    #[test]
    fn export_star_records_all_and_its_named_form() {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, "export * from './m.mjs';", SourceType::mjs()).parse();
        let program = build_program_plan(&parsed.program, true, Some("/tmp/mod.mjs")).unwrap();
        assert!(matches!(request(&program).kind, ImportKind::All));

        let allocator = Allocator::default();
        let parsed = Parser::new(
            &allocator,
            "export * as ns from './m.mjs';",
            SourceType::mjs(),
        )
        .parse();
        let program = build_program_plan(&parsed.program, true, Some("/tmp/mod.mjs")).unwrap();
        match &request(&program).kind {
            ImportKind::NamespaceAs(name) => assert_eq!(name.to_string(), "ns"),
            other => panic!("unexpected kind: {other:?}"),
        }
    }

    #[test]
    fn module_statements_register_their_strings() {
        with_plan(
            "import { x } from './m.mjs';\nexport const y = x;",
            |program| {
                for text in ["/tmp/dir/mod.mjs", "/tmp/dir", "./m.mjs", "x", "y"] {
                    assert!(
                        program.strings.iter().any(|string| string == text),
                        "missing string literal {text:?}"
                    );
                }
            },
        );
    }

    #[test]
    fn an_anonymous_module_gets_the_anonymous_path() {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, "export const a = 1;", SourceType::mjs()).parse();
        let program = build_program_plan(&parsed.program, true, None).unwrap();
        assert_eq!(program.module_path, Some(crate::plan::ANONYMOUS_MODULE));
    }
}
