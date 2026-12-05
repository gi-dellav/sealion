//! A small JavaScript-to-native compiler for the 0.6.0 roadmap subset.
//!
//! The engine parses JavaScript and TypeScript with `oxc-parser`, lowers the AST to Cranelift IR,
//! and can emit either a native object file or a linked executable.
//!
//! ```
//! use sealion_engine::Engine;
//!
//! let mut module = Engine::new().compile("1 + 2;").unwrap();
//! let clif = module.clif();
//! assert!(clif.contains("__script"));
//! ```
//!
//! [`CompileOptions`] enables TypeScript parsing, the ECMAScript 2026
//! transforms, and Cranelift code-generation settings before the AST is
//! lowered.
//!
//! With the `jit` feature on Linux x86-64, `Engine::compile_jit` compiles the
//! same object image and publishes it in process as a `JitProgram`.
//! `Engine::precompile_module` produces a self-contained ELF artifact with
//! resolved internal relocations and runtime metadata; it can be persisted and
//! loaded later with `Engine::deserialize`, `Engine::deserialize_file` or
//! `Engine::deserialize_raw`, or serialized from an already-compiled module
//! with `IrModule::serialize`. Cranelift traps such as temporal-dead-zone
//! violations abort the process; trap recovery is not implemented. The AOT
//! object and executable APIs are unchanged.
//!
//! The 0.6.0 subset supports functions (declarations, expressions, named
//! expressions and arrow functions), closures, variables (`var`, `let` and
//! `const`) with block scoping and a temporal dead zone, default parameters,
//! `if`/`else`, `while`, `do...while`, `for`, `switch`, labelled statements,
//! labelled `break`/`continue`, `debugger`, `return`, `try`/`catch`/`finally`
//! with primitive exceptions, `throw`, the `undefined`/`null` literals, the
//! `Math`, `Number`, `Object.is` and `Date.now` builtins, the global
//! `NaN`/`Infinity` values, optional chaining (`?.` and `?.()`), `delete` on
//! identifiers and non-references, and the following operators:
//!
//! The dynamic (JIT) runtime additionally supports string values, objects and
//! arrays: object and array literals, static and computed property access,
//! property assignment, `delete`, `in`, `Object.is`, `Array.isArray`, `Array(n)`
//! and the common `Array.prototype` methods (`push`, `pop`, `shift`, `unshift`,
//! `join`, `slice`, `concat`, `indexOf`, `includes`, `reverse`, `forEach`, `map`,
//! `filter`, `some`, `every`, `find`, `findIndex` and `reduce`). Plain objects
//! have a prototype chain (`Object.prototype`, `Object.create`, `__proto__`,
//! `Object.getPrototypeOf`/`setPrototypeOf`, `Object.hasOwn`), object and array
//! spread, `Object`/array destructuring, `...rest` parameters, spread calls and
//! the `arguments` object, plus object-literal and class getters and setters.
//! There are no property descriptors and no garbage collection.
//!
//! - arithmetic `+ - * / % **`, update `++ --`, and the comma operator,
//! - bitwise `& | ^ ~ << >> >>>`,
//! - logical `&& || ?? !` and the ternary `? :`,
//! - comparison `=== !== == != < > <= >=`,
//! - assignment `=` plus every compound form, including `&&=`, `||=` and `??=`.
//!
//! Values are NaN-boxed `f64`s: numbers are plain IEEE-754, while `undefined`,
//! `null`, booleans, uninitialized bindings and closures live in reserved
//! quiet-NaN tag ranges. Consequences of the current encoding:
//!
//! - `===`/`!==` distinguish the tagged values, so `true === 1` is false.
//! - `==`/`!=` implement strict equality, `null == undefined`, boolean to
//!   number coercion, and string-to-number comparison.
//! - Arithmetic, relational operators, `++`/`--` and Math calls apply
//!   `ToNumber` to their operands (`null + 1` is `1`, `undefined + 1` is NaN).
//! - Bitwise operators convert through `ToInt32` (`undefined | 0` is `0`).
//! - Bitwise results are signed 32-bit values except for `>>>`, as per the spec.
//! - The dynamic (JIT) runtime stores strings as tagged pointers to
//!   `sealion-string` values, so literals, concatenation, comparison, `.length`,
//!   `String(value)`, `console.log` and the `String.prototype` methods (`charAt`,
//!   `charCodeAt`, `codePointAt`, `at`, `indexOf`, `lastIndexOf`, `includes`,
//!   `startsWith`, `endsWith`, `slice`, `substring`, `substr`, `split`, `trim`,
//!   `trimStart`, `trimEnd`, `toUpperCase`, `toLowerCase`, `repeat`, `padStart`,
//!   `padEnd`, `replace`, `replaceAll`, `concat`, `toString`, `valueOf`) work
//!   there. Methods are native closures over the receiver, so
//!   `var f = s.toUpperCase` works. The AOT emitter still rejects string values
//!   because it cannot link the host string runtime.
//!
//! CommonJS `require` is available in the dynamic runtime: a required `.js` file
//! is compiled to its own JIT image and run with `module`, `exports`,
//! `require`, `__filename` and `__dirname` in scope, and a `.json` file becomes
//! its parsed value. Modules are cached by canonical path, a circular require
//! returns the partially filled `exports`, and a failed lookup throws a catchable
//! error object with a `code` (`MODULE_NOT_FOUND`, `MODULE_LOAD_FAILED`,
//! `MODULE_COMPILE_ERROR`, `MODULE_EXECUTION_FAILED`). The specification is in
//! `docs/internals/REQUIRE.md` and the API in [`require`].
//!
//! Blocks are real lexical scopes: `let`/`const` shadow their enclosing scope
//! and disappear at the closing brace, while `var` and function declarations
//! hoist to the enclosing function. Scopes that a closure may capture get a
//! `calloc`ed environment record linked to its parent; all other bindings stay
//! in machine registers. A captured `let` in a loop body therefore gets a fresh
//! environment per iteration, while an uncaptured one does not.
//!
//! Consequences of the current environment model:
//!
//! - Captured environments are never freed; a captured block that runs in a
//!   loop allocates once per iteration.
//! - `let`/`const` bindings and parameters start in the temporal dead zone;
//!   reading one before its declaration runs traps instead of yielding
//!   `undefined`.
//! - Named function expressions can refer to themselves by name.
//! - `function` declarations hoist to the enclosing function even when written
//!   in a block, so they cannot see that block's `let`/`const` bindings.
//!
//! `Math`, `Number`, `Object`, `Array`, `String` and `Date` are namespaces:
//! every member is either a compile-time constant or a builtin function, so
//! `Math.PI` folds to a literal, `Math.sqrt` becomes a libm call and
//! `Math.clz32` a few instructions. Consequences:
//!
//! - In the dynamic runtime `Math`, `String` and `Date` are also objects, so
//!   `var m = Math`, `var floor = Math.floor` and `Object.keys(Math)` work, and
//!   `Date.prototype`, `new Date(...)`, `Date.parse` and `Date.UTC` are
//!   available. The static backend rejects them, because it links no host
//!   runtime. `Number`, `Object` and `console` are still values of neither.
//! - A local binding named after a namespace or builtin shadows it for reads,
//!   but `Math.abs(x)` still resolves to the builtin.
//! - `isNaN`/`isFinite` coerce their argument; `Number.isNaN`/`Number.isFinite`
//!   do not. `Boolean(value)` and `Number(value)` are also available.
//! - `Math.round` rounds halves towards `+Infinity`; `Math.min`/`Math.max` keep
//!   `-0`/`NaN` semantics, `Math.fround` rounds through an `f32`, and
//!   `Math.f16round` rounds to half precision. `Math.hypot` scales its
//!   operands, and `Math.random` uses `drand48`.
//! - `Date.now()` returns the current epoch time in milliseconds. `Date`
//!   instances read the local timezone from the system clock, and
//!   `String.fromCharCode`/`String.fromCodePoint` build strings from UTF-16
//!   code units and code points.
//! - The host helpers cannot raise, so `String.fromCodePoint` skips an
//!   out-of-range code point and `toISOString` yields `"Invalid Date"` instead
//!   of throwing `RangeError`; `Date.parse` yields `NaN`.
//!
//! Optional chains short-circuit to `undefined` for nullish values. Without
//! objects, non-builtin property reads inside a chain evaluate to `undefined`;
//! `delete property` is still rejected.
//!
//! `throw` accepts any current value. An uncaught exception unwinds every
//! `finally` block and makes the process exit with status `1`.
//!
//! The dynamic (JIT) runtime also has `Error`, `TypeError`, `RangeError`,
//! `SyntaxError`, `ReferenceError`, `EvalError` and `URIError` as first-class
//! constructor values, and raises `TypeError` itself where the specification
//! makes an operation abrupt: reading, writing or deleting a property of `null`
//! or `undefined`, `k in null`, calling a non-function, and `new` on a
//! non-function. Missing properties still read `undefined` and optional chains
//! still short-circuit, so nothing else raises. The static backend has no error
//! values: it rejects those programs with an error that names the dynamic
//! runtime, and its own raises (a call to a non-callable value) throw the callee
//! as a primitive. See `docs/internals/TRY_CATCH.md`.
//!
//! `const` bindings are immutable: assigning to one (or updating it with
//! `++`/`--`) is rejected at compile time. `switch` compares with `===`,
//! evaluates the discriminant once, evaluates case expressions in source order
//! until one matches, and falls through from the matched clause on. A `let` or
//! `const` declared inside a `switch` belongs to the scope of the whole
//! `switch` body.
//!
//! A `for (init; condition; update)` loop opens a scope for its lexical
//! initializer and, like the specification, copies that scope's bindings once
//! per iteration, so a closure created in the body sees the iteration's own
//! value. `continue` still runs the update expression. `do...while` evaluates
//! its condition after the body, and labelled `break`/`continue` can target
//! outer loops or labelled blocks.
//!
//! `undefined` is a non-writable global and `debugger` is accepted as a no-op.
//!
//! The dynamic (JIT) runtime also supports `class` declarations and expressions
//! (methods, static methods, `extends`, `super(...)`, `super.m()` and
//! `super.x = v`), `new` on any function value, `instanceof`,
//! `Function.prototype.call`/`apply`/`bind`, `for..in` and `for..of`. A class is
//! a function value whose lazily created `prototype` object carries the instance
//! methods; `extends` chains both `C.prototype` to `B.prototype` and `C` to `B`,
//! so static members are inherited too, and an instance's chain makes
//! `instanceof` work. `new` allocates the receiver from `callee.prototype`,
//! calls the function with it as `this`, and keeps the result only when the
//! constructor returned an object of its own.
//!
//! Iteration needs no iterator protocol (there is no `Symbol`). `for..in`
//! snapshots the enumerable keys of a value — array indices ascending, then
//! named properties in insertion order, each name once across the prototype
//! chain — and `for..of` reads arrays, strings (by code point), maps (entry
//! pairs) and anything with a numeric `length`; every other value contributes no
//! iterations instead of raising a `TypeError`. Hidden properties (`constructor`
//! on a prototype, `prototype` on a function) are skipped by both loops and by
//! `Object.keys`.
//!
//! Consequences of the object model for these features:
//!
//! - There is no `Function.prototype` object, so `call`/`apply`/`bind` are
//!   virtual members of function values rather than inherited properties.
//! - A function's property bag stands in for the function in the prototype
//!   chain, which is what makes `class B extends A` inherit `A`'s statics and
//!   `Object.getPrototypeOf(B) === A` true.
//! - `this` is passed through unchanged: sloppy-mode boxing (a `null` or
//!   `undefined` receiver becoming the global object) is not implemented, and
//!   there is no `new.target`, `Function` constructor or private member. Class
//!   fields, static blocks, getters and setters are supported; an instance
//!   field initialises after `super(...)` and before the constructor body.
//! - `arguments` is an array-like object of the call's arguments, built once
//!   per call and only for a function that names it; a rest parameter is a real
//!   array.
//! - A function that falls off the end returns `undefined`, so `new` keeps the
//!   receiver it allocated; only the script and an arrow expression body yield
//!   their trailing expression value.
//! - `super(...)` invokes the parent constructor with the already allocated
//!   receiver rather than allocating a new one, which is equivalent for this
//!   prototype-chain model.
//!
//! Classes, `super`, `new`, `instanceof`, function properties and both `for..in`
//! and `for..of` require the dynamic runtime: the AOT backend has no object
//! model and rejects them with an error that says so.

mod builtins;
mod compiler;
mod engine;
mod error;
mod fnv;
mod ir;
#[cfg(feature = "jit")]
mod jit;
mod options;
mod plan;
#[cfg(feature = "jit")]
mod runtime;
mod value;

pub use engine::Engine;
pub use error::Error;
pub use ir::{IrFunction, IrModule};
pub use options::{CompileOptions, OptLevel};

#[cfg(feature = "jit")]
pub use jit::JitProgram;
#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
pub use jit::{
    ARTIFACT_FORMAT_VERSION, BaseFixupRecord, EngineMetadata, FuncKey, FunctionInfo, FunctionLoc,
    ImportRecord, METADATA_SCHEMA_VERSION, Module, ModuleInfo, esm, require,
};

#[cfg(feature = "jit")]
pub fn jit_supported() -> bool {
    jit::supported()
}

pub fn compile(source: &str) -> Result<IrModule, Error> {
    Engine::new().compile(source)
}
