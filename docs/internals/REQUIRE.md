# CommonJS `require` in the JIT runtime

This document specifies `require` — the CommonJS module system of the dynamic
(JIT) runtime. It covers the module wrapper and the bindings it injects, the
resolution algorithm, the module cache and its circular-require behaviour, how a
module is compiled while the program is running, how failures become catchable
JavaScript exceptions, and what is deliberately left out.

The code lives in `sealion-engine/src/jit/require.rs`; the compiler-side call
sequence is in `compiler/call.rs` (`compile_require_call`), and the host helper
declarations are in `builtins/mod.rs`. `docs/internals/OBJECTS.md` describes the
object model the module objects are built from.

## 1. Scope

`require` exists only in the dynamic runtime. A program that calls it cannot be
compiled for the AOT backend: the static backend has no object model, no strings
and no host helpers, so `require(...)` is rejected there with the usual
`requires the dynamic runtime` error and, in the in-process JIT, that error makes
the engine retry with the dynamic backend.

Supported:

| Feature | Behaviour |
| --- | --- |
| Relative specifiers | `./x`, `../x`, `.`, `..` resolved against the requiring module |
| Absolute specifiers | `/x/y` |
| File extensions | exact file, then `x.js`, then `x.json` |
| Directories | `package.json` `main`, then `index.js`, then `index.json` |
| Bare specifiers | `node_modules/<specifier>` in the module's directory and every ancestor |
| JSON modules | `.json` files are parsed into values; `module.exports` is that value |
| Module cache | one evaluation per canonical path per thread |
| Circular requires | the partially filled `exports` object is returned |
| Bindings | `module`, `exports`, `require`, `__filename`, `__dirname` |
| Errors | a failed `require` throws a catchable object with `code`, `name`, `message` |

Not supported: built-in ("core") modules such as `fs`, `path` or `assert` (see
§10), file URLs (`file://`), `.mjs`/ES modules (see
[`IMPORT_EXPORT.md`](IMPORT_EXPORT.md)), `require.resolve`,
`require.cache`, `require.main`, `module.loaded`, `module.parent`,
`module.require`, `module.paths`, `NODE_PATH`, package `exports`/`imports` maps,
conditional `main`, and resolution through `.node` native addons.

## 2. The module wrapper

The host owns the source text it compiles, so the CommonJS bindings are injected
as a source prologue instead of being passed as values. `wrap_module` turns

```js
module.exports = { answer: 42 };
```

into

```js
var module = __sealion_module("<absolute path>");
var exports = module.exports;
var __filename = "<absolute path>";
var __dirname = "<directory>";
module.exports = { answer: 42 };
0;
```

Both functions take the module's canonical path (see
`require::canonical_filename`), which is what `__filename`, `module.id` and the
resolution base are derived from. The prologue is generated every time a module
is compiled: once by `require` for every file it loads, and once by the CLI for
the entry file. The two forms differ only in the tail:

| Function | Tail | Used by | `main` returns |
| --- | --- | --- | --- |
| `wrap_module` | `0;` | `require` | `0`, or `1` if the body threw |
| `wrap_script` | nothing | the entry file | the value of the last statement |

`require` needs the `0` sentinel because a program's entry point returns the
integer value of the script's completion value; without the sentinel an ordinary
module could end with a statement whose value is non-zero and look like a
failure. The entry file keeps the completion value because that is what
`sealionjs` reports as its exit code — the same convention the whole test suite
uses.

Consequences of the prologue being source text:

- `__filename` and `__dirname` are compile-time string literal constants, so they
  fold to a literal like any other string.
- The path and directory are escaped for a double-quoted literal: `\`, `"`, the
  control characters, and U+2028/U+2029.
- A leading byte-order mark and a `#!` shebang line are dropped before the
  prologue is prepended; a shebang is not legal outside the first line of a file.
- A `"use strict"` directive in the original source is no longer in a directive
  prologue, so it has no effect. The engine does not implement strict-mode
  semantics anyway.
- The bindings are `var`s of the script scope, visible to the whole module body
  including nested functions, exactly like the parameters of Node's wrapper
  function. A module that redeclares one of the five names shadows it.
- `this` at the top of a module is `undefined`, not `module.exports`: the wrapper
  is a script, not a function.
- `__sealion_module` is an internal global function (§7). It is the only new
  binding a program sees; there is no `global` object to attach it to.

## 3. Resolution

`require::resolve(specifier, from_dir)` returns the canonical path a specifier
names, or an error message. It is public and pure — it reads the file system but
loads nothing — so it is unit-tested on its own.

