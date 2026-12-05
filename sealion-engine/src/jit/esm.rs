//! ECMAScript modules (`import`/`export`) for the dynamic runtime.
//!
//! A module is compiled to its own JIT image and cached by its canonical path,
//! like a `require`d file, but its exports are a *namespace object* the loader
//! creates before the body runs. Importers read names out of that object and
//! exporters write them, so bindings stay live and a cycle sees the partially
//! filled namespace of a module that is still evaluating.
//!
//! Compilation is driven by the compiler: `import` and `export` statements lower
//! to the helpers declared here (see `compiler/esm.rs`). The specification lives
//! in `docs/internals/IMPORT_EXPORT.md`.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
};

use oxc_ast::ast::Statement;
use oxc_parser::Parser;
use oxc_span::SourceType;
use sealion_string::JsString;

use crate::{CompileOptions, Engine};

use super::{
    JitProgram,
    objects::{
        define_hidden_property, define_property, define_property_named, new_object, object_pointer,
        own_get, own_names, tagged_object,
    },
    require,
    strings::{is_string, tagged_string, tagged_undefined, to_js_string},
};

/// The host helper an `import` (or `export ... from`) statement compiles to.
pub(crate) const IMPORT_SYMBOL: &str = "sealion_import";
/// The host helper a module's entry sequence calls for its namespace object.
pub(crate) const NAMESPACE_SYMBOL: &str = "sealion_module_namespace";
/// The host helper `export * from` compiles to.
pub(crate) const EXPORT_STAR_SYMBOL: &str = "sealion_export_star";

/// File extensions tried for an extension-less specifier, in order. `.mjs` wins
/// over `.js`, which is what makes an ES module import prefer the ES module.
const EXTENSIONS: [&str; 3] = ["mjs", "js", "json"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// The body is running: a cycle that reaches this module gets the partial
    /// namespace instead of recursing.
    Evaluating,
    /// The body completed.
    Evaluated,
}

struct Entry {
    namespace: f64,
    state: State,
}

// Modules loaded by this thread, keyed by canonical path.
thread_local! {
    static MODULES: RefCell<HashMap<PathBuf, Entry>> = RefCell::new(HashMap::new());
}

pub(super) fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        IMPORT_SYMBOL => sealion_import as *const () as usize,
        NAMESPACE_SYMBOL => sealion_module_namespace as *const () as usize,
        EXPORT_STAR_SYMBOL => sealion_export_star as *const () as usize,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Resolution and module kinds
// ---------------------------------------------------------------------------

/// Resolves `specifier` as an `import` from a module in `from_dir` would.
///
/// The algorithm is [`require::resolve`] with `.mjs` ahead of `.js`; the result
/// is canonical, so two specifiers that name the same file produce one module.
pub fn resolve(specifier: &str, from_dir: &Path) -> Result<PathBuf, String> {
    require::resolve_with(specifier, from_dir, &EXTENSIONS)
}

/// How a file is loaded when an ES module imports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `.json`: a namespace whose only export is `default`.
    Json,
    /// `.cjs`, or a file without module syntax: wrapped and loaded by `require`,
    /// then presented as a namespace of its own enumerable exports.
    CommonJs,
    /// `.mjs`, or a file that uses `import`/`export`.
    Module,
}

/// The kind of the file at `path`.
pub fn kind(path: &Path) -> Kind {
    match path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("json") => Kind::Json,
        Some("mjs") => Kind::Module,
        Some("cjs") => Kind::CommonJs,
        _ => match std::fs::read_to_string(path) {
            Ok(source) if uses_module_syntax(&source) => Kind::Module,
            // A read or parse failure is reported by the loader of the kind the
            // extension implies, which is CommonJS.
            _ => Kind::CommonJs,
        },
    }
}

/// True when `source` parses as a module and has a top-level `import` or
/// `export` declaration.
///
/// A source that does not parse as a module at all is not classified as one, so
/// a file that is merely broken — or written in TypeScript — keeps loading as
/// CommonJS and is diagnosed by that path.
pub fn uses_module_syntax(source: &str) -> bool {
    let allocator = oxc_allocator::Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
    if parsed.fatal_error || !parsed.diagnostics.is_empty() {
        return false;
    }
    parsed.program.body.iter().any(|statement| {
        matches!(
            statement,
            Statement::ImportDeclaration(_)
                | Statement::ExportAllDeclaration(_)
                | Statement::ExportDefaultDeclaration(_)
                | Statement::ExportDeclaration(_)
                | Statement::ExportNamedDeclaration(_)
                | Statement::ExportFromDeclaration(_)
        )
    })
}

