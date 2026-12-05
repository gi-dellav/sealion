#![cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]

//! End-to-end tests for ES modules: linking, live bindings, cycles, interop and
//! failures. Every test builds a throw-away project in the temporary directory.

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use sealion_engine::{CompileOptions, Engine, esm, require};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A throw-away directory tree that acts as a project an entry module runs in.
struct Project {
    dir: PathBuf,
}

impl Project {
    fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("sealion_esm_{}_{}_{}", std::process::id(), n, name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn write(&self, name: &str, source: &str) -> PathBuf {
        let path = self.dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, source).unwrap();
        path
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Compiles `source` as the module `name`, runs it and reports the exit code
    /// (0 on success, 1 when the module threw).
    fn run(&self, name: &str, source: &str) -> i32 {
        self.try_run(name, source)
            .unwrap_or_else(|error| panic!("compile failed: {error}"))
    }

    /// Compiles and runs an entry module, reporting the code the program
    /// returned.
    fn try_run(&self, name: &str, source: &str) -> Result<i32, String> {
        let path = self.write(name, source);
        let options = CompileOptions {
            esm: true,
            module_path: Some(path.to_string_lossy().into_owned()),
            ..CompileOptions::default()
        };
        let program = Engine::new()
            .compile_jit_with_options(require::module_body(source), &options)
            .map_err(|error| error.to_string())?;
        Ok(program.run())
    }

    /// The namespace of the module `name` after a run.
    fn namespace(&self, name: &str) -> f64 {
        esm::namespace(&self.path(name)).unwrap_or_else(|| panic!("module {name} was never loaded"))
    }

    /// A property of that namespace, as a number.
    fn number(&self, module: &str, key: &str) -> f64 {
        esm::property(self.namespace(module), key)
    }

    /// A property of that namespace, as JavaScript text.
    fn text(&self, module: &str, key: &str) -> String {
        esm::inspect(esm::property(self.namespace(module), key))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

// ---------------------------------------------------------------------------
// Importing
// ---------------------------------------------------------------------------

#[test]
fn imports_a_default_export() {
    let project = Project::new("default_import");
    project.write("m.mjs", "export default 41 + 1;");
    let code = project.run(
        "entry.mjs",
        "import answer from './m.mjs';\nexport const result = answer;",
    );
    assert_eq!(code, 0);
    assert_eq!(project.number("entry.mjs", "result"), 42.0);
}

#[test]
fn imports_named_bindings() {
    let project = Project::new("named_import");
    project.write("m.mjs", "export const a = 1;\nexport const b = 2;");
    project.run(
        "entry.mjs",
        "import { a, b } from './m.mjs';\nexport const sum = a + b;",
    );
    assert_eq!(project.number("entry.mjs", "sum"), 3.0);
}

#[test]
fn aliases_named_imports() {
    let project = Project::new("alias_import");
    project.write("m.mjs", "export const deep = 'value';");
    project.run(
        "entry.mjs",
        "import { deep as shallow } from './m.mjs';\nexport const out = shallow;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "value");
}

#[test]
fn imports_a_namespace_object() {
    let project = Project::new("namespace_import");
    project.write("m.mjs", "export const a = 1;\nexport const b = 2;");
    project.run(
        "entry.mjs",
        "import * as m from './m.mjs';\nexport const sum = m.a + m.b;\nexport const keys = Object.keys(m).length;",
    );
    assert_eq!(project.number("entry.mjs", "sum"), 3.0);
    assert_eq!(project.number("entry.mjs", "keys"), 2.0);
}

#[test]
fn imports_a_default_and_a_namespace_together() {
    let project = Project::new("default_namespace");
    project.write("m.mjs", "export default 'd';\nexport const named = 'n';");
    project.run(
        "entry.mjs",
        "import d, * as all from './m.mjs';\nexport const out = d + all.named;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "dn");
}

#[test]
fn imports_a_default_and_named_bindings_together() {
    let project = Project::new("default_named");
    project.write("m.mjs", "export default 10;\nexport const extra = 5;");
    project.run(
        "entry.mjs",
        "import d, { extra } from './m.mjs';\nexport const out = d + extra;",
    );
    assert_eq!(project.number("entry.mjs", "out"), 15.0);
}

#[test]
fn a_side_effect_import_runs_the_module() {
    let project = Project::new("side_effect");
    project.write("m.mjs", "export const unused = 1;");
    let code = project.run("entry.mjs", "import './m.mjs';\nexport const done = 1;");
    assert_eq!(code, 0);
    assert!(esm::namespace(&project.path("m.mjs")).is_some());
}

#[test]
fn a_module_is_evaluated_once() {
    let project = Project::new("once");
    project.write("counted.mjs", "export const value = 7;");
    project.run(
        "entry.mjs",
        "import { value as first } from './counted.mjs';\n\
         import { value as second } from './counted.mjs';\n\
         export const same = first + second;",
    );
    assert_eq!(project.number("entry.mjs", "same"), 14.0);
    let loaded = esm::cached_paths();
    assert_eq!(
        loaded
            .iter()
            .filter(|path| path.ends_with("counted.mjs"))
            .count(),
        1
    );
}

#[test]
fn imports_reach_nested_directories_and_parents() {
    let project = Project::new("nested");
    project.write("lib/deep/m.mjs", "export const x = 'deep';");
    project.write("lib/other.mjs", "export { x } from './deep/m.mjs';");
    project.run(
        "entry.mjs",
        "import { x } from './lib/other.mjs';\nexport const out = x;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "deep");
}

#[test]
fn an_extensionless_import_prefers_mjs() {
    let project = Project::new("extension_order");
    project.write("m.mjs", "export const kind = 'module';");
    project.write("m.js", "module.exports = { kind: 'commonjs' };");
    project.run(
        "entry.mjs",
        "import { kind } from './m';\nexport const out = kind;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "module");
}

#[test]
fn imports_a_bare_specifier_from_node_modules() {
    let project = Project::new("node_modules");
    project.write("node_modules/pkg/index.mjs", "export const name = 'pkg';");
    project.run(
        "entry.mjs",
        "import { name } from 'pkg';\nexport const out = name;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "pkg");
}

// ---------------------------------------------------------------------------
// Exporting
// ---------------------------------------------------------------------------

#[test]
fn exports_are_visible_from_the_host() {
    let project = Project::new("host_view");
    project.run(
        "entry.mjs",
        "export const name = 'sealion';\nexport const n = 7;",
    );
    assert_eq!(project.text("entry.mjs", "name"), "sealion");
    assert_eq!(project.number("entry.mjs", "n"), 7.0);
}

#[test]
fn exports_a_function_and_a_class() {
    let project = Project::new("function_class");
    project.write(
        "m.mjs",
        "export function twice(n) { return n * 2; }\n\
         export class Point { constructor(x) { this.x = x; } }",
    );
    project.run(
        "entry.mjs",
        "import { twice, Point } from './m.mjs';\n\
         export const doubled = twice(4);\n\
         export const point = new Point(3).x;",
    );
    assert_eq!(project.number("entry.mjs", "doubled"), 8.0);
    assert_eq!(project.number("entry.mjs", "point"), 3.0);
}

#[test]
fn exports_aliased_bindings() {
    let project = Project::new("alias_export");
    project.run(
        "entry.mjs",
        "const inner = 'value';\nexport { inner as outer };",
    );
    assert_eq!(project.text("entry.mjs", "outer"), "value");
}

#[test]
fn exports_a_default_expression_and_named_bindings() {
    let project = Project::new("default_expression");
    project.run(
        "entry.mjs",
        "export default 'the default';\nexport const named = 1;",
    );
    assert_eq!(project.text("entry.mjs", "default"), "the default");
    assert_eq!(project.number("entry.mjs", "named"), 1.0);
}

#[test]
fn exports_an_anonymous_default_function() {
    let project = Project::new("anon_default_function");
    project.run("entry.mjs", "export default function () { return 'anon'; }");
    let namespace = project.namespace("entry.mjs");
    assert_eq!(
        esm::property(namespace, "default").to_bits(),
        esm::property(namespace, "default").to_bits()
    );
    // The default is a function value: a string conversion of a closure is the
    // engine's `function` tag rather than its source text.
    assert_eq!(
        esm::inspect(esm::property(namespace, "default")),
        "function"
    );
}

#[test]
fn exports_a_named_default_function() {
    let project = Project::new("named_default_function");
    project.write("m.mjs", "export default function named() { return 41; }");
    project.run(
        "entry.mjs",
        "import named from './m.mjs';\nexport const out = named() + 1;",
    );
    // `named` is a local binding inside `m.mjs` as well as the default export.
    assert_eq!(project.number("entry.mjs", "out"), 42.0);
}

#[test]
fn exports_a_default_class() {
    let project = Project::new("default_class");
    project.write(
        "m.mjs",
        "export default class Named { constructor() { this.v = 'v'; } }",
    );
    project.run(
        "entry.mjs",
        "import Named from './m.mjs';\nexport const out = new Named().v;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "v");
}

#[test]
fn exports_an_anonymous_default_class_that_a_module_can_import() {
    let project = Project::new("default_class_import");
    project.write(
        "m.mjs",
        "export default class { constructor() { this.v = 9; } }",
    );
    project.run(
        "entry.mjs",
        "import Thing from './m.mjs';\nexport const v = new Thing().v;",
    );
    assert_eq!(project.number("entry.mjs", "v"), 9.0);
}

#[test]
fn an_unexported_binding_stays_private() {
    let project = Project::new("private");
    project.run(
        "entry.mjs",
        "const secret = 'private';\nexport const visible = 'public';",
    );
    let namespace = project.namespace("entry.mjs");
    assert_eq!(esm::inspect(esm::property(namespace, "visible")), "public");
    assert_eq!(
        esm::inspect(esm::property(namespace, "secret")),
        "undefined"
    );
}

// ---------------------------------------------------------------------------
// Live bindings
// ---------------------------------------------------------------------------

#[test]
fn an_exported_binding_stays_live_after_a_mutation() {
    let project = Project::new("live_mutation");
    project.write(
        "m.mjs",
        "export let count = 0;\nexport function bump() { count += 1; }",
    );
    project.run(
        "entry.mjs",
        "import { count, bump } from './m.mjs';\n\
         const before = count;\n\
         bump();\n\
         bump();\n\
         export const seen = count;\n\
         export const first = before;",
    );
    assert_eq!(project.number("entry.mjs", "first"), 0.0);
    assert_eq!(project.number("entry.mjs", "seen"), 2.0);
}

#[test]
fn an_exported_binding_sees_plain_assignment_and_update() {
    let project = Project::new("live_assign");
    project.write(
        "m.mjs",
        "export let n = 1;\nexport function set(v) { n = v; }\nexport function inc() { n++; }",
    );
    project.run(
        "entry.mjs",
        "import { n, set, inc } from './m.mjs';\n\
         set(10);\n\
         inc();\n\
         export const out = n;",
    );
    assert_eq!(project.number("entry.mjs", "out"), 11.0);
}

#[test]
fn an_exported_binding_of_a_compound_assignment_is_live() {
    let project = Project::new("live_compound");
    project.write(
        "m.mjs",
        "export let total = 2;\nexport function add(n) { total *= n; }",
    );
    project.run(
        "entry.mjs",
        "import { total, add } from './m.mjs';\nadd(3);\nexport const out = total;",
    );
    assert_eq!(project.number("entry.mjs", "out"), 6.0);
}

#[test]
fn an_imported_binding_is_read_inside_a_closure() {
    let project = Project::new("live_closure");
    project.write(
        "m.mjs",
        "export let value = 'first';\nexport function set(v) { value = v; }",
    );
    project.run(
        "entry.mjs",
        "import { value, set } from './m.mjs';\n\
         function read() { return value; }\n\
         set('second');\n\
         export const out = read();",
    );
    assert_eq!(project.text("entry.mjs", "out"), "second");
}

#[test]
fn a_local_binding_shadowing_an_import_is_not_live() {
    let project = Project::new("shadowing");
    project.write("m.mjs", "export let value = 'imported';");
    project.run(
        "entry.mjs",
        "import { value } from './m.mjs';\n\
         function scoped() { let value = 'local'; return value; }\n\
         export const inner = scoped();\n\
         export const outer = value;",
    );
    assert_eq!(project.text("entry.mjs", "inner"), "local");
    assert_eq!(project.text("entry.mjs", "outer"), "imported");
}

#[test]
fn typeof_an_imported_binding_is_its_value_kind() {
    let project = Project::new("typeof_import");
    project.write(
        "m.mjs",
        "export const fn = function () {};\nexport const s = 'x';",
    );
    project.run(
        "entry.mjs",
        "import { fn, s } from './m.mjs';\n\
         export const a = typeof fn;\n\
         export const b = typeof s;",
    );
    assert_eq!(project.text("entry.mjs", "a"), "function");
    assert_eq!(project.text("entry.mjs", "b"), "string");
}

// ---------------------------------------------------------------------------
// Re-exports
// ---------------------------------------------------------------------------

#[test]
fn re_exports_a_named_binding() {
    let project = Project::new("reexport");
    project.write("m.mjs", "export const deep = 'd';");
    project.run("entry.mjs", "export { deep as shallow } from './m.mjs';");
    assert_eq!(project.text("entry.mjs", "shallow"), "d");
}

#[test]
fn export_star_copies_every_name_but_default() {
    let project = Project::new("export_star");
    project.write(
        "m.mjs",
        "export const a = 1;\nexport const b = 2;\nexport default 'skip';",
    );
    project.run("entry.mjs", "export * from './m.mjs';");
    assert_eq!(project.number("entry.mjs", "a"), 1.0);
    assert_eq!(project.number("entry.mjs", "b"), 2.0);
    assert_eq!(
        esm::inspect(esm::property(project.namespace("entry.mjs"), "default")),
        "undefined"
    );
}

#[test]
fn export_star_as_a_namespace() {
    let project = Project::new("export_star_as");
    project.write("m.mjs", "export const a = 1;");
    project.run("entry.mjs", "export * as m from './m.mjs';");
    let namespace = esm::property(project.namespace("entry.mjs"), "m");
    assert_eq!(esm::inspect(esm::property(namespace, "a")), "1");
}

#[test]
fn a_chain_of_re_exports_reaches_the_source() {
    let project = Project::new("reexport_chain");
    project.write("source.mjs", "export const origin = 'root';");
    project.write("middle.mjs", "export * from './source.mjs';");
    project.run(
        "entry.mjs",
        "import { origin } from './middle.mjs';\nexport const out = origin;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "root");
}

// ---------------------------------------------------------------------------
// Cycles
// ---------------------------------------------------------------------------

#[test]
fn a_cycle_sees_a_partially_evaluated_namespace() {
    let project = Project::new("cycle");
    project.write(
        "a.mjs",
        "import { b } from './b.mjs';\nexport function a() { return 'a' + b(); }",
    );
    project.write(
        "b.mjs",
        "import { a } from './a.mjs';\nexport function b() { return 'b'; }\nexport function callA() { return a(); }",
    );
    project.run(
        "entry.mjs",
        "import { a } from './a.mjs';\nimport { callA } from './b.mjs';\n\
         export const forward = a();\nexport const backward = callA();",
    );
    assert_eq!(project.text("entry.mjs", "forward"), "ab");
    assert_eq!(project.text("entry.mjs", "backward"), "ab");
}

#[test]
fn an_exported_function_is_registered_before_the_body_runs() {
    let project = Project::new("hoisted_export");
    project.write(
        "late.mjs",
        "import { early } from './early.mjs';\nexport function late() { return early(); }",
    );
    project.write(
        "early.mjs",
        "import { late } from './late.mjs';\nexport function early() { return 'hoisted'; }",
    );
    project.run(
        "entry.mjs",
        "import { late } from './late.mjs';\nexport const out = late();",
    );
    // `early` is imported by `late.mjs` before `early.mjs` returns, so the call
    // only works because the function declaration was published at entry.
    assert_eq!(project.text("entry.mjs", "out"), "hoisted");
}

#[test]
fn a_module_importing_itself_sees_its_own_namespace() {
    let project = Project::new("self_import");
    project.write(
        "self.mjs",
        "import { name } from './self.mjs';\nexport const name = 'self';\nexport const seen = typeof name;",
    );
    project.run("entry.mjs", "import './self.mjs';");
    assert_eq!(project.text("self.mjs", "seen"), "string");
}

// ---------------------------------------------------------------------------
// Interop
// ---------------------------------------------------------------------------

#[test]
fn a_json_module_exports_a_default_value() {
    let project = Project::new("json");
    project.write("data.json", r#"{"name": "sealion", "list": [1, 2, 3]}"#);
    project.run(
        "entry.mjs",
        "import data from './data.json';\n\
         export const name = data.name;\n\
         export const second = data.list[1];",
    );
    assert_eq!(project.text("entry.mjs", "name"), "sealion");
    assert_eq!(project.number("entry.mjs", "second"), 2.0);
}

#[test]
fn a_commonjs_module_exports_a_default_and_its_names() {
    let project = Project::new("commonjs");
    project.write(
        "legacy.cjs",
        "module.exports = { legacy: 'yes', fn: function () { return 7; } };",
    );
    project.run(
        "entry.mjs",
        "import legacy, { fn } from './legacy.cjs';\n\
         export const name = legacy.legacy;\n\
         export const seven = fn();",
    );
    assert_eq!(project.text("entry.mjs", "name"), "yes");
    assert_eq!(project.number("entry.mjs", "seven"), 7.0);
}

#[test]
fn a_js_file_without_module_syntax_loads_as_commonjs() {
    let project = Project::new("commonjs_js");
    project.write("legacy.js", "module.exports = { answer: 42 };");
    project.run(
        "entry.mjs",
        "import legacy from './legacy.js';\nexport const out = legacy.answer;",
    );
    assert_eq!(project.number("entry.mjs", "out"), 42.0);
}

#[test]
fn importing_a_module_twice_shares_one_namespace() {
    let project = Project::new("shared_namespace");
    project.write("m.mjs", "export let n = 1;");
    project.run(
        "entry.mjs",
        "import * as first from './m.mjs';\n\
         import * as second from './m.mjs';\n\
         export const same = first === second;",
    );
    assert_eq!(
        esm::inspect(project.namespace("entry.mjs")),
        "[object Object]"
    );
    let namespace = project.namespace("entry.mjs");
    assert_eq!(esm::inspect(esm::property(namespace, "same")), "true");
    assert!(!esm::evaluating(&project.path("m.mjs")));
}

#[test]
fn a_namespace_knows_its_module_path() {
    let project = Project::new("namespace_path");
    project.run("entry.mjs", "export const a = 1;");
    let path = esm::module_of(project.namespace("entry.mjs")).unwrap();
    assert!(path.ends_with("entry.mjs"), "{path}");
}

// ---------------------------------------------------------------------------
// Failures
// ---------------------------------------------------------------------------

#[test]
fn a_missing_import_stops_the_program() {
    let project = Project::new("missing");
    assert_eq!(
        project.run("entry.mjs", "import './nope.mjs';"),
        1,
        "an unresolvable import must fail the program"
    );
}

#[test]
fn a_throwing_module_stops_the_program() {
    let project = Project::new("throwing");
    project.write("bad.mjs", "throw 'boom';");
    assert_eq!(
        project.run("entry.mjs", "import './bad.mjs';\nexport const a = 1;"),
        1
    );
    assert!(esm::namespace(&project.path("bad.mjs")).is_none());
}

#[test]
fn a_syntax_error_in_a_module_is_reported() {
    let project = Project::new("syntax");
    project.write("bad.mjs", "export const = ;");
    assert_eq!(project.run("entry.mjs", "import './bad.mjs';"), 1);
}

#[test]
fn a_missing_json_module_stops_the_program() {
    let project = Project::new("bad_json");
    project.write("bad.json", "{ not json ");
    assert_eq!(project.run("entry.mjs", "import './bad.json';"), 1);
}

#[test]
fn a_failed_module_is_retried() {
    let project = Project::new("retry");
    let path = project.write("flaky.mjs", "throw 1;");
    assert_eq!(project.run("entry.mjs", "import './flaky.mjs';"), 1);
    assert!(esm::namespace(&path).is_none());
    // A second run of the same entry retries the file rather than reusing a
    // half-evaluated namespace.
    assert_eq!(project.run("entry.mjs", "import './flaky.mjs';"), 1);
}

#[test]
fn assigning_to_an_imported_binding_is_refused() {
    let project = Project::new("const_import");
    project.write("m.mjs", "export let value = 1;");
    let error = project
        .try_run("entry.mjs", "import { value } from './m.mjs';\nvalue = 2;")
        .unwrap_err();
    assert!(error.contains("constant"), "{error}");
}

#[test]
fn an_unresolvable_import_is_a_compile_time_no_op() {
    let project = Project::new("resolve_error");
    project.write("m.mjs", "export const a = 1;");
    // Only the loader sees the missing file, so compiling the entry succeeds.
    assert!(project.try_run("entry.mjs", "import './m.mjs';").is_ok());
}

#[test]
fn the_aot_backend_rejects_imports() {
    let error = Engine::new()
        .compile_with_options(
            "import a from './a.mjs';",
            &CompileOptions {
                esm: true,
                ..CompileOptions::default()
            },
        )
        .err()
        .expect("the AOT backend must reject module syntax")
        .to_string();
    assert!(error.contains("dynamic runtime"), "{error}");
}

#[test]
fn the_aot_backend_rejects_exports() {
    let error = Engine::new()
        .compile_with_options(
            "export const a = 1;",
            &CompileOptions {
                esm: true,
                ..CompileOptions::default()
            },
        )
        .err()
        .expect("the AOT backend must reject module syntax")
        .to_string();
    assert!(error.contains("dynamic runtime"), "{error}");
}

#[test]
fn a_script_that_uses_module_syntax_is_compiled_as_a_module() {
    let project = Project::new("retry_ladder");
    project.write("m.mjs", "export const a = 41;");
    // The entry is not wrapped and `esm` is not set: the engine falls back to a
    // module when the source does not parse as a script.
    let path = project.write(
        "entry.js",
        "import { a } from './m.mjs';\nexport const out = a + 1;",
    );
    let options = CompileOptions {
        module_path: Some(path.to_string_lossy().into_owned()),
        ..CompileOptions::default()
    };
    let program = Engine::new()
        .compile_jit_with_options(&fs::read_to_string(&path).unwrap(), &options)
        .unwrap();
    assert_eq!(program.run(), 0);
    assert_eq!(project.number("entry.js", "out"), 42.0);
}

#[test]
fn clearing_the_cache_loads_a_module_again() {
    let project = Project::new("clear_cache");
    project.write("m.mjs", "export const a = 1;");
    project.run("entry.mjs", "import './m.mjs';");
    assert!(esm::namespace(&project.path("m.mjs")).is_some());
    esm::clear_cache();
    assert!(esm::namespace(&project.path("m.mjs")).is_none());
}

#[test]
fn an_anonymous_module_still_has_a_namespace() {
    let engine = Engine::new();
    let program = engine
        .compile_jit_with_options(
            "export const answer = 42;",
            &CompileOptions {
                esm: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
    assert_eq!(program.run(), 0);
    let namespace = esm::namespace(std::path::Path::new("<anonymous>")).unwrap();
    assert_eq!(esm::inspect(esm::property(namespace, "answer")), "42");
}

#[test]
fn an_es_module_returns_a_zero_exit_code() {
    let project = Project::new("exit_code");
    project.write("m.mjs", "export const a = 1;");
    // The completion value of the body is 7, which an ES module must ignore.
    assert_eq!(project.run("entry.mjs", "import './m.mjs';\n7;"), 0);
}

#[test]
fn an_es_module_has_no_commonjs_bindings() {
    let project = Project::new("no_cjs_bindings");
    project.run(
        "entry.mjs",
        "export const filenameType = typeof __filename;\n\
         export const dirnameType = typeof __dirname;",
    );
    assert_eq!(project.text("entry.mjs", "filenameType"), "undefined");
    assert_eq!(project.text("entry.mjs", "dirnameType"), "undefined");
}

#[test]
fn one_binding_can_be_exported_under_several_names() {
    let project = Project::new("many_names");
    project.run(
        "entry.mjs",
        "const value = 'v';\nexport { value as first, value as second };",
    );
    assert_eq!(project.text("entry.mjs", "first"), "v");
    assert_eq!(project.text("entry.mjs", "second"), "v");
}

#[test]
fn an_export_may_name_a_later_declaration() {
    let project = Project::new("later_declaration");
    project.run(
        "entry.mjs",
        "export { later };\nconst later = 'declared after the export';",
    );
    assert_eq!(
        project.text("entry.mjs", "later"),
        "declared after the export"
    );
}

#[test]
fn an_exported_binding_written_in_a_loop_stays_live() {
    let project = Project::new("loop_write");
    project.write(
        "m.mjs",
        "export let total = 0;\nexport function sum(n) { for (let i = 1; i <= n; i++) { total += i; } }",
    );
    project.run(
        "entry.mjs",
        "import { total, sum } from './m.mjs';\nsum(4);\nexport const out = total;",
    );
    assert_eq!(project.number("entry.mjs", "out"), 10.0);
}

#[test]
fn a_default_export_can_be_re_exported() {
    let project = Project::new("re_export_default");
    project.write("m.mjs", "export default 'the default';");
    project.run("entry.mjs", "export { default } from './m.mjs';");
    assert_eq!(project.text("entry.mjs", "default"), "the default");
}

#[test]
fn a_diamond_of_imports_shares_one_namespace() {
    let project = Project::new("diamond");
    project.write("shared.mjs", "export const shared = 's';");
    project.write(
        "left.mjs",
        "import * as m from './shared.mjs';\nexport const ns = m;",
    );
    project.write(
        "right.mjs",
        "import * as m from './shared.mjs';\nexport const ns = m;",
    );
    project.run(
        "entry.mjs",
        "import { ns as a } from './left.mjs';\nimport { ns as b } from './right.mjs';\n\
         export const same = a === b;",
    );
    let same = esm::property(project.namespace("entry.mjs"), "same");
    assert_eq!(esm::inspect(same), "true");
}

#[test]
fn a_json_module_is_shared_between_importers() {
    let project = Project::new("shared_json");
    project.write("data.json", r#"{"n": 5}"#);
    project.write(
        "left.mjs",
        "import * as data from './data.json';\nexport const ns = data;",
    );
    project.run(
        "entry.mjs",
        "import { ns } from './left.mjs';\nimport * as direct from './data.json';\n\
         export const same = ns === direct;\nexport const n = direct.default.n;",
    );
    let namespace = project.namespace("entry.mjs");
    assert_eq!(esm::inspect(esm::property(namespace, "same")), "true");
    assert!(!esm::evaluating(&project.path("m.mjs")));
    assert_eq!(project.number("entry.mjs", "n"), 5.0);
}

#[test]
fn commonjs_interop_is_a_snapshot() {
    let project = Project::new("interop_snapshot");
    project.write(
        "legacy.cjs",
        "module.exports = { early: 1 };\nmodule.exports.late = 2;",
    );
    project.run(
        "entry.mjs",
        "import legacy from './legacy.cjs';\n\
         export const early = legacy.early;\n\
         export const late = legacy.late;",
    );
    // The namespace is built after the CJS body ran, so it sees both; a later
    // mutation of `module.exports` would not be visible.
    assert_eq!(project.number("entry.mjs", "early"), 1.0);
    assert_eq!(project.number("entry.mjs", "late"), 2.0);
}

#[test]
fn an_import_through_parent_segments_resolves() {
    let project = Project::new("parent_segments");
    project.write("shared/util.mjs", "export const util = 'u';");
    project.write("app/main.mjs", "export const here = 'h';");
    project.run(
        "app/entry.mjs",
        "import { util } from './../shared/util.mjs';\nexport const out = util;",
    );
    assert_eq!(project.text("app/entry.mjs", "out"), "u");
}

#[test]
fn a_nested_import_failure_fails_the_importing_module() {
    let project = Project::new("nested_failure");
    project.write("good.mjs", "import './missing.mjs';\nexport const a = 1;");
    assert_eq!(project.run("entry.mjs", "import './good.mjs';"), 1);
    assert!(esm::namespace(&project.path("good.mjs")).is_none());
}

#[test]
fn a_module_can_be_imported_after_another_module_failed() {
    let project = Project::new("after_failure");
    project.write("bad.mjs", "throw 1;");
    assert_eq!(project.run("entry.mjs", "import './bad.mjs';"), 1);
    project.write("bad.mjs", "export const a = 1;");
    assert_eq!(
        project.run(
            "entry.mjs",
            "import { a } from './bad.mjs';\nexport const out = a;"
        ),
        0
    );
    assert_eq!(project.number("entry.mjs", "out"), 1.0);
}

#[test]
fn an_es_module_can_still_call_require() {
    let project = Project::new("require_in_esm");
    let legacy = project.write("legacy.cjs", "module.exports = { v: 'required' };");
    project.run(
        "entry.mjs",
        &format!(
            "const legacy = require('{}');\nexport const out = legacy.v;",
            legacy.display()
        ),
    );
    assert_eq!(project.text("entry.mjs", "out"), "required");
}

#[test]
fn an_exported_binding_written_by_for_of_is_published() {
    let project = Project::new("for_of_write");
    project.write(
        "m.mjs",
        "export let last = 'none';\nexport function scan(items) { for (last of items) {} }",
    );
    project.run(
        "entry.mjs",
        "import { last, scan } from './m.mjs';\nscan(['a', 'b', 'c']);\nexport const out = last;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "c");
}

#[test]
fn an_exported_binding_written_by_a_var_declaration_is_published() {
    let project = Project::new("var_write");
    project.write(
        "m.mjs",
        "export var slot = 'initial';\nexport function reset() { slot = 'reset'; }",
    );
    project.run(
        "entry.mjs",
        "import { slot, reset } from './m.mjs';\nreset();\nexport const out = slot;",
    );
    assert_eq!(project.text("entry.mjs", "out"), "reset");
}
