# try / catch / finally and error values

Specification of how `sealion` implements `try`/`catch`/`finally`, `throw`, the
`Error` family and the exceptions the runtime raises on its own.

`try`/`catch`/`finally` and `throw` already worked for *primitive* exceptions in
both backends. This document covers that machinery (unchanged) and the second
half: **error values** (`Error`, `TypeError`, …) and **runtime raises** (a
`TypeError` for `null.x`, for `f()` on a non-function, and so on), which exist in
the dynamic (JIT) runtime only.

---

## 1. The exception channel

There is exactly one exception channel, and it is a mutable global: the
`sealion_exception` data object declared by `engine.rs`.

```
offset 0 : pending : i64     0 = nothing pending, 1 = a value is pending
offset 8 : value   : f64     the NaN-boxed thrown value
```

Every compiled function receives the slot's address in its `CodegenCtx`
(`ctx.exception`) and reads it directly with a load; nothing is passed through
the ABI. That is what makes a `throw` in a callee visible to a handler in a
caller without unwind tables:

| operation                | implementation                                  |
|--------------------------|-------------------------------------------------|
| `throw v`                | store `1` and `v`, then unwind                  |
| catch anything pending   | `has_exception` (load + compare)                |
| take the value           | `take_exception` (load `value`, store `0`)      |
| raise a value            | store `1` and `v`, then unwind                  |

`set_exception` / `take_exception` / `has_exception` live in
`compiler::flow`; `compiler::stmt`'s `ThrowStatement` arm is the only user of the
first, `compile_try` and the call paths use the other two.

Because the channel is a single slot, `catch` must consume the value before the
handler body runs (it does: `take_exception` happens on entry to the handler
block), and a raise inside a handler is a fresh, independent raise.

## 2. Compile-time model: `Flow`

`Flow` is the compile-time stack of what an abrupt completion has to cross:

```rust
struct Flow<'a> {
    loops: Vec<LoopTarget<'a>>,     // break/continue targets, with their cleanup depth
    cleanups: Vec<Cleanup<'a>>,     // finally blocks, innermost last
    exception: Option<ExceptionTarget>,
}
```

`ExceptionTarget { block, cleanup_depth }` is the innermost enclosing `catch`
entry block and how many `finally` blocks must run before reaching it.

