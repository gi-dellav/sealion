//! CommonJS `require` for the dynamic runtime.
//!
//! A required file is compiled to its own JIT image, run, and cached by its
//! canonical path. Every module body sees the usual CommonJS bindings —
//! `module`, `exports`, `require`, `__filename` and `__dirname` — injected as a
//! source prologue (see [`wrap_module`]), so no new ABI is needed for values the
//! host has to hand to guest code.
//!
//! The specification lives in `docs/internals/REQUIRE.md`.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
};

use sealion_string::JsString;

use crate::Engine;

use super::{
    JitProgram,
    objects::{
        define_property, get_property, new_array, new_object, object_pointer, tagged_object,
    },
    strings::{is_string, tagged_string, tagged_undefined, to_js_string},
};

/// The host helper a `require(...)` call compiles to.
pub(super) const REQUIRE_SYMBOL: &str = "sealion_require";
/// The host helper the generated module prologue calls.
pub(super) const MODULE_SYMBOL: &str = "sealion_module_object";
/// The host helper `main` calls with an uncaught exception.
pub(super) const EXCEPTION_SYMBOL: &str = "sealion_report_exception";

/// File extensions tried for an extension-less specifier, in order.
const EXTENSIONS: [&str; 2] = ["js", "json"];
/// How many `package.json` `main` hops a single resolution may follow.
const MAX_DEPTH: usize = 8;
/// How deeply nested a JSON module may be.
const MAX_JSON_DEPTH: usize = 256;

// Modules loaded by this thread, keyed by canonical path.
//
// The cache is per thread because `require` runs on the thread that executes the
// module body, and every heap value it holds is reachable only from that thread's
// images. Nothing is ever evicted: like every other value in this runtime, a
// loaded module lives for the rest of the process.
thread_local! {
    /// One entry per loaded module: its JavaScript `module` object.
    static MODULES: RefCell<HashMap<PathBuf, f64>> = RefCell::new(HashMap::new());
}

pub(super) fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        REQUIRE_SYMBOL => sealion_require as *const () as usize,
        MODULE_SYMBOL => sealion_module_object as *const () as usize,
        EXCEPTION_SYMBOL => sealion_report_exception as *const () as usize,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Generated source
// ---------------------------------------------------------------------------

/// Wraps `source` as the body of a CommonJS module.
///
/// The result is the same program with the module bindings in scope and a
/// trailing `0;`, so `main` returns `0` once the body has completed and `1` only
/// when it threw. `require` uses this form.
pub fn wrap_module(source: &str, filename: &Path) -> String {
    let mut out = prologue(filename);
    out.push('\n');
    out.push_str(body(source));
    out.push_str("\n0;\n");
    out
}

/// Wraps `source` as a CommonJS module but keeps the body's completion value, so
/// running the program yields the value of its last statement. This is the form
/// a program's entry file uses: the CLI keeps reporting the trailing value as
/// the exit code.
pub fn wrap_script(source: &str, filename: &Path) -> String {
    let mut out = prologue(filename);
    out.push('\n');
    out.push_str(body(source));
    out.push('\n');
    out
}

fn prologue(filename: &Path) -> String {
    let file = filename.to_string_lossy();
    let dir = dir_name(filename).to_string_lossy();
    let mut out = String::with_capacity(file.len() + dir.len() + 128);
    out.push_str("var module = __sealion_module(\"");
    push_escaped(&mut out, &file);
    out.push_str("\");\nvar exports = module.exports;\nvar __filename = \"");
    push_escaped(&mut out, &file);
    out.push_str("\";\nvar __dirname = \"");
    push_escaped(&mut out, &dir);
    out.push_str("\";");
    out
}

/// The body of a module: a leading byte-order mark and a shebang line are
/// dropped, because the prologue is prepended to the file.
///
/// Public so that an ES module entry, which has no prologue, strips the same
/// prelude before it is parsed.
pub fn module_body(source: &str) -> &str {
    body(source)
}

fn body(source: &str) -> &str {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    if !source.starts_with("#!") {
        return source;
    }
    match source.find('\n') {
        Some(newline) => &source[newline + 1..],
        None => "",
    }
}

fn push_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Line separators terminate a string literal in an older grammar.
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

