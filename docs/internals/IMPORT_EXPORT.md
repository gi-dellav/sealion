# ECMAScript modules (`import`/`export`) in the JIT runtime

This document specifies the ES module (`import`/`export`) support of the dynamic
(JIT) runtime: how a module is recognised, how a specifier is resolved, what a
module record and its namespace object are, how imports and exports are lowered
so that bindings stay live, how cycles are evaluated, what the host ABI is, how
failures propagate, and what is deliberately left out.

The code lives in `sealion-engine/src/jit/esm.rs` (loader, module records,
resolution and the host helpers), `sealion-engine/src/compiler/esm.rs` (the
lowering of the module statements), `sealion-engine/src/plan/planner.rs`
(export and import tables), and `sealion-engine/src/jit/require.rs` (resolution
is shared with CommonJS — see [`REQUIRE.md`](REQUIRE.md)).
`docs/internals/OBJECTS.md` describes the object model the namespace object is
built from and `docs/internals/CLOSURE.md` the environment records the hidden
bindings live in.

## 1. Scope

ES modules exist only in the dynamic runtime. `import`/`export` compile to
property reads and writes of a namespace object, so a program that uses them
cannot be compiled by the AOT backend: the static backend has no object model
and no host helpers, and the compiler rejects the module statements with the
usual `requires the dynamic runtime` error. In the in-process JIT that error
makes the engine retry with the dynamic backend.

Supported:

| Feature | Behaviour |
| --- | --- |
| `import "./x.mjs"` | evaluates the dependency for its side effects |
| `import d from "./x.mjs"` | the dependency's `default` export |
| `import * as ns from "./x.mjs"` | the dependency's namespace object |
| `import { a, b as c } from "./x.mjs"` | named imports, with aliasing |
| `import d, { a } from` / `import d, * as ns from` | the combinations above |
| `export const/let/var` | live bindings, initialised in place |
| `export function f` / `export class C` | live bindings, available from module entry |
| `export default <expression>` | evaluated once, exported as `default` |
| `export default function/class` | named or anonymous |
| `export { a, b as c }` | aliases of module-level bindings, live |
| `export { a } from "./x.mjs"` | re-export, copied when the statement runs |
| `export * from "./x.mjs"` | every name of the source except `default` |
| `export * as ns from "./x.mjs"` | the source namespace as one name |
| Relative, absolute and bare specifiers | resolved like `require`, see §3 |
| Extensions | exact file, then `.mjs`, `.js`, then `.json` |
| Directories | `package.json` `main`, then `index.mjs`, `index.js`, `index.json` |
| Cycles | the partially filled namespace of the evaluating module |
| CommonJS interop | `default` plus every own enumerable export of a CJS module |
| JSON interop | a namespace whose only export is `default` |
| Errors | a failed import aborts the module with a `code`/`name`/`message` error |

Not supported: top-level `await`, dynamic `import()`, `import.meta`, import
attributes (`with { type: "json" }`), modules with a `Symbol.toStringTag`
namespace, namespace objects that are frozen or that throw on unknown names,
live re-exports (`export ... from` copies, see §6.3), live *CommonJS* bindings (a
CJS export object is copied, not aliased), the `.mjs`/`.cjs` distinction inside
TypeScript sources, and resolution through package `exports`/`imports` maps.

An ES module is compiled as a module, not as a CommonJS wrapper, so `module`,
`exports`, `__filename` and `__dirname` are not bindings in it. `require` is
still *callable*, because it is a compile-time builtin of the engine rather than
a binding: with no `__dirname` to resolve against, its specifiers are resolved
against the process's working directory (§8), so an absolute path is the
portable way to reach a CommonJS dependency from an ES module.

## 2. Module kinds

A file reachable from an `import` is loaded as one of three kinds. The kind is
decided by the file itself, not by who imports it:

| Kind | Recognition | Namespace |
| --- | --- | --- |
| JSON | extension `.json` | `{ default: <parsed value> }` |
| CommonJS | extension `.cjs`, or no top-level `import`/`export` | `{ default: module.exports, ...own keys }` |
| ES module | extension `.mjs`, or any top-level `import`/`export` | the module's own namespace object |

