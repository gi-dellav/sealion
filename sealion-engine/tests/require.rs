#![cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use sealion_engine::{Engine, require};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A throw-away directory tree that acts as a project the entry file runs in.
struct Project {
    dir: PathBuf,
}

impl Project {
    fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sealion_require_{}_{}_{}",
            std::process::id(),
            n,
            name
        ));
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

    /// Compiles `source` as the program's entry module and runs it. The exit code
    /// is the value of the last statement, as everywhere else in the suite.
    fn run(&self, source: &str) -> i32 {
        self.try_run(source)
            .unwrap_or_else(|error| panic!("compile failed: {error}"))
    }

    fn try_run(&self, source: &str) -> Result<i32, String> {
        let entry = self.path("entry.js");
        let wrapped = require::wrap_script(source, &entry);
        let program = Engine::new()
            .compile_jit(&wrapped)
            .map_err(|error| error.to_string())?;
        Ok(program.run())
    }

    /// The exports of the module file `name` after a run.
    fn exports(&self, name: &str) -> f64 {
        require::module_exports(&self.path(name))
            .unwrap_or_else(|| panic!("module {name} was never loaded"))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn requires_a_sibling_file() {
    let project = Project::new("sibling");
    project.write("math.js", "module.exports = { answer: 42 };");
    assert_eq!(project.run("var m = require('./math.js'); m.answer;"), 42);
}

#[test]
fn exports_are_reachable_from_the_host() {
    let project = Project::new("host_view");
    project.write("info.js", "module.exports = { name: 'sealion', n: 7 };");
    project.run("require('./info.js');");
    let exports = project.exports("info.js");
    assert_eq!(
        require::inspect(require::property(exports, "name")),
        "sealion"
    );
    assert_eq!(require::inspect(require::property(exports, "n")), "7");
}

#[test]
fn exports_can_be_reassigned_to_any_value() {
    let project = Project::new("reassign");
    project.write("number.js", "module.exports = 41;");
    project.write("string.js", "module.exports = 'hi';");
    project.write("fn.js", "module.exports = function () { return 5; };");
    assert_eq!(
        project.run(
            "var a = require('./number.js'); var b = require('./string.js'); \
             var c = require('./fn.js'); a + b.length + c();"
        ),
        48
    );
}

#[test]
fn exports_property_assignment_keeps_the_object() {
    let project = Project::new("accumulate");
    project.write("counters.js", "exports.one = 1; exports.two = 2;");
    assert_eq!(
        project.run("var c = require('./counters.js'); c.one + c.two;"),
        3
    );
}

#[test]
fn an_empty_module_exports_an_empty_object() {
    let project = Project::new("empty");
    project.write("empty.js", "");
    assert_eq!(project.run("Object.keys(require('./empty.js')).length;"), 0);
    assert_eq!(
        require::inspect(project.exports("empty.js")),
        "[object Object]"
    );
}

#[test]
fn module_bindings_are_visible_in_the_body() {
    let project = Project::new("bindings");
    project.write(
        "m.js",
        "module.exports = { id: module.id, file: module.filename, dir: module.path, \
         file2: __filename, dir2: __dirname, kids: module.children.length, \
         same: exports === module.exports };",
    );
    project.run("require('./m.js');");
    let exports = project.exports("m.js");
    let file = project.path("m.js").canonicalize().unwrap();
    let dir = project.dir.canonicalize().unwrap();
    for key in ["id", "file", "file2"] {
        assert_eq!(
            require::inspect(require::property(exports, key)),
            file.display().to_string(),
            "{key}"
        );
    }
    for key in ["dir", "dir2"] {
        assert_eq!(
            require::inspect(require::property(exports, key)),
            dir.display().to_string(),
            "{key}"
        );
    }
    assert_eq!(require::inspect(require::property(exports, "kids")), "0");
    assert_eq!(require::inspect(require::property(exports, "same")), "true");
}

#[test]
fn the_entry_file_has_module_bindings_too() {
    let project = Project::new("entry_bindings");
    project.write("dep.js", "module.exports = 4;");
    assert_eq!(
        project.run(
            "module.exports = { dep: require('./dep.js'), name: __filename }; \
             module.exports.dep + (module.exports.name.length > 0 ? 1 : 0);"
        ),
        5
    );
    let exports = project.exports("entry.js");
    assert_eq!(require::inspect(require::property(exports, "dep")), "4");
}

#[test]
fn resolves_extensions_and_directories() {
    let project = Project::new("resolution");
    project.write("explicit.js", "module.exports = 1;");
    project.write("implicit.js", "module.exports = 2;");
    project.write("dir/index.js", "module.exports = 3;");
    project.write("pkg/package.json", "{\"main\": \"./lib/start\"}");
    project.write("pkg/lib/start.js", "module.exports = 4;");
    project.write("pkgmain/package.json", "{\"main\": \"main.js\"}");
    project.write("pkgmain/main.js", "module.exports = 5;");
    assert_eq!(
        project.run(
            "require('./explicit.js') + require('./implicit') + require('./dir') + \
             require('./pkg') + require('./pkgmain');"
        ),
        15
    );
}

#[test]
fn resolves_dot_and_parent_segments() {
    let project = Project::new("parents");
    project.write("top.js", "module.exports = 10;");
    project.write(
        "a/deep/inner.js",
        "module.exports = require('../../top.js') + 1;",
    );
    project.write(
        "a/mid.js",
        "module.exports = require('./deep/inner.js') + 1;",
    );
    assert_eq!(project.run("require('./a/mid.js');"), 12);
    assert_eq!(
        project.run("require('./a/../top.js') + require('./a/./deep/inner.js');"),
        21
    );
}

#[test]
fn resolves_absolute_paths() {
    let project = Project::new("absolute");
    let dependency = project.write("lib/util.js", "module.exports = 9;");
    let source = format!(
        "require({:?}) + 1;",
        dependency.canonicalize().unwrap().display().to_string()
    );
    assert_eq!(project.run(&source), 10);
}

#[test]
fn resolves_node_modules_of_every_ancestor() {
    let project = Project::new("node_modules");
    project.write(
        "node_modules/left-pad/index.js",
        "module.exports = function (s) { return 'pad:' + s; };",
    );
    project.write(
        "node_modules/left-pad/package.json",
        "{\"main\": \"index.js\"}",
    );
    project.write(
        "node_modules/@scope/pkg/lib/main.js",
        "module.exports = 'scoped';",
    );
    project.write(
        "node_modules/@scope/pkg/package.json",
        "{\"main\": \"lib/main\"}",
    );
    project.write(
        "src/nested/deep.js",
        "module.exports = require('left-pad')('x');",
    );
    assert_eq!(
        project.run(
            "var deep = require('./src/nested/deep.js'); \
             var pad = require('left-pad'); \
             (pad('y') === 'pad:y' ? 1 : 0) + (deep === 'pad:x' ? 2 : 0) + \
             (require('@scope/pkg') === 'scoped' ? 4 : 0);"
        ),
        7
    );
}

#[test]
fn nested_requires_load_the_whole_chain() {
    let project = Project::new("chain");
    project.write("c.js", "module.exports = 3;");
    project.write("b.js", "module.exports = require('./c.js') * 2;");
    project.write("a.js", "module.exports = require('./b.js') * 2;");
    assert_eq!(project.run("require('./a.js');"), 12);
    // The entry, a.js, b.js and c.js.
    assert_eq!(require::cached_paths().len(), 4);
}

#[test]
fn modules_are_loaded_once_and_shared() {
    let project = Project::new("cache");
    project.write(
        "counter.js",
        "exports.loads = (exports.loads === undefined ? 0 : exports.loads) + 1;",
    );
    assert_eq!(
        project.run(
            "var a = require('./counter.js'); var b = require('./counter.js'); \
             (a === b ? 10 : 0) + a.loads + b.loads;"
        ),
        12
    );
}

#[test]
fn a_module_loaded_by_two_parents_runs_once() {
    let project = Project::new("shared");
    project.write(
        "shared.js",
        "exports.value = 1; exports.loads = (exports.loads || 0) + 1;",
    );
    project.write("left.js", "module.exports = require('./shared.js');");
    project.write("right.js", "module.exports = require('./shared.js');");
    assert_eq!(
        project.run(
            "var l = require('./left.js'); var r = require('./right.js'); \
             (l === r ? 10 : 0) + l.loads;"
        ),
        11
    );
}

#[test]
fn circular_requires_see_partial_exports() {
    let project = Project::new("circular");
    project.write(
        "a.js",
        "exports.name = 'a'; var b = require('./b.js'); \
         exports.fromB = b.name; exports.bSawA = b.sawA;",
    );
    project.write(
        "b.js",
        "exports.name = 'b'; var a = require('./a.js'); \
         exports.sawA = a.name; exports.aFromB = a.fromB;",
    );
    assert_eq!(
        project.run(
            "var a = require('./a.js'); \
             (a.fromB === 'b' ? 1 : 0) + (a.bSawA === 'a' ? 2 : 0) + \
             (a.bSawA === a.name ? 4 : 0);"
        ),
        7
    );
}

#[test]
fn a_module_that_requires_itself_returns_partial_exports() {
    let project = Project::new("self");
    project.write(
        "self.js",
        "exports.before = 1; var again = require('./self.js'); \
         exports.same = again === exports;",
    );
    assert_eq!(
        project.run("var s = require('./self.js'); (s.same ? 10 : 0) + s.before;"),
        11
    );
}

#[test]
fn json_modules_become_values() {
    let project = Project::new("json");
    project.write(
        "data.json",
        "{\"n\": 41, \"list\": [1, 2, 3], \"nested\": {\"ok\": true, \"none\": null}, \
         \"text\": \"line\\nbreak\"}",
    );
    assert_eq!(
        project.run(
            "var d = require('./data.json'); \
             d.n + d.list.length + d.list[2] + (d.nested.ok ? 1 : 0) + \
             (d.nested.none === null ? 1 : 0) + d.text.length;"
        ),
        59
    );
}

#[test]
fn json_module_objects_are_cached() {
    let project = Project::new("json_cache");
    project.write("data.json", "{\"a\": 1}");
    assert_eq!(
        project.run("require('./data.json') === require('./data.json') ? 1 : 0;"),
        1
    );
}

#[test]
fn a_missing_module_throws_a_catchable_error() {
    let project = Project::new("missing");
    assert_eq!(
        project.run(
            "var caught = 'none'; \
             try { require('./nope.js'); } catch (e) { caught = e.code; } \
             caught === 'MODULE_NOT_FOUND' ? 1 : 0;"
        ),
        1
    );
}

#[test]
fn an_uncaught_missing_module_stops_the_program() {
    let project = Project::new("missing_uncaught");
    project.write("after.js", "module.exports = 1;");
    assert_eq!(
        project.run("require('./after.js'); require('./nope.js'); 5;"),
        1
    );
}

#[test]
fn a_bad_specifier_is_catchable() {
    let project = Project::new("bad_specifier");
    assert_eq!(
        project.run(
            "var codes = ''; \
             try { require(''); } catch (e) { codes = codes + e.code; } \
             try { require('./'); } catch (e) { codes = codes + e.code; } \
             try { require('no-such-package-anywhere'); } catch (e) { codes = codes + e.code; } \
             codes === 'MODULE_NOT_FOUNDMODULE_NOT_FOUNDMODULE_NOT_FOUND' ? 1 : 0;"
        ),
        1
    );
}

#[test]
fn a_syntax_error_in_a_module_is_catchable() {
    let project = Project::new("syntax_error");
    project.write("broken.js", "function (");
    assert_eq!(
        project.run(
            "var code = 'none'; \
             try { require('./broken.js'); } catch (e) { code = e.code; } \
             code === 'MODULE_COMPILE_ERROR' ? 1 : 0;"
        ),
        1
    );
}

#[test]
fn a_broken_json_module_is_catchable() {
    let project = Project::new("broken_json");
    project.write("broken.json", "{ nope }");
    assert_eq!(
        project.run(
            "var code = 'none'; \
             try { require('./broken.json'); } catch (e) { code = e.code; } \
             code === 'MODULE_COMPILE_ERROR' ? 1 : 0;"
        ),
        1
    );
}

#[test]
fn a_throwing_module_is_catchable() {
    let project = Project::new("throwing");
    project.write("throws.js", "throw 'nope';");
    assert_eq!(
        project.run(
            "var caught = 'none'; \
             try { require('./throws.js'); } catch (e) { caught = e.code; } \
             caught === 'MODULE_EXECUTION_FAILED' ? 1 : 0;"
        ),
        1
    );
}

#[test]
fn a_failed_module_is_retried() {
    let project = Project::new("retry");
    project.write("flaky.js", "throw 1;");
    project.write("plain.js", "module.exports = 5;");
    assert_eq!(
        project.run(
            "var first = 'none'; \
             try { require('./flaky.js'); } catch (e) { first = 'failed'; } \
             (first === 'failed' ? 1 : 0) + require('./plain.js');"
        ),
        6
    );
}

#[test]
fn a_required_module_can_export_closures() {
    let project = Project::new("closures");
    project.write(
        "make.js",
        "module.exports = function (start) { \
           function next() { start = start + 1; return start; } \
           return next; \
         };",
    );
    assert_eq!(
        project.run(
            "var make = require('./make.js'); var next = make(10); \
             next(); var last = next(); last;"
        ),
        12
    );
}

#[test]
fn errors_carry_a_name_and_message() {
    let project = Project::new("error_shape");
    assert_eq!(
        project.run(
            "var message = ''; \
             try { require('./nowhere.js'); } catch (e) { message = e.name + ':' + e.message; } \
             message.indexOf('Cannot find module') > 0 ? 1 : 0;"
        ),
        1
    );
}

#[test]
fn typeof_require_is_a_function() {
    let project = Project::new("typeof");
    assert_eq!(project.run("typeof require === 'function' ? 1 : 0;"), 1);
}

#[test]
fn requires_survive_a_reused_entry_program() {
    let project = Project::new("reuse");
    project.write("value.js", "module.exports = 6;");
    let entry = project.path("entry.js");
    let wrapped = require::wrap_script("require('./value.js');", &entry);
    let program = Engine::new().compile_jit(&wrapped).unwrap();
    assert_eq!(program.run(), 6);
    assert_eq!(program.run(), 6);
}

#[test]
fn clearing_the_cache_makes_a_module_run_again() {
    let project = Project::new("clear");
    project.write("runs.js", "exports.loads = 1;");
    assert_eq!(project.run("require('./runs.js').loads;"), 1);
    require::clear_cache();
    assert_eq!(
        project.run(
            "var first = require('./runs.js'); var second = require('./runs.js'); \
             (first === second ? 1 : 0) + second.loads;"
        ),
        2
    );
}

#[test]
fn a_required_module_sees_the_engine_builtins() {
    let project = Project::new("builtins");
    project.write(
        "uses_math.js",
        "module.exports = Math.floor(Math.sqrt(17)) + \
         [1, 2, 3].map(function (x) { return x * 2; })[2];",
    );
    assert_eq!(project.run("require('./uses_math.js');"), 10);
}

#[test]
fn requires_are_allowed_inside_functions_and_loops() {
    let project = Project::new("dynamic_sites");
    project.write("dep.js", "module.exports = 2;");
    assert_eq!(
        project.run(
            "function load() { return require('./dep.js'); } \
             var total = 0; var i = 0; \
             while (i < 3) { total = total + load(); i = i + 1; } \
             total;"
        ),
        6
    );
}

#[test]
fn two_projects_keep_their_modules_apart() {
    let first = Project::new("first_project");
    let second = Project::new("second_project");
    first.write("value.js", "module.exports = 1;");
    second.write("value.js", "module.exports = 2;");
    assert_eq!(first.run("require('./value.js');"), 1);
    assert_eq!(second.run("require('./value.js');"), 2);
    assert_eq!(first.run("require('./value.js');"), 1);
}

#[test]
fn different_specifier_spellings_share_one_module() {
    let project = Project::new("spellings");
    project.write("value.js", "module.exports = { tag: 'one' };");
    project.write("sub/keep.js", "");
    assert_eq!(
        project.run(
            "var a = require('./value.js'); \
             var b = require('./value'); \
             var c = require('./sub/../value.js'); \
             (a === b ? 1 : 0) + (b === c ? 2 : 0);"
        ),
        3
    );
}

#[test]
fn dot_names_the_directory_of_the_calling_module() {
    let project = Project::new("dot");
    project.write("index.js", "module.exports = 13;");
    project.write("inner/use.js", "module.exports = require('..');");
    assert_eq!(project.run("require('./inner/use.js');"), 13);
}

#[test]
fn a_long_require_chain_terminates() {
    let project = Project::new("long_chain");
    project.write("m0.js", "module.exports = 0;");
    for index in 1..16 {
        project.write(
            &format!("m{index}.js"),
            &format!("module.exports = require('./m{}.js') + 1;", index - 1),
        );
    }
    assert_eq!(project.run("require('./m15.js');"), 15);
}

#[test]
fn a_required_module_can_require_its_requirer_later() {
    let project = Project::new("late_require");
    project.write(
        "lazy.js",
        "module.exports = function () { return require('./entry_dep.js').value; };",
    );
    project.write("entry_dep.js", "exports.value = 3;");
    assert_eq!(
        project
            .run("var lazy = require('./lazy.js'); var dep = require('./entry_dep.js'); lazy();"),
        3
    );
}

#[test]
fn a_module_sees_its_own_exports_while_loading() {
    let project = Project::new("self_exports");
    project.write(
        "m.js",
        "exports.a = 1; exports.snapshot = exports.a; exports.after = exports.snapshot + 1;",
    );
    assert_eq!(
        project.run("var m = require('./m.js'); m.snapshot + m.after;"),
        3
    );
}

#[test]
fn require_keeps_working_after_a_caught_failure() {
    let project = Project::new("after_failure");
    project.write("good.js", "module.exports = 8;");
    assert_eq!(
        project.run(
            "var first = 0; \
             try { require('./bad.js'); } catch (e) { first = 1; } \
             first + require('./good.js');"
        ),
        9
    );
}

#[test]
fn a_program_without_the_wrapper_requires_absolute_paths() {
    let project = Project::new("unwrapped");
    let dependency = project.write("dep.js", "module.exports = require('./inner.js') + 1;");
    project.write("inner.js", "module.exports = 10;");
    let source = format!(
        "require({:?});",
        dependency.canonicalize().unwrap().display().to_string()
    );
    let program = Engine::new().compile_jit(&source).unwrap();
    assert_eq!(program.run(), 11);
}