/// The absolute path a specifier names, as `require` and the generated prologue
/// both key modules by.
pub fn canonical_filename(filename: &Path) -> PathBuf {
    let absolute = if filename.is_absolute() {
        filename.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(filename))
            .unwrap_or_else(|_| filename.to_path_buf())
    };
    std::fs::canonicalize(&absolute).unwrap_or(absolute)
}

/// Resolves `specifier` as `require` called from a module in `from_dir` would.
///
/// A relative or absolute specifier is resolved against `from_dir`; a bare one
/// is searched for in the `node_modules` directories of `from_dir` and every
/// ancestor. The result is canonical, so two specifiers that name the same file
/// produce one module.
pub fn resolve(specifier: &str, from_dir: &Path) -> Result<PathBuf, String> {
    resolve_with(specifier, from_dir, &EXTENSIONS)
}

/// [`resolve`] with a file-extension order of the caller's choosing. An ES
/// module import tries `mjs` before `js`; everything else is the same.
pub fn resolve_with(
    specifier: &str,
    from_dir: &Path,
    extensions: &[&str],
) -> Result<PathBuf, String> {
    if specifier.is_empty() {
        return Err(failure_message("", from_dir));
    }
    if is_relative(specifier) {
        return load_as_path(&from_dir.join(specifier), extensions, 0)
            .ok_or_else(|| failure_message(specifier, from_dir));
    }
    for ancestor in from_dir.ancestors() {
        let candidate = ancestor.join("node_modules").join(specifier);
        if let Some(path) = load_as_path(&candidate, extensions, 0) {
            return Ok(path);
        }
    }
    Err(failure_message(specifier, from_dir))
}

fn failure_message(specifier: &str, from_dir: &Path) -> String {
    format!(
        "Cannot find module '{}' from '{}'",
        specifier,
        from_dir.display()
    )
}

/// True for `./x`, `../x`, `/x`, `.` and `..`: everything else is a package name.
fn is_relative(specifier: &str) -> bool {
    specifier == "."
        || specifier == ".."
        || specifier.starts_with("./")
        || specifier.starts_with("../")
        || specifier.starts_with('/')
        || specifier.starts_with(".\\")
        || specifier.starts_with("..\\")
}

/// A file at `base`, or with an appended extension, or the entry point of the
/// directory `base`.
fn load_as_path(base: &Path, extensions: &[&str], depth: usize) -> Option<PathBuf> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some(path) = canonical_file(base) {
        return Some(path);
    }
    for extension in extensions {
        let mut candidate = base.as_os_str().to_os_string();
        candidate.push(".");
        candidate.push(extension);
        if let Some(path) = canonical_file(Path::new(&candidate)) {
            return Some(path);
        }
    }
    if !base.is_dir() {
        return None;
    }
    if let Some(main) = package_main(base)
        && let Some(path) = load_as_path(&base.join(main), extensions, depth + 1)
    {
        return Some(path);
    }
    for extension in extensions {
        if let Some(path) = canonical_file(&base.join(format!("index.{extension}"))) {
            return Some(path);
        }
    }
    None
}

fn canonical_file(path: &Path) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    std::fs::canonicalize(path).ok()
}

/// The `main` field of `dir/package.json`, if it names one.
fn package_main(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let package = json::parse(&text).ok()?;
    let main = get_property(package, "main");
    if !is_string(main) {
        return None;
    }
    let main = to_js_string(main).to_std_string_lossy();
    (!main.is_empty() && main != "." && main != "./").then_some(main)
}