The CommonJS/ES module split uses the parsed AST (`esm::kind`, via
`esm::uses_module_syntax`): a file is an ES module when it parses as a module
and its body contains at least one module declaration. A file that only *looks*
like a module in a comment or a string is therefore still CommonJS, a `.js` file
that uses `import` needs no configuration, and a file that does not parse as a
module at all — including TypeScript — is classified by its extension.

Two consequences worth stating explicitly:

- **The kind is per file, and so is the cache of §4.** A file imported once as
  an ES module and once through `require` is loaded twice, with two sets of
  bindings. Node's `type` field would prevent that; this runtime has no
  `package.json` support for it.
- **CommonJS interop copies.** Interop builds a fresh namespace object whose
  `default` is `module.exports` and whose other properties are the own
  enumerable keys of that value at link time. Mutating `module.exports.x`
  afterwards is not visible through the namespace.

## 3. Resolution

`esm::resolve(specifier, from_dir)` is the ES module half of
`require::resolve`: the same algorithm, with `.mjs` tried before `.js`
(the shared implementation is `require::resolve_with`).

```text
resolve(specifier, from_dir):
    if specifier is "" -> fail "Cannot find module ''"
    if specifier is relative ("./", "../", "." , "..", ".\\", "..\\") or absolute:
        return load_as_path(from_dir / specifier)
    for ancestor in from_dir and every ancestor:
        if load_as_path(ancestor / "node_modules" / specifier): return it
    fail "Cannot find module '<specifier>' from '<from_dir>'"

load_as_path(base):
    if base is a file:                       return canonical(base)
    for extension in ["mjs", "js", "json"]:
        if base + "." + extension is a file: return canonical(that)
    if base is a directory:
        if base/package.json has a string "main" and it resolves: return it
        for extension in ["mjs", "js", "json"]:
            if base/index.<extension> is a file: return canonical(that)
    fail
```

Notes:

- Every result is canonicalised, so `./x.mjs`, `./dir/../x.mjs` and
  `/abs/x.mjs` name one module and one cache entry.
- Unlike Node, an extension-less specifier is accepted and the extension is
  tried; unlike `require`, `.mjs` wins over `.js`.
- A bare specifier is looked up in `node_modules` directories only; there is no
  global search path and no `NODE_PATH`.
- Specifiers are resolved **from the importing module's directory**, which the
  compiler embeds as a string literal (see §6). A module compiled without a
  module path resolves against the process's working directory, exactly like a
  `require` compiled without `__dirname`.

## 4. Module records and the namespace object

A module record is a thread-local entry keyed by canonical path:

```text
Entry {
  namespace: f64,                       // the namespace object, a plain object
  state:     Evaluating | Evaluated,
}
```

The *namespace object* is an ordinary object of the object model in
[`OBJECTS.md`](OBJECTS.md) with one hidden property, `"[[Module]]"`, holding the
canonical path. Hidden properties are invisible to `Object.keys`, `for...in`
and property access, so the namespace of a module that exports `x` reads as
`{ x }` and nothing else. The object is created **before** the module body runs
and is never replaced, so a cycle can hand out the partially filled object of a
module that is still evaluating (§5).

`exports` are data properties, written by the module as it runs (§6). Reads by
an importer go through the same object, so a name that the module has not
written yet reads as `undefined` rather than throwing. That is the observable
difference from the specification's temporal dead zone, and it is what makes
cycles usable.

The cache is per thread, because every value it hands back is reachable only
from the thread that ran the module. Nothing is evicted — like every other heap
value in this runtime, a module lives for the rest of the process — but
`esm::clear_cache()` empties it, and a module that fails to load is removed so
the next import retries it.

```text
load(path):
    if path is cached:                 return cache[path].namespace   # §5
    if path is JSON:                   return { default: parse(file) }
    if path is CommonJS:               return interop(require::load(path))
    namespace = new namespace object
    cache[path] = { namespace, Evaluating }
    compile the file as an ES module and run it
    on failure: remove cache[path]; throw
    cache[path].state = Evaluated
    return namespace
```

`interop(exports)` is a fresh namespace object with `default: exports` and one
property per own enumerable key of `exports` when that value is an object.
Nothing is shared, so interop is a snapshot (see §2).

## 5. Linking, evaluation order and cycles