- `try { } catch { }` sets `flow.exception` for the duration of the `try` block.
- `try { } finally { }` (or `try/catch/finally`) pushes a `Cleanup`.
- `break`, `continue`, `return` and `throw` all go through `emit_unwind`, which
  emits the `finally` bodies between the current depth and the target depth, then
  jumps to the continuation block. It returns `false` when a finalizer completes
  abruptly, in which case the finalizer's completion wins over the original one
  (the spec's `UpdateEmpty` / abrupt-override rule).
- A `finally` body is compiled once per syntactic exit that it covers: the
  compiler duplicates IR, never jumps into shared code with moved values. Code
  size is the price; there is no unwinder, so it is the only price.

`emit_pending_exception` is the shared "a raise just happened" tail: unwind to
`flow.exception`, or when there is none, unwind every cleanup and `return` from
the function, leaving the slot set for the caller's `emit_exception_check`.

## 3. Error values

### 3.1 Kinds

`builtins::ERROR_NAMES` fixes the order and therefore the ABI of the kind index:

```
0 Error            1 TypeError        2 RangeError      3 SyntaxError
4 ReferenceError   5 EvalError        6 URIError
```

`Builtins::error_kind(name)` maps a name to that index. The index is what the
compiler passes to the runtime, so adding a kind in the middle would silently
change every existing raise: append, never insert.

### 3.2 Prototypes and constructors

`jit::errors` builds the family once per process (a `OnceLock`):

- one plain prototype object per kind, each with hidden `name` and `message`
  properties (`name` = the kind's name, `message` = `""`);
- `Error.prototype`'s prototype is `Object.prototype`;
- every other prototype's prototype is `Error.prototype`;
- one native function record per kind, constructible, with a hidden `prototype`
  property pointing at its prototype object and a hidden `name`.

Because the prototypes are ordinary objects with hidden properties:

- `e.name` / `e.message` read through the prototype chain as usual;
- `Object.keys(e)` is empty (hidden properties are skipped by enumeration),
  while `e.hasOwnProperty('message')` is true once the instance has a message;
- `e instanceof TypeError` is a plain prototype-chain walk, so every subtype is
  also `instanceof Error` for free;
- `Object.getPrototypeOf(Error.prototype) === Object.prototype` is true, and
  `Object.getPrototypeOf(TypeError.prototype) === Error.prototype` too: only
  `Error.prototype` itself hangs off `Object.prototype`.

Instances are allocated by the constructor entry point
(`errors::error_construct`): a fresh object whose prototype is the kind's
prototype, plus an own hidden `message` built with `ToString` — unless the
argument is `undefined`, in which case the prototype's empty message shows
through. `new Error(m)` and `Error(m)` are the same call: the receiver `new`
allocated is ignored, exactly as the spec says for native error constructors.

`error_to_js_string` gives `name: message`, or just `name` when the message is
empty; it is consulted by `to_js_string` before the generic object forms, so
`String(e)`, `e + ""`, `console.log(e)` and `e.toString()` (answered by
`Object.prototype.toString`) all agree.

### 3.3 First-class constructors

`Error`, `TypeError`, … are free globals. `is_free_global` resolves to `true`
because the planner finds no binding; `Builtins::error_kind` then recognises the
name at each use site:

- **as a value** (`var E = Error`, `e instanceof Error`): `expr.rs` calls the
  `sealion_error_constructor` host helper, which returns the constructor record.
  The result is a real function value, so it can be stored, passed, aliased and
  used as the right operand of `instanceof`.
- **as a callee** (`Error('x')`, `new TypeError('x')`): the same value is
  materialised and called through the ordinary call path, so `new` allocates a
  receiver that the constructor then discards.
- `typeof Error` is `"function"`, `delete Error` is `false` (`is_global`), and a
  local binding named `Error` shadows the global as usual.

The static (AOT) backend has no objects, no strings and no host helpers, so all
of those forms are rejected at compile time with a message that names the dynamic
runtime.

## 4. Runtime raises

The compiler raises errors itself for operations the spec makes abrupt. The
message is chosen by a numeric code so that the raise is one call with two
immediate arguments:

```rust
builtins::raise::READ_NULL /* 2 */ , NOT_A_FUNCTION /* 1 */ , …
```

`flow::raise_error(builder, ctx, flow, "TypeError", code)` calls
`sealion_error_msg(kind, code)` (which builds the error via `raised_error`),
stores the result in the exception slot and unwinds through
`emit_pending_exception`. So the raised error is an ordinary caught value: it can
be rethrown, inspected, and compared with `instanceof`.

Raise sites:

| site                          | kind        | code               | message                                   |
|-------------------------------|-------------|--------------------|-------------------------------------------|
| `CallExpression` on a non-function | `TypeError` | `NOT_A_FUNCTION` | `value is not a function`            |
| `null.x`, `null[k]`           | `TypeError` | `READ_NULL`        | `cannot read properties of null`           |
| `undefined.x`, `undefined[k]` | `TypeError` | `READ_UNDEFINED`   | `cannot read properties of undefined`      |
| `null.x = v`, `null[k] = v`   | `TypeError` | `SET_NULL` / `SET_UNDEFINED` | `cannot set properties of …`     |
| `k in null`, `k in undefined` | `TypeError` | `IN_NULL` / `IN_UNDEFINED` | `cannot use 'in' on …`           |
| `delete null.x`               | `TypeError` | `DELETE_NULL` / `DELETE_UNDEFINED` | `cannot delete properties of …` |
| `new` on a non-function       | `TypeError` | `NOT_A_CONSTRUCTOR` | `value is not a constructor`      |

Design rules that fall out of this:

- **Missing properties do not raise.** Only a *nullish receiver* does, so
  `({}).missing` and `(5).missing` stay `undefined`, matching the engine's
  "property reads are total" object model. There is no `ReferenceError` for
  unresolvable identifiers: those are rejected at compile time instead.
- **Optional chains never raise.** `?.` short-circuits on a nullish value before
  the access is compiled, so the read/`in`/`delete` guard is unreachable there.
  `delete null?.x` is `true`, not a throw.
- **Arguments are evaluated before the callee check.** `f(sideEffect())` on a
  non-function runs `sideEffect` and then raises, which is what the spec's
  evaluation order requires; `compile_call_value` compiles the argument block
  first, then calls `check_callable`.
- **`new` checks the callee before allocating.** `new 5` raises before
  `sealion_object_new_instance` runs, so no receiver is allocated for a
  constructor that cannot exist.
- **The AOT backend never raises.** It has no error values to raise. Where the
  dynamic runtime would raise, the static backend either rejects the program at
  compile time (property access, `Error`, objects — the message contains
  "dynamic runtime", which is the signal `Engine::compile_runtime_module` uses to
  recompile with the dynamic runtime) or, for a call to a value it cannot prove
  callable, raises the callee itself as a primitive exception. That keeps a
  mis-compiled call from jumping into a non-executable address while leaving the
  static value model as documented.

## 5. Uncaught exceptions

`compile_main` checks the slot after the script returns. When it is set, it calls
`sealion_report_exception`, which prints `name: message` for an error object and
`Uncaught <value>` for anything else, then `main` returns `1`. `sealionjs`
forwards that as its exit status. `Module::run` (in-process JIT) returns the same
number, so a test can assert on it without spawning a process.

Unwinding runs `finally` blocks before the report, so a `finally` that raises
replaces the original value; that is the same rule as for a caught raise.

## 6. Not implemented

- `Error.captureStackTrace`, `e.stack`, `cause`, `AggregateError`,
  `SuppressedError` — there is no unwinder to walk.
- `Object` as a *value* (`e instanceof Object`), so the family is only reachable
  through its own prototypes; `Object.getPrototypeOf(Error.prototype)` is the
  supported way to observe the root.
- `ReferenceError` for unresolvable names, `RangeError` for the host helpers that
  cannot fail (`String.fromCodePoint`, `toISOString`) — those keep their
  documented tot behaviour.
- `throw` of a value that is still pending an unwind: there is one slot, so a
  raise inside a `finally` simply overwrites it.

## 7. Tests

- `sealion-engine/src/jit/errors.rs` (`#[cfg(test)]`): family construction,
  prototype chain, `name`/`message` lookup, the raise-code table, message
  conversion, `toString` forms.
- `sealion-engine/tests/errors.rs`: end-to-end behaviour of the whole feature —
  raising sites, unwinding across loops/switches/functions/finalizers, handler
  scope, `instanceof`, first-class constructors, uncaught exit status, and the
  static backend's rejections.
- `sealion-engine/tests/e2e.rs` and `tests/jit.rs` keep the primitive-throw and
  general-regression coverage.