// ---------------------------------------------------------------------------
// Host helpers
// ---------------------------------------------------------------------------

extern "C" fn sealion_import(specifier: f64, dir: f64, exception: i64) -> f64 {
    match import_call(specifier, dir) {
        Ok(namespace) => namespace,
        Err(error) => {
            // SAFETY: the compiler passes the address of the calling module's
            // 16-byte `sealion_exception` slot, laid out as
            // `[pending: i64, value: f64]`.
            unsafe { require::raise(exception, error) };
            tagged_undefined()
        }
    }
}

extern "C" fn sealion_module_namespace(path: f64) -> f64 {
    let path = canonical_path(&to_js_string(path).to_std_string_lossy());
    namespace_of(&path)
}

/// `export * from`: copies every own enumerable name of `source` except
/// `default` into `target`, the module's own namespace.
extern "C" fn sealion_export_star(target: f64, source: f64) {
    let (Some(target), Some(source)) = (object_pointer(target), object_pointer(source)) else {
        return;
    };
    for key in own_names(tagged_object(source)) {
        if key == "default" {
            continue;
        }
        if let Some(value) = own_get(tagged_object(source), &key) {
            define_property_named(target, &key, value);
        }
    }
}

fn import_call(specifier: f64, dir: f64) -> Result<f64, f64> {
    let specifier = to_js_string(specifier).to_std_string_lossy();
    let from_dir = if is_string(dir) {
        PathBuf::from(to_js_string(dir).to_std_string_lossy())
    } else {
        // A module compiled without a `module_path` resolves like a `require`
        // compiled without a `__dirname`: against the working directory.
        std::env::current_dir().unwrap_or_default()
    };
    let path = resolve(&specifier, &from_dir)
        .map_err(|message| require::error_value("MODULE_NOT_FOUND", message))?;
    load(&path)
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

/// The namespace of the module at `path`, loading it first when necessary.
fn load(path: &Path) -> Result<f64, f64> {
    if let Some(namespace) = cached(path) {
        return Ok(namespace);
    }
    match kind(path) {
        Kind::Json => load_json(path),
        Kind::CommonJs => load_commonjs(path),
        Kind::Module => load_module(path),
    }
}

fn cached(path: &Path) -> Option<f64> {
    MODULES.with(|modules| modules.borrow().get(path).map(|entry| entry.namespace))
}

fn namespace_of(path: &Path) -> f64 {
    if let Some(namespace) = cached(path) {
        return namespace;
    }
    // A module that was reached without the loader — a direct
    // `Engine::compile_jit` call — still gets a namespace to export into.
    let namespace = new_namespace(path);
    MODULES.with(|modules| {
        modules.borrow_mut().insert(
            path.to_path_buf(),
            Entry {
                namespace,
                state: State::Evaluated,
            },
        );
    });
    namespace
}

fn new_namespace(path: &Path) -> f64 {
    let object = new_object();
    define_hidden_property(
        object,
        "[[Module]]",
        tagged_string(JsString::from(path.to_string_lossy().as_ref())),
    );
    tagged_object(object)
}

fn load_json(path: &Path) -> Result<f64, f64> {
    let bytes = std::fs::read(path).map_err(|error| {
        require::error_value(
            "MODULE_LOAD_FAILED",
            format!("Cannot read module '{}': {error}", path.display()),
        )
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let value = require::parse_json(&text).map_err(|message| {
        require::error_value(
            "MODULE_COMPILE_ERROR",
            format!("Cannot parse module '{}': {message}", path.display()),
        )
    })?;
    let namespace = new_namespace(path);
    if let Some(pointer) = object_pointer(namespace) {
        define_property(pointer, "default", value);
    }
    MODULES.with(|modules| {
        modules.borrow_mut().insert(
            path.to_path_buf(),
            Entry {
                namespace,
                state: State::Evaluated,
            },
        );
    });
    Ok(namespace)
}

/// A CommonJS module presented as a namespace: `default` is its `exports`, plus
/// one property per own enumerable name of that value. The copy is a snapshot.
fn load_commonjs(path: &Path) -> Result<f64, f64> {
    let exports = require::load(path)?;
    let namespace = new_namespace(path);
    let namespace_pointer = object_pointer(namespace).ok_or_else(|| {
        require::error_value("MODULE_LOAD_FAILED", "namespace is not an object".into())
    })?;
    define_property(namespace_pointer, "default", exports);
    for key in own_names(exports) {
        if let Some(value) = own_get(exports, &key) {
            define_property_named(namespace_pointer, &key, value);
        }
    }
    MODULES.with(|modules| {
        modules.borrow_mut().insert(
            path.to_path_buf(),
            Entry {
                namespace,
                state: State::Evaluated,
            },
        );
    });
    Ok(namespace)
}

fn load_module(path: &Path) -> Result<f64, f64> {
    let namespace = namespace_of(path);
    MODULES.with(|modules| {
        if let Some(entry) = modules.borrow_mut().get_mut(path) {
            entry.state = State::Evaluating;
        }
    });
    match run_module(path) {
        Ok(()) => {
            MODULES.with(|modules| {
                if let Some(entry) = modules.borrow_mut().get_mut(path) {
                    entry.state = State::Evaluated;
                }
            });
            Ok(namespace)
        }
        Err(error) => {
            // A module that failed to load is not cached, so a later import
            // retries it.
            MODULES.with(|modules| modules.borrow_mut().remove(path));
            Err(error)
        }
    }
}

fn run_module(path: &Path) -> Result<(), f64> {
    let bytes = std::fs::read(path).map_err(|error| {
        require::error_value(
            "MODULE_LOAD_FAILED",
            format!("Cannot read module '{}': {error}", path.display()),
        )
    })?;
    let source = String::from_utf8_lossy(&bytes);
    let options = CompileOptions {
        esm: true,
        module_path: Some(path.to_string_lossy().into_owned()),
        ..CompileOptions::default()
    };
    let program = Engine::new()
        .compile_jit_with_options(require::module_body(&source), &options)
        .map_err(|error| {
            require::error_value(
                "MODULE_COMPILE_ERROR",
                format!("Cannot compile module '{}': {error}", path.display()),
            )
        })?;
    // The image must outlive the module body: a closure in the namespace points
    // into it. Nothing in this runtime is freed, so leaking matches the lifetime
    // of every other heap value.
    let program: &'static JitProgram = Box::leak(Box::new(program));
    if program.run() != 0 {
        return Err(require::error_value(
            "MODULE_EXECUTION_FAILED",
            format!("Module '{}' threw an exception", path.display()),
        ));
    }
    Ok(())
}

fn canonical_path(path: &str) -> PathBuf {
    require::canonical_filename(Path::new(path))
}

// ---------------------------------------------------------------------------
// Inspection helpers
// ---------------------------------------------------------------------------

/// Forgets every loaded module, so the next import runs it again.
pub fn clear_cache() {
    MODULES.with(|modules| modules.borrow_mut().clear());
}

/// The canonical paths of the modules loaded by this thread, sorted.
pub fn cached_paths() -> Vec<PathBuf> {
    MODULES.with(|modules| {
        let mut paths: Vec<PathBuf> = modules.borrow().keys().cloned().collect();
        paths.sort();
        paths
    })
}

/// The namespace of the module at `filename`, if it has been loaded. Used by
/// tests; the value is a NaN-boxed runtime value, not a host type.
#[doc(hidden)]
pub fn namespace(filename: &Path) -> Option<f64> {
    cached(&require::canonical_filename(filename))
}

/// Whether the module at `filename` is still evaluating.
#[doc(hidden)]
pub fn evaluating(filename: &Path) -> bool {
    let path = require::canonical_filename(filename);
    MODULES.with(|modules| {
        modules
            .borrow()
            .get(&path)
            .is_some_and(|entry| entry.state == State::Evaluating)
    })
}

/// A property of a runtime value, as `value[key]` would read it.
#[doc(hidden)]
pub fn property(value: f64, key: &str) -> f64 {
    super::objects::get_property(value, key)
}

/// The JavaScript `String(value)` form of a runtime value.
#[doc(hidden)]
pub fn inspect(value: f64) -> String {
    to_js_string(value).to_std_string_lossy()
}

/// The hidden module path of a namespace value, if it is one.
#[doc(hidden)]
pub fn module_of(namespace: f64) -> Option<String> {
    let path = property(namespace, "[[Module]]");
    is_string(path).then(|| inspect(path))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "sealion_esm_unit_{}_{}_{}",
                std::process::id(),
                n,
                name
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str, source: &str) -> PathBuf {
            let path = self.0.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, source).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolves_relative_specifiers_with_the_mjs_extension_first() {
        let dir = Dir::new("resolve");
        let module = dir.write("m.mjs", "export const a = 1;");
        dir.write("m.js", "module.exports = 1;");
        assert_eq!(
            resolve("./m", &dir.0).unwrap(),
            module.canonicalize().unwrap()
        );
        assert_eq!(
            resolve("./m.mjs", &dir.0).unwrap(),
            module.canonicalize().unwrap()
        );
    }

    #[test]
    fn resolution_prefers_mjs_over_js() {
        let dir = Dir::new("prefer");
        let module = dir.write("x.mjs", "export const a = 1;");
        dir.write("x.js", "module.exports = 1;");
        assert_eq!(
            resolve("./x", &dir.0).unwrap(),
            module.canonicalize().unwrap()
        );
    }

    #[test]
    fn resolves_directories_by_index_and_package_main() {
        let dir = Dir::new("dirs");
        let index = dir.write("pkg/index.mjs", "export const a = 1;");
        let main = dir.write("main/entry.mjs", "export const a = 1;");
        dir.write("main/package.json", r#"{"main": "./entry.mjs"}"#);
        assert_eq!(
            resolve("./pkg", &dir.0).unwrap(),
            index.canonicalize().unwrap()
        );
        assert_eq!(
            resolve("./main", &dir.0).unwrap(),
            main.canonicalize().unwrap()
        );
    }

    #[test]
    fn resolves_bare_specifiers_through_node_modules() {
        let dir = Dir::new("bare");
        let module = dir.write("node_modules/pkg/index.mjs", "export const a = 1;");
        let nested = dir.write("deep/nested/file.mjs", "export const a = 1;");
        let from = nested.parent().unwrap();
        assert_eq!(
            resolve("pkg", from).unwrap(),
            module.canonicalize().unwrap()
        );
    }

    #[test]
    fn a_missing_specifier_says_so() {
        let dir = Dir::new("missing");
        let error = resolve("./nope", &dir.0).unwrap_err();
        assert!(error.starts_with("Cannot find module './nope' from '"));
    }

    #[test]
    fn an_empty_specifier_fails() {
        let dir = Dir::new("empty");
        assert!(resolve("", &dir.0).is_err());
    }

    #[test]
    fn detects_module_syntax() {
        assert!(uses_module_syntax("import a from './a.mjs';"));
        assert!(uses_module_syntax("export const a = 1;"));
        assert!(uses_module_syntax("export default 1;"));
        assert!(uses_module_syntax("export * from './a.mjs';"));
        assert!(uses_module_syntax("export { a } from './a.mjs';"));
        assert!(!uses_module_syntax("const a = 1; a;"));
        assert!(!uses_module_syntax("// import a from './a.mjs';"));
        assert!(!uses_module_syntax("var s = 'export const a = 1;';"));
        // Not a valid module at all, so not classified as one.
        assert!(!uses_module_syntax("export const = ;"));
        assert!(!uses_module_syntax("const add = (a: number): number => a;"));
    }

    #[test]
    fn kinds_follow_the_extension_then_the_source() {
        let dir = Dir::new("kinds");
        assert_eq!(kind(&dir.write("a.mjs", "const a = 1;")), Kind::Module);
        assert_eq!(
            kind(&dir.write("b.cjs", "module.exports = 1;")),
            Kind::CommonJs
        );
        assert_eq!(kind(&dir.write("c.json", "{}")), Kind::Json);
        assert_eq!(
            kind(&dir.write("d.js", "module.exports = 1;")),
            Kind::CommonJs
        );
        assert_eq!(
            kind(&dir.write("e.js", "export const a = 1;")),
            Kind::Module
        );
    }

    #[test]
    fn a_namespace_is_an_object_with_a_hidden_path() {
        let namespace = new_namespace(Path::new("/tmp/example.mjs"));
        assert!(object_pointer(namespace).is_some());
        assert_eq!(module_of(namespace).as_deref(), Some("/tmp/example.mjs"));
        // The path is hidden, so enumeration does not see it.
        assert!(own_names(namespace).is_empty());
    }

    #[test]
    fn export_star_copies_every_name_but_default() {
        let source = new_namespace(Path::new("/tmp/source.mjs"));
        let target = new_namespace(Path::new("/tmp/target.mjs"));
        let source_pointer = object_pointer(source).unwrap();
        define_property(source_pointer, "a", 1.0);
        define_property(source_pointer, "b", 2.0);
        define_property(source_pointer, "default", 3.0);
        define_property(object_pointer(target).unwrap(), "a", 0.0);

        sealion_export_star(target, source);
        assert_eq!(property(target, "a"), 1.0);
        assert_eq!(property(target, "b"), 2.0);
        assert_eq!(inspect(property(target, "default")), "undefined");
    }
}