There is no separate linking phase. A module is linked and evaluated by running
its body: each `import` statement calls the loader, which returns the
dependency's namespace before the importing module continues. Statements run in
source order, which for the module declarations of a normal file is the order
the specification evaluates dependencies in.

The one visible difference from the specification's *instantiation* phase is
that imports are not hoisted above the body: a file that writes

```js
console.log('before');
import './side.mjs';
```

prints `before` first, where the specification evaluates `side.mjs` before any
statement of the importing module. Keep module declarations at the top of a file
and the two orders agree.

The cache entry is inserted before the body runs, so a cycle terminates:

```js
// a.mjs
import { b } from './b.mjs';              // loads and runs b.mjs, which imports a.mjs
export function a() { return 'a' + b(); }
export const later = 'set after the import';

// b.mjs
import { a, later } from './a.mjs';       // a.mjs is Evaluating: partial namespace
export function b() { return 'b'; }
export function callA() { return a(); }   // works: `a` was published at a.mjs entry
export function read() { return later; }  // `undefined` until a.mjs reaches the const
```

`a` is visible inside `b.mjs` although `a.mjs` has not run a single statement
yet, because `export function` is registered at *entry* of `a.mjs` (§6.1) — the
hoisted function declarations are published before the first `import` statement
executes. `later` is a `const`, so it is registered when its declaration runs:
`read()` returns `undefined` until then (and its current value afterwards),
where the specification would refuse the read as a temporal-dead-zone violation
unless `read()` is called after `a.mjs` finished.

## 6. Lowering

The compiler handles the five module statements directly; there is no source
rewriting (unlike the CommonJS wrapper of `REQUIRE.md`) and no extra AST pass.

### 6.1 Module entry

An ES module is compiled with `CompileOptions::esm` set, so the parser produces
a module program and the planner adds one hidden binding to the module scope:

```js
var __sealion_namespace = <namespace of this module>;
```

Code generation emits the call at function entry, **before** the hoisted
function declarations are stored, so that `export function` is registered in the
namespace before any statement of the body runs and before any cycle can read
it:

```text
__sealion_namespace = sealion_module_namespace("<canonical path>");
```

The path is the `module_path` compile option, defaulting to `"<anonymous>"` for
a module compiled without one. The path, the module's directory and the hidden
binding names are interned by the planner, so they live as long as the process
does — a few bytes per compiled module, like the string literals it registers. `sealion_module_namespace` returns the namespace
of a module the loader is evaluating (creating and caching one when the module
was not reached through the loader, which is what a direct
`Engine::compile_jit` call does).

An ES module's script returns `0` instead of the value of its last statement:
the exit code of a module is the exit code of the program, and a thrown
exception is reported through the exception slot, not through the completion
value.

### 6.2 `import`

Every import declaration gets a hidden module-scope binding for the namespace it
imports:

```js
import { a, b as c } from './m.mjs';
```

lowers to

```js
var __sealion_import_0 = sealion_import("./m.mjs", "<module directory>", <exception slot>);
```

plus a module-scope slot for each of `a` and `c`. Those slots are declared as
constants and are never written: they exist so that name resolution finds the
import, not to hold a value. Within the module, **a read of `a` is a read of
`__sealion_import_0.a`** — the planner records `a → (__sealion_import_0,
"a")` in `Program::imports` and the identifier compiles to a property load with
an inline cache, not to a slot load. That is what makes imported bindings live:
the importer always sees what the exporter currently has.

`import * as ns` binds the namespace object directly and needs no read-through.
`import './m.mjs'` still calls the loader (the side effects are the point) and
discards the value.

Imported bindings are constants: they are added to the module scope's `const`
set, so `x = 1`, `x++` and `for (x of ...)` over an imported name are refused at
compile time with `assignment to a constant variable` — the specification's
`TypeError`, detected earlier.

### 6.3 `export`

An exported binding is a **module-level binding plus a write-through to the
namespace**. The planner records `local name → [exported names]` in
`Program::exports`; every store to a module-level binding of that name (initial
value, assignment, compound assignment, `++`/`--`, `for...of` target, hoisted
function declaration) is followed by a write of the same value into the
namespace:

```js
export let count = 0;
count += 1;
```

behaves as

```js
let count = 0; __sealion_namespace.count = count;
count += 1;    __sealion_namespace.count = count;
```