fn dir_name(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

fn has_json_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

extern "C" fn sealion_require(specifier: f64, dir: f64, exception: i64) -> f64 {
    match require_call(specifier, dir) {
        Ok(exports) => exports,
        Err(error) => {
            // SAFETY: the compiler passes the address of the calling module's
            // 16-byte `sealion_exception` slot, laid out as
            // `[pending: i64, value: f64]`.
            unsafe { raise(exception, error) };
            tagged_undefined()
        }
    }
}

extern "C" fn sealion_module_object(filename: f64) -> f64 {
    let filename = to_js_string(filename);
    let path = canonical_filename(Path::new(&filename.to_std_string_lossy()));
    module_object(&path)
}

extern "C" fn sealion_report_exception(value: f64) {
    eprintln!("{}", exception_text(value));
}

/// # Safety
///
/// `slot` must address a writable `[i64; 1]` followed by an `f64`.
pub(super) unsafe fn raise(slot: i64, error: f64) {
    unsafe {
        let base = slot as *mut u8;
        base.cast::<i64>().write(1);
        base.add(8).cast::<f64>().write(error);
    }
}

fn require_call(specifier: f64, dir: f64) -> Result<f64, f64> {
    let specifier = to_js_string(specifier).to_std_string_lossy();
    let from_dir = if is_string(dir) {
        PathBuf::from(to_js_string(dir).to_std_string_lossy())
    } else {
        // A program compiled without the module prologue has no `__dirname`, so
        // its specifiers are resolved against the working directory.
        std::env::current_dir().unwrap_or_default()
    };
    let path = resolve(&specifier, &from_dir)
        .map_err(|message| error_value("MODULE_NOT_FOUND", message))?;
    load(&path)
}

/// The exports of the module at `path`, loading it first when necessary.
pub(super) fn load(path: &Path) -> Result<f64, f64> {
    if let Some(exports) = cached_exports(path) {
        return Ok(exports);
    }
    let object = module_object(path);
    let loaded = if has_json_extension(path) {
        load_json(path, object)
    } else {
        load_script(path)
    };
    match loaded {
        Ok(()) => Ok(get_property(object, "exports")),
        Err(error) => {
            // A module that failed to load is not cached, so a later `require`
            // retries it, as Node does.
            MODULES.with(|modules| modules.borrow_mut().remove(path));
            Err(error)
        }
    }
}

fn cached_exports(path: &Path) -> Option<f64> {
    MODULES.with(|modules| {
        modules
            .borrow()
            .get(path)
            .map(|object| get_property(*object, "exports"))
    })
}

fn module_object(path: &Path) -> f64 {
    if let Some(object) = MODULES.with(|modules| modules.borrow().get(path).copied()) {
        return object;
    }
    let object = new_module_object(path);
    MODULES.with(|modules| {
        modules.borrow_mut().insert(path.to_path_buf(), object);
    });
    object
}

fn new_module_object(path: &Path) -> f64 {
    let object = new_object();
    let filename = tagged_string(JsString::from(path.to_string_lossy().as_ref()));
    define_property(object, "id", filename);
    define_property(object, "filename", filename);
    define_property(
        object,
        "path",
        tagged_string(JsString::from(dir_name(path).to_string_lossy().as_ref())),
    );
    define_property(object, "exports", tagged_object(new_object()));
    define_property(object, "children", tagged_object(new_array(Vec::new())));
    tagged_object(object)
}

fn load_script(path: &Path) -> Result<(), f64> {
    let bytes = std::fs::read(path).map_err(|error| {
        error_value(
            "MODULE_LOAD_FAILED",
            format!("Cannot read module '{}': {error}", path.display()),
        )
    })?;
    let source = String::from_utf8_lossy(&bytes);
    let engine = Engine::new();
    let program = engine
        .compile_jit(&wrap_module(&source, path))
        .map_err(|error| {
            error_value(
                "MODULE_COMPILE_ERROR",
                format!("Cannot compile module '{}': {error}", path.display()),
            )
        })?;
    // The image must outlive the module body: a closure in `exports` points into
    // it. Nothing in this runtime is freed, so leaking the program matches the
    // lifetime of every other heap value.
    let program: &'static JitProgram = Box::leak(Box::new(program));
    if program.run() != 0 {
        return Err(error_value(
            "MODULE_EXECUTION_FAILED",
            format!("Module '{}' threw an exception", path.display()),
        ));
    }
    Ok(())
}

fn load_json(path: &Path, object: f64) -> Result<(), f64> {
    let bytes = std::fs::read(path).map_err(|error| {
        error_value(
            "MODULE_LOAD_FAILED",
            format!("Cannot read module '{}': {error}", path.display()),
        )
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let value = json::parse(&text).map_err(|message| {
        error_value(
            "MODULE_COMPILE_ERROR",
            format!("Cannot parse module '{}': {message}", path.display()),
        )
    })?;
    let pointer = object_pointer(object).ok_or_else(|| {
        error_value(
            "MODULE_LOAD_FAILED",
            "module object is not an object".into(),
        )
    })?;
    define_property(pointer, "exports", value);
    Ok(())
}

/// The error object a failed `require` or `import` throws.
pub(super) fn error_value(code: &str, message: String) -> f64 {
    let object = new_object();
    define_property(object, "name", tagged_string(JsString::from("Error")));
    define_property(object, "code", tagged_string(JsString::from(code)));
    define_property(
        object,
        "message",
        tagged_string(JsString::from(message.as_str())),
    );
    tagged_object(object)
}

/// The text an uncaught exception is reported as: `name: message` for the error
/// objects `require` raises, and the ordinary string form for anything else.
pub(super) fn exception_text(value: f64) -> String {
    if object_pointer(value).is_some() {
        let message = get_property(value, "message");
        if is_string(message) {
            let name = get_property(value, "name");
            let name = if is_string(name) {
                to_js_string(name).to_std_string_lossy()
            } else {
                "Error".to_string()
            };
            return format!("{name}: {}", to_js_string(message).to_std_string_lossy());
        }
    }
    format!("Uncaught {}", to_js_string(value).to_std_string_lossy())
}

// ---------------------------------------------------------------------------
// Inspection helpers
// ---------------------------------------------------------------------------

/// Forgets every loaded module, so the next `require` runs the file again.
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

/// The `exports` of the module at `filename`, if it has been loaded. Used by
/// tests; the value is a NaN-boxed runtime value, not a host type.
#[doc(hidden)]
pub fn module_exports(filename: &Path) -> Option<f64> {
    cached_exports(&canonical_filename(filename))
}

/// A property of a runtime value, as `value[key]` would read it.
#[doc(hidden)]
pub fn property(value: f64, key: &str) -> f64 {
    get_property(value, key)
}

/// The JavaScript `String(value)` form of a runtime value.
#[doc(hidden)]
pub fn inspect(value: f64) -> String {
    to_js_string(value).to_std_string_lossy()
}

// ---------------------------------------------------------------------------
// JSON modules
// ---------------------------------------------------------------------------

/// Parses `text` as a JSON value, as a JSON module's exports.
pub(super) fn parse_json(text: &str) -> Result<f64, String> {
    json::parse(text)
}

mod json {
    use sealion_string::JsString;

    use super::MAX_JSON_DEPTH;
    use crate::jit::objects::{define_property, new_array, new_object, tagged_object};
    use crate::jit::strings::{tagged_bool, tagged_null, tagged_string};

    /// Parses `text` as a JSON value and returns it as a runtime value.
    pub(super) fn parse(text: &str) -> Result<f64, String> {
        let mut parser = Parser {
            bytes: text.as_bytes(),
            at: 0,
            depth: 0,
        };
        parser.skip_whitespace();
        let value = parser.value()?;
        parser.skip_whitespace();
        if parser.at < parser.bytes.len() {
            return Err(format!("unexpected trailing input at byte {}", parser.at));
        }
        Ok(value)
    }

    struct Parser<'a> {
        bytes: &'a [u8],
        at: usize,
        depth: usize,
    }

    impl<'a> Parser<'a> {
        fn peek(&self) -> Option<u8> {
            self.bytes.get(self.at).copied()
        }

        fn skip_whitespace(&mut self) {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                self.at += 1;
            }
        }

        fn expect(&mut self, byte: u8) -> Result<(), String> {
            if self.peek() == Some(byte) {
                self.at += 1;
                Ok(())
            } else {
                Err(format!("expected '{}' at byte {}", byte as char, self.at))
            }
        }

        fn value(&mut self) -> Result<f64, String> {
            match self.peek() {
                Some(b'{') => self.object(),
                Some(b'[') => self.array(),
                Some(b'"') => {
                    let text = self.string()?;
                    Ok(tagged_string(JsString::from(text.as_str())))
                }
                Some(b't') => self.literal("true", tagged_bool(true)),
                Some(b'f') => self.literal("false", tagged_bool(false)),
                Some(b'n') => self.literal("null", tagged_null()),
                Some(b'-' | b'0'..=b'9') => self.number(),
                Some(byte) => Err(format!("unexpected '{}' at byte {}", byte as char, self.at)),
                None => Err("unexpected end of input".to_string()),
            }
        }

        fn literal(&mut self, text: &str, value: f64) -> Result<f64, String> {
            if self.bytes[self.at..].starts_with(text.as_bytes()) {
                self.at += text.len();
                Ok(value)
            } else {
                Err(format!("expected '{text}' at byte {}", self.at))
            }
        }

        fn number(&mut self) -> Result<f64, String> {
            let start = self.at;
            if self.peek() == Some(b'-') {
                self.at += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.at += 1;
            }
            if self.peek() == Some(b'.') {
                self.at += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.at += 1;
                }
            }
            if matches!(self.peek(), Some(b'e' | b'E')) {
                self.at += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.at += 1;
                }
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.at += 1;
                }
            }
            let text = std::str::from_utf8(&self.bytes[start..self.at])
                .map_err(|_| "number is not valid UTF-8".to_string())?;
            text.parse::<f64>()
                .map_err(|_| format!("invalid number '{text}' at byte {start}"))
        }

        fn string(&mut self) -> Result<String, String> {
            self.expect(b'"')?;
            let mut out = String::new();
            loop {
                match self.peek() {
                    None => return Err("unterminated string".to_string()),
                    Some(b'"') => {
                        self.at += 1;
                        return Ok(out);
                    }
                    Some(b'\\') => {
                        self.at += 1;
                        let escape = self
                            .peek()
                            .ok_or_else(|| "unterminated escape".to_string())?;
                        self.at += 1;
                        match escape {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{8}'),
                            b'f' => out.push('\u{c}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => out.push(self.code_point()?),
                            other => {
                                return Err(format!(
                                    "invalid escape '\\{}' at byte {}",
                                    other as char,
                                    self.at - 1
                                ));
                            }
                        }
                    }
                    Some(_) => {
                        let rest = &self.bytes[self.at..];
                        let text = std::str::from_utf8(rest)
                            .map_err(|_| "string is not valid UTF-8".to_string())?;
                        let ch = text
                            .chars()
                            .next()
                            .ok_or_else(|| "unterminated string".to_string())?;
                        out.push(ch);
                        self.at += ch.len_utf8();
                    }
                }
            }
        }

        /// A `\uXXXX` escape, joining a surrogate pair when one follows.
        fn code_point(&mut self) -> Result<char, String> {
            let high = self.hex4()?;
            if (0xD800..0xDC00).contains(&high)
                && self.bytes[self.at..].starts_with(b"\\u")
                && let Ok(low) = self.hex4_at(self.at + 2)
                && (0xDC00..0xE000).contains(&low)
            {
                self.at += 6;
                let combined = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
                return Ok(char::from_u32(combined).unwrap_or('\u{fffd}'));
            }
            Ok(char::from_u32(high).unwrap_or('\u{fffd}'))
        }

        fn hex4(&mut self) -> Result<u32, String> {
            let value = self.hex4_at(self.at)?;
            self.at += 4;
            Ok(value)
        }

        fn hex4_at(&self, at: usize) -> Result<u32, String> {
            let digits = self
                .bytes
                .get(at..at + 4)
                .ok_or_else(|| "truncated escape".to_string())?;
            let text = std::str::from_utf8(digits).map_err(|_| "invalid escape".to_string())?;
            u32::from_str_radix(text, 16).map_err(|_| format!("invalid escape '\\u{text}'"))
        }

        fn array(&mut self) -> Result<f64, String> {
            self.enter()?;
            self.expect(b'[')?;
            let mut elements = Vec::new();
            self.skip_whitespace();
            if self.peek() == Some(b']') {
                self.at += 1;
                self.depth -= 1;
                return Ok(tagged_object(new_array(elements)));
            }
            loop {
                self.skip_whitespace();
                elements.push(self.value()?);
                self.skip_whitespace();
                match self.peek() {
                    Some(b',') => self.at += 1,
                    Some(b']') => {
                        self.at += 1;
                        self.depth -= 1;
                        return Ok(tagged_object(new_array(elements)));
                    }
                    _ => return Err(format!("expected ',' or ']' at byte {}", self.at)),
                }
            }
        }

        fn object(&mut self) -> Result<f64, String> {
            self.enter()?;
            self.expect(b'{')?;
            let object = new_object();
            self.skip_whitespace();
            if self.peek() == Some(b'}') {
                self.at += 1;
                self.depth -= 1;
                return Ok(tagged_object(object));
            }
            loop {
                self.skip_whitespace();
                let key = self.string()?;
                self.skip_whitespace();
                self.expect(b':')?;
                self.skip_whitespace();
                let value = self.value()?;
                define_property(object, &key, value);
                self.skip_whitespace();
                match self.peek() {
                    Some(b',') => self.at += 1,
                    Some(b'}') => {
                        self.at += 1;
                        self.depth -= 1;
                        return Ok(tagged_object(object));
                    }
                    _ => return Err(format!("expected ',' or '}}' at byte {}", self.at)),
                }
            }
        }

        fn enter(&mut self) -> Result<(), String> {
            self.depth += 1;
            if self.depth > MAX_JSON_DEPTH {
                return Err("JSON value is nested too deeply".to_string());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Tree {
        dir: PathBuf,
    }

    impl Tree {
        fn new() -> Self {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "sealion_require_unit_{}_{}",
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = self.dir.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, text).unwrap();
            path
        }

        fn real(&self, name: &str) -> PathBuf {
            self.dir.join(name).canonicalize().unwrap()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_module_wrapper_declares_the_commonjs_bindings() {
        let wrapped = wrap_module("exports.x = 1;", Path::new("/tmp/pkg/main.js"));
        assert!(wrapped.starts_with("var module = __sealion_module(\"/tmp/pkg/main.js\");"));
        assert!(wrapped.contains("var exports = module.exports;"));
        assert!(wrapped.contains("var __filename = \"/tmp/pkg/main.js\";"));
        assert!(wrapped.contains("var __dirname = \"/tmp/pkg\";"));
        assert!(wrapped.contains("exports.x = 1;"));
        assert!(wrapped.ends_with("0;\n"));
    }

    #[test]
    fn the_script_wrapper_keeps_the_completion_value() {
        let wrapped = wrap_script("1 + 2 * 3;", Path::new("/tmp/pkg/main.js"));
        assert!(wrapped.contains("var module = __sealion_module("));
        assert!(!wrapped.contains("0;\n"));
        assert!(wrapped.trim_end().ends_with("1 + 2 * 3;"));
    }

    #[test]
    fn the_wrapper_escapes_the_filename() {
        let wrapped = wrap_module("", Path::new("/tmp/we\"ird\\dir\\na.js"));
        assert!(
            wrapped.contains(r#""/tmp/we\"ird\\dir\\na.js""#),
            "{wrapped}"
        );
    }

    #[test]
    fn the_wrapper_drops_a_shebang_and_a_bom() {
        let source = "#!/usr/bin/env sealionjs\nexports.ok = 1;";
        let wrapped = wrap_module(source, Path::new("/tmp/a.js"));
        assert!(!wrapped.contains("#!"));
        assert!(wrapped.contains("exports.ok = 1;"));

        let bom = "\u{feff}exports.bom = 1;";
        let wrapped = wrap_module(bom, Path::new("/tmp/a.js"));
        assert!(wrapped.contains("exports.bom = 1;"));
        assert!(!wrapped.contains('\u{feff}'));
    }

    #[test]
    fn a_file_with_a_quote_in_its_name_still_compiles() {
        let tree = Tree::new();
        let file = tree.write("odd\"name.js", "module.exports = 1;");
        assert!(file.exists());
    }

    #[test]
    fn resolves_a_relative_file_with_and_without_an_extension() {
        let tree = Tree::new();
        let file = tree.write("dep.js", "");
        assert_eq!(resolve("./dep.js", &tree.dir).unwrap(), tree.real("dep.js"));
        assert_eq!(resolve("./dep", &tree.dir).unwrap(), file);
        assert!(
            resolve("dep", &tree.dir)
                .unwrap_err()
                .contains("Cannot find module 'dep'")
        );
    }

    #[test]
    fn resolves_an_extensionless_file_exactly() {
        let tree = Tree::new();
        let file = tree.write("script", "");
        assert_eq!(resolve("./script", &tree.dir).unwrap(), file);
    }

    #[test]
    fn resolves_a_directory_through_package_json_or_index() {
        let tree = Tree::new();
        tree.write("index_only/index.js", "");
        assert_eq!(
            resolve("./index_only", &tree.dir).unwrap(),
            tree.real("index_only/index.js")
        );

        tree.write("json_index/index.json", "{}");
        assert_eq!(
            resolve("./json_index", &tree.dir).unwrap(),
            tree.real("json_index/index.json")
        );

        tree.write("pkg/package.json", "{\"main\": \"src/entry\"}");
        tree.write("pkg/src/entry.js", "");
        assert_eq!(
            resolve("./pkg", &tree.dir).unwrap(),
            tree.real("pkg/src/entry.js")
        );

        tree.write("broken_main/package.json", "{\"main\": \"missing.js\"}");
        tree.write("broken_main/index.js", "");
        assert_eq!(
            resolve("./broken_main", &tree.dir).unwrap(),
            tree.real("broken_main/index.js")
        );
    }

    #[test]
    fn resolves_the_working_directory_and_its_parent() {
        let tree = Tree::new();
        tree.write("index.js", "");
        tree.write("nested/index.js", "");
        tree.write("nested/deep/inner.js", "");
        let nested = tree.dir.join("nested/deep");
        assert_eq!(
            resolve("..", &nested).unwrap(),
            tree.real("nested/index.js")
        );
        assert_eq!(
            resolve("./inner", &nested).unwrap(),
            tree.real("nested/deep/inner.js")
        );
        assert_eq!(resolve("../..", &nested).unwrap(), tree.real("index.js"));
    }

    #[test]
    fn resolves_packages_from_every_node_modules_directory() {
        let tree = Tree::new();
        tree.write("node_modules/outer/index.js", "");
        tree.write(
            "node_modules/outer/package.json",
            "{\"main\": \"index.js\"}",
        );
        tree.write("src/node_modules/inner/lib.js", "");
        tree.write("src/node_modules/inner/package.json", "{\"main\": \"lib\"}");

        let from = tree.dir.join("src");
        assert_eq!(
            resolve("outer", &from).unwrap(),
            tree.real("node_modules/outer/index.js")
        );
        assert!(
            resolve("inner/sub", &from)
                .unwrap_err()
                .contains("Cannot find module")
        );
        assert_eq!(
            resolve("inner", &from).unwrap(),
            tree.real("src/node_modules/inner/lib.js")
        );
    }

    #[test]
    fn resolution_failures_name_the_specifier_and_the_directory() {
        let tree = Tree::new();
        let error = resolve("./nope", &tree.dir).unwrap_err();
        assert!(error.contains("Cannot find module './nope'"), "{error}");
        assert!(error.contains(&tree.dir.display().to_string()), "{error}");

        let error = resolve("", &tree.dir).unwrap_err();
        assert!(error.contains("Cannot find module ''"), "{error}");
    }

    #[test]
    fn a_relative_path_that_escapes_the_project_still_resolves() {
        let tree = Tree::new();
        tree.write("sibling.js", "");
        let from = tree.dir.join("a/b");
        fs::create_dir_all(&from).unwrap();
        assert_eq!(
            resolve("../../sibling.js", &from).unwrap(),
            tree.real("sibling.js")
        );
    }

    #[test]
    fn canonical_filenames_are_absolute_and_normalised() {
        let tree = Tree::new();
        tree.write("dir/file.js", "");
        let relative = tree.dir.join("dir/../dir/file.js");
        assert_eq!(canonical_filename(&relative), tree.real("dir/file.js"));
        // A path that does not exist keeps its absolute form.
        let missing = tree.dir.join("missing.js");
        assert_eq!(canonical_filename(&missing), missing);
        let relative_missing = Path::new("definitely/not/here.js");
        assert!(canonical_filename(relative_missing).is_absolute());
    }

    fn parsed(text: &str) -> f64 {
        json::parse(text).unwrap()
    }

    #[test]
    fn json_scalars() {
        assert_eq!(inspect(parsed("42")), "42");
        assert_eq!(inspect(parsed("-1.5e3")), "-1500");
        assert_eq!(inspect(parsed("true")), "true");
        assert_eq!(inspect(parsed("false")), "false");
        assert_eq!(inspect(parsed("null")), "null");
        assert_eq!(inspect(parsed("\"text\"")), "text");
    }

    #[test]
    fn json_containers() {
        assert_eq!(inspect(parsed("[1, 2, 3]")), "1,2,3");
        assert_eq!(inspect(parsed("[]")), "");
        let object = parsed("{\"a\": 1, \"b\": {\"c\": [true]}}");
        assert_eq!(inspect(get_property(object, "a")), "1");
        assert_eq!(
            inspect(get_property(get_property(object, "b"), "c")),
            "true"
        );
        assert_eq!(inspect(get_property(parsed("{}"), "missing")), "undefined");
    }

    #[test]
    fn json_strings_decode_escapes() {
        assert_eq!(inspect(parsed(r#""a\"b""#)), "a\"b");
        assert_eq!(inspect(parsed(r#""a\\b""#)), "a\\b");
        assert_eq!(inspect(parsed(r#""a\/b""#)), "a/b");
        assert_eq!(inspect(parsed(r#""a\nb\tc\rd""#)), "a\nb\tc\rd");
        assert_eq!(inspect(parsed(r#""\u0041\u00e9""#)), "Aé");
        assert_eq!(inspect(parsed(r#""\ud83e\uddad""#)), "🦭");
        // A lone surrogate degrades to the replacement character.
        assert_eq!(inspect(parsed(r#""\ud800""#)), "\u{fffd}");
    }

    #[test]
    fn json_whitespace_is_significant_only_between_tokens() {
        assert_eq!(
            inspect(parsed(" \n\t{\r \"a\" : [ 1 , 2 ] } \n")),
            "[object Object]"
        );
        assert_eq!(
            inspect(get_property(parsed(" \n[ 1 , 2 ] \n"), "length")),
            "2"
        );
    }

    #[test]
    fn json_rejects_malformed_input() {
        for text in [
            "",
            "{",
            "[1,]",
            "{\"a\"}",
            "{\"a\": }",
            "tru",
            "1 2",
            "\"unterminated",
            "\"bad\\escape\"",
            "\"\\u12\"",
            "01x",
            "-",
        ] {
            assert!(json::parse(text).is_err(), "should reject {text:?}");
        }
    }

    #[test]
    fn json_rejects_deeply_nested_input() {
        let text = format!(
            "{}{}",
            "[".repeat(MAX_JSON_DEPTH + 2),
            "]".repeat(MAX_JSON_DEPTH + 2)
        );
        assert!(json::parse(&text).is_err());
        let text = format!("{}{}", "[".repeat(8), "]".repeat(8));
        assert!(json::parse(&text).is_ok());
    }

    #[test]
    fn exception_text_names_error_objects() {
        let error = error_value("MODULE_NOT_FOUND", "Cannot find module 'x'".to_string());
        assert_eq!(exception_text(error), "Error: Cannot find module 'x'");
        assert_eq!(
            exception_text(tagged_string(JsString::from("boom"))),
            "Uncaught boom"
        );
        assert_eq!(exception_text(42.0), "Uncaught 42");
        assert_eq!(exception_text(tagged_undefined()), "Uncaught undefined");
    }

    #[test]
    fn module_objects_carry_the_commonjs_fields() {
        let object = new_module_object(Path::new("/tmp/pkg/main.js"));
        assert_eq!(inspect(get_property(object, "id")), "/tmp/pkg/main.js");
        assert_eq!(
            inspect(get_property(object, "filename")),
            "/tmp/pkg/main.js"
        );
        assert_eq!(inspect(get_property(object, "path")), "/tmp/pkg");
        assert_eq!(inspect(get_property(object, "exports")), "[object Object]");
        assert_eq!(inspect(get_property(object, "children")), "");
    }

    #[test]
    fn the_module_object_helper_is_idempotent() {
        let tree = Tree::new();
        let file = tree.write("idempotent.js", "");
        let first = module_object(&file);
        let second = module_object(&file);
        assert_eq!(first.to_bits(), second.to_bits());
        assert!(cached_paths().contains(&file));
    }

    #[test]
    fn the_cache_starts_empty_after_a_clear() {
        let tree = Tree::new();
        let file = tree.write("cleared.js", "");
        module_object(&file);
        assert!(module_exports(&file).is_some());
        clear_cache();
        assert!(module_exports(&file).is_none());
        assert!(cached_paths().is_empty());
    }
}