```text
resolve(specifier, from_dir):
    if specifier is "" -> fail "Cannot find module ''"
    if specifier starts with "./", "../", "/", or is "." or "..":
        return load_as_path(from_dir / specifier)
    for ancestor in from_dir and every ancestor:
        if load_as_path(ancestor / "node_modules" / specifier) succeeds:
            return it
    fail "Cannot find module '<specifier>' from '<from_dir>'"

load_as_path(base, depth):
    if depth > 8: fail                      # package.json "main" cycles
    if base is a file:                        return canonical(base)
    for extension in ["js", "json"]:
        if base + "." + extension is a file:  return canonical(that)
    if base is a directory:
        if base/package.json has a string "main":
            if load_as_path(base / main, depth + 1) succeeds: return it
        for name in ["index.js", "index.json"]:
            if base / name is a file:         return canonical(base / name)
    fail
```

Notes:

- Every result is canonicalised (`realpath`), so `./x`, `./dir/../x` and
  `/abs/x` name one module and one cache entry. A path that cannot be
  canonicalised (it does not exist yet) is returned in absolute form; that path
  then fails to load.
- Windows-style `.\` and `..\` prefixes are recognised as relative and resolved
  the same way, although the JIT itself only runs on Linux x86-64.
- The specifier is coerced with `ToString`, like Node's own argument check: a
  non-string becomes its string form, and `require()` looks for a module named
  `undefined` and fails.
- A `package.json` whose `main` points at a missing file falls back to
  `index.js`, which is more forgiving than Node.
- Bare specifiers are looked up in `node_modules` directories only; there is no
  global search path.
- The search of ancestors is bounded by the file system root, so a project inside
  `/tmp/project` also sees `/tmp/node_modules` and `/node_modules`.

## 4. Module objects and the cache

Each module is represented by a plain object built from the object model of
[`OBJECTS.md`](OBJECTS.md):

```js
{
  id:       "/abs/path/file.js",   // canonical path
  filename: "/abs/path/file.js",
  path:     "/abs/path",           // the directory: same as __dirname
  exports:  {},                    // replaced whenever the body assigns it
  children: []                     // always empty
}
```

`id` and `filename` are the same value; Node distinguishes them only for entries
and packages. `children` exists so that code that reads it does not break; it is
never populated.

The cache is a thread-local `HashMap<PathBuf, f64>` from canonical path to the
module object. It is per thread because `require` runs on the thread that
executes the module body, and every value it hands back is reachable only from
that thread.
Nothing is ever evicted — like every other heap value in this runtime, a module
lives for the rest of the process — but `require::clear_cache()` empties it, and
a module that fails to load is removed so the next `require` retries it (Node's
behaviour).

Loading a path is:

```text
load(path):
    if path is cached:                  return cache[path].exports  # partial, §4
    module = new module object; cache[path] = module
    if path ends in ".json": parse the file; module.exports = value
    else:                   compile the wrapped source; run it
    on failure: remove cache[path]; throw
    return module.exports