The write-through is emitted by the single store path of the compiler
(`support::store_var`, shared by every construct that writes a variable), so
there is no way to update an exported binding without updating the namespace.
Because a store is a `set` on an object the module itself owns, the inline cache
of the site makes the second and later writes a shape check and a store.

`export { a as b }` adds no code: it only records the alias `a → b`.
`export * from './m.mjs'` and `export { a as b } from './m.mjs'` import the
namespace like an `import` and copy names out of it once, at the statement:

```text
export * from './m.mjs'        => sealion_export_star(__sealion_namespace, __sealion_import_0)
export { a as b } from './m.mjs' => __sealion_namespace.b = __sealion_import_0.a
export * as ns from './m.mjs'  => __sealion_namespace.ns = __sealion_import_0
```

`sealion_export_star` copies every own enumerable key of the source namespace
except `default`, which the specification excludes from `export *`. Both forms
are **copies taken when the statement runs**, not live bindings: they read the
source namespace once instead of aliasing the source binding. In the
specification a re-export tracks the source binding; here it tracks the value
the source had written by then, which for a CommonJS source (§2) is the only
meaning available anyway. A binding a module declares and exports itself is
fully live, in both directions.

`export default <expression>` stores the value in a hidden module-level binding
`__sealion_default` that is exported as `default`, so the write-through above
applies unchanged. `export default function`/`class` are declarations: a named
one exports its own name, an anonymous one is bound as `__sealion_default` and
hoisted like any other declaration.

### 6.4 What the compiler does not see

Nothing validates the module graph beyond resolution. Importing a name that a
module does not export reads `undefined` at the point of use instead of failing
the link, and `export { name }` for a name the module never declares exports a
property that is never written. Both are `SyntaxError`s in the specification;
here they surface as `undefined`, because the namespace object is an ordinary
object and there is no static export table to check a specifier against.

`export`/`import` inside a function or a block is a syntax error, so every
module binding lives in the module scope and the tables of §6.2–§6.3 are flat
maps from a module-scope name. A shadowing declaration in an inner scope
resolves to the inner binding, and the read-through and write-through are
skipped because the resolved home scope is no longer the module scope.

## 7. Live bindings

The two directions of liveness are implemented in the two places a binding is
touched:

| Direction | Mechanism | Cost |
| --- | --- | --- |
| exporter → namespace | write-through on every store | one cached `set` per store |
| namespace → importer | read-through on every load | one cached `get` per load |

No accessor properties, getters or proxies are involved — the object model has
none — so a binding is live because both sides agree to go through the
namespace object on every access. A consequence is that an imported binding is
*slightly* slower than a local one (a property read instead of a slot load) and
that `typeof x` for an imported `x` reads the namespace like any other load.

## 8. Host helper ABI

Three symbols join the runtime's helper table
(`jit/artifact.rs::resolve_external`):

| Symbol | Signature | Purpose |
| --- | --- | --- |
| `sealion_import` | `(f64, f64, i64) -> f64` | specifier, importing module's directory, exception slot |
| `sealion_module_namespace` | `f64 -> f64` | the namespace object of the module at a path |
| `sealion_export_star` | `(f64, f64) -> ()` | the module's namespace and the source namespace |

None of them has a first-class value: they are emitted by the compiler for an
`import` statement, not reachable from source, so there is no `import` binding,
no `import.meta` and no dynamic `import()`.

`sealion_import` resolves and evaluates the dependency and returns its
namespace; on failure it writes `[1, error]` into the caller's 16-byte
`sealion_exception` slot and returns `undefined`, and the generated code runs the
same exception check it runs after every call. The other two helpers cannot
fail: the namespace always exists and is always an object.

## 9. Errors

The host helper cannot raise by itself — it has no way to reach the calling
module's exception slot — so the compiler passes the address of that slot and
`sealion_import` writes `[1, error]` into it on failure. The generated code then
runs the same exception check it runs after every call, which unwinds to the
enclosing handler or terminates the program with status `1`.

An `import` is a top-level statement, so there is no enclosing handler in
practice: a failed import aborts the module, and the failure propagates to the
module that imported *it*. The error object it raises is the same one `require`
raises, so the codes are shared and a program that handles both module systems
sees one vocabulary:

| `code` | Raised when |
| --- | --- |
| `MODULE_NOT_FOUND` | Resolution failed |
| `MODULE_LOAD_FAILED` | The file could not be read |
| `MODULE_COMPILE_ERROR` | The source or the JSON did not parse or compile |
| `MODULE_EXECUTION_FAILED` | The module body threw |

The program then exits with status `1` and prints one line on standard error,
`name: message`, as described in [`REQUIRE.md`](REQUIRE.md) §6:

```text
$ sealionjs app.mjs
Error: Cannot find module './nope.mjs' from '/home/user/app'
$ echo $?
1
```

The value a module threw cannot be recovered across the image boundary (the
engine's `main` clears the exception slot), so the raise is a fresh error object
and `MODULE_EXECUTION_FAILED` names the module, not the value. A module that
failed is removed from the cache, so importing it again retries it.

## 10. Program entry and the CLI

`sealionjs file.mjs` compiles the entry **as a module**: no CommonJS prologue
(no `module`, `exports`, `require`, `__filename`, `__dirname`), `import`/`export`
available, `module_path` set to the canonical entry path so specifiers resolve
against the entry file's directory, and exit code `0` on success.

`sealionjs file.js` keeps the CommonJS wrapper of [`REQUIRE.md`](REQUIRE.md) §8.
Such a file may still use `import`/`export`: the script parse fails, the engine
retries the same source as a module, and the program runs as an ES module. The
CommonJS prologue then simply declares five unused `var`s. `module_path` is set
for both wrappers, so `import` inside a `.js` entry resolves against its own
directory. `--artifact`/`--run-artifact` bake the same choice into the image; the
artifact cache key includes the entry path for that reason, and `--output`,
`--object`, `--emit-ir` and `--target` remain AOT and reject module syntax.

The engine's retry ladder, in `Engine::compile_runtime_module`, is: script with
the static backend, script with the dynamic backend, module with the static
backend, module with the dynamic backend. A file that parses as a script never
reaches the module rungs.

## 11. Testing

- `sealion-engine/src/jit/esm.rs` unit-tests resolution (extensions, `mjs`
  first, directories, `package.json` `main`, `node_modules`, failures), the
  module-kind detection, the namespace object and its hidden path,
  `sealion_export_star`, and the interop copy, without running any module.
- `sealion-engine/src/plan/planner.rs` unit-tests the tables the lowering is
  built from: the export and import maps, the alias lists, the request kinds,
  the constants set for imported names, the module path and directory, the
  `<anonymous>` fallback, and that every name a module statement reads or
  writes reaches the string-literal pool.
- `sealion-engine/tests/esm.rs` builds throw-away projects in the temporary
  directory and runs ES modules in process: default/named/namespace imports and
  their combinations, aliasing, `export *`, `export * as`, re-export chains,
  live bindings in both directions (assignment, compound assignment, `++`,
  loops, closures), hoisted function exports, cycles and self-imports, side
  effects, JSON and CommonJS interop, nested directories, `..` segments,
  `node_modules`, extension preference, namespace identity, cache clearing,
  the `<anonymous>` module, the exit code, and the failures (missing, throwing,
  syntax, JSON, retry after failure, assignment to an import, AOT rejection).
- `sealionjs/tests/cli.rs` runs the CLI end to end: an `.mjs` entry, an `.mjs`
  entry resolved from another working directory, a `.js` entry that uses module
  syntax, the exit code of a module, a failing import, and the AOT rejection.

## 12. Extension points

Deliberately missing, each with a place to land:

**Top-level await.** Every module body would need to become a resumable state
machine, and the loader would need to suspend and resume the evaluation of
§5 — that is the `0.10.0 (async)` roadmap item, and the loader's
`Evaluating`/`Evaluated` states are where a `Suspended` state goes.

**Dynamic `import()` and `import.meta`.** Both are expressions, not statements:
`import()` needs a promise-returning helper next to `sealion_import`, and
`import.meta` needs one more hidden binding (`__sealion_metas`) holding an
object with `url`. Both need the async infrastructure above to be useful.

**Namespace immutability.** The namespace object is a plain object, so a
program can add and overwrite names that no module exports, and `delete` one
that it does. A frozen namespace needs the property-attribute machinery the
object model does not have yet (see [`OBJECTS.md`](OBJECTS.md) §11).