```

The object is inserted **before** the body runs, which is what makes a circular
`require` return the partially filled exports object instead of recursing
forever.

Because the cache is keyed by path, two files that `require` each other get one
`exports` object each, and a module that requires itself gets its own partial
exports:

```js
// a.js
exports.name = 'a';
var b = require('./b.js');   // b.js requires a.js and sees { name: 'a' }
exports.fromB = b.name;
```

## 5. Compiling a module at run time

`require` is a host helper called from compiled code, so loading a module happens
inside a running program: the host reads the file, builds a fresh
`Engine`, compiles the wrapped source with `compile_jit`, publishes the image,
and calls its entry point.

```rust
let program = Engine::new().compile_jit(&wrap_module(&source, path))?;
let program: &'static JitProgram = Box::leak(Box::new(program));
if program.run() != 0 { /* the body threw */ }
```

Three consequences:

- **Images are leaked on purpose.** A closure in `module.exports` points into the
  module's image, so the `JitProgram` must outlive the module body. Leaking
  matches the lifetime of every other value in this runtime; there is no
  garbage collector to return it to and no unmap path that could invalidate a
  live closure.
- **Compilation is nested.** A `require` call may compile and publish an image
  while another image is executing. This is safe because the compiler and
  loader keep no per-image global state: shapes, prototypes, function records,
  strings and the module cache are process- or thread-global, so values cross
  module boundaries and inline caches simply miss on a foreign shape until they
  are filled.
- **Options are default.** Required files are always parsed as plain JavaScript
  with the default `CompileOptions`, whatever flags the entry file was compiled
  with. A `.ts` file is not transpiled by `require`.

The exit code of the module's `main` is the only failure signal available across
the image boundary: `0` means the body completed, `1` means it threw. The
engine's `main` clears the exception slot before returning, so the thrown value
itself cannot be recovered from outside; `require` raises a fresh error object
for it (§6).

## 6. Errors

A failed `require` throws an ordinary JavaScript exception, so `try`/`catch` and
`finally` work as usual. Host helpers cannot raise by themselves — they have no
way to reach the calling module's exception slot — so the compiler passes the
address of that slot to the helper:

```text
sealion_require(specifier: f64, dirname: f64, exception: i64) -> f64
```

`sealion_require` writes `[1, error]` into the 16-byte
`sealion_exception` slot on failure and returns `undefined`; the generated code
then runs the same exception check it runs after every call, which unwinds to the
enclosing handler or terminates the program with status `1`. On success the
helper returns the exports value and leaves the slot alone.

The error object is a plain object, since the engine has no `Error` constructor:

| `code` | Raised when |
| --- | --- |
| `MODULE_NOT_FOUND` | Resolution failed |
| `MODULE_LOAD_FAILED` | The file could not be read |
| `MODULE_COMPILE_ERROR` | The source or the JSON did not parse or compile |
| `MODULE_EXECUTION_FAILED` | The module body threw |

```js
try {
  require('./optional-dependency');
} catch (error) {
  console.log(error.code);     // "MODULE_NOT_FOUND"
  console.log(error.message);  // "Cannot find module './optional-dependency' from '/app'"
}
```

An uncaught exception terminates the program with status `1` and, because the
engine now reports it, prints one line on standard error: `name: message` for an
object with a `message` string, and `Uncaught <value>` for anything else.

## 7. Host helper ABI

Three symbols join the runtime's helper table (`jit/artifact.rs::resolve_external`):

| Symbol | Signature | Purpose |
| --- | --- | --- |
| `sealion_require` | `(f64, f64, i64) -> f64` | specifier, calling `__dirname` (`undefined` outside a module), exception slot |
| `sealion_module_object` | `f64 -> f64` | the `module` object of the prologue, created on demand |
| `sealion_report_exception` | `f64 -> ()` | prints an uncaught exception from `main` |

`sealion_module_object` is reached from source as the internal global function
`__sealion_module(path)`; `require` is a global builtin dispatched at compile
time by `compile_require_call`. Both are `typeof "function"`, and `require` must
be called directly: `var r = require; r('./x')` is not supported, because a
builtin function has no first-class value in this engine — the same restriction
that applies to `isNaN` and `Number`.

Options for `require`'s own `dir` argument are resolved at compile time from the
`__dirname` binding. A program compiled without the wrapper (for example
`Engine::compile_jit` on a bare script) has no `__dirname`, passes `undefined`,
and the helper falls back to the process's working directory.

## 8. Program entry and the CLI

`sealionjs file.js` wraps the file with `wrap_script`, so the entry file is a
module too: it has `module`, `exports`, `require`, `__filename` and `__dirname`,
and `require('./x')` resolves against the file's own directory rather than the
working directory. The exit code remains the value of the last statement, as
before, so a program can still be tested with `main`'s return value.

`--artifact` bakes the same wrapper into the precompiled image, and
`--run-artifact` executes it unchanged, resolving `require`s against the
directory the entry file was compiled in. The artifact cache key includes the
entry path for that reason. The `--output`, `--object`, `--emit-ir` and
`--target` paths do not wrap the entry file: they are AOT, and `require` is not
available there.

## 9. Testing

- `sealion-engine/src/jit/require.rs` tests resolution, the wrapper text, the
  JSON parser and the module object, without running any code.
- `sealion-engine/tests/require.rs` builds throw-away projects in the temporary
  directory and runs CommonJS programs in process: sibling and parent paths,
  extensions, directories, `package.json`, `node_modules`, JSON modules, cache
  identity, circular and self requires, closure exports, catchable and uncaught
  failures, and cache clearing.
- `sealionjs/tests/cli.rs` runs the CLI end to end: relative requires from
  another working directory, JSON and directory modules, caught and uncaught
  failures, shebang entry files, precompiled module artifacts, and the AOT
  rejection.

## 10. Extension points

Two things are deliberately missing and have a defined place to land:

**Core modules.** Node resolves `fs`, `path`, `assert`, `os`, `process` and the
rest before it looks at `node_modules`. The place for that is a table consulted
at the top of `resolve` — a `fn core_module(name: &str) -> Option<f64>` that
builds the module's exports from host helpers — before the ancestor walk. None
are implemented yet, so `require('fs')` currently raises `MODULE_NOT_FOUND`;
implementing them is the `0.11.0 (NodeJS modules)` roadmap item.

**ES modules.** `import`/`export` need a module record, linking and live
bindings, which this wrapper-based design cannot express — they are lowered
directly by the compiler instead. See
[`IMPORT_EXPORT.md`](IMPORT_EXPORT.md); resolution is shared, so
`require::resolve_with` is the seam between the two module systems.
