//! Error handling of the dynamic runtime: the `try`/`catch` model, the `Error`
//! family and the exceptions the runtime raises itself.
//!
//! Every assertion here runs a compiled program in process, so the script's
//! completion value (or its exit status for an uncaught exception) is the
//! observation. The specification is `docs/internals/TRY_CATCH.md`.

#![cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]

use sealion_engine::Engine;

fn run(js: &str) -> i32 {
    let program = Engine::new()
        .compile_jit(js)
        .unwrap_or_else(|e| panic!("JIT compile failed: {e}\n{js}"));
    program.run()
}

/// The exit status of `js`, which is the completion value coerced to an `i32`,
/// or `1` for an uncaught exception.
fn status(js: &str) -> i32 {
    run(js)
}

// ---------------------------------------------------------------------------
// Throwing and catching
// ---------------------------------------------------------------------------

#[test]
fn primitives_round_trip_through_a_handler() {
    assert_eq!(run("try { throw 42; } catch (e) { e; }"), 42);
    assert_eq!(run("try { throw 1; } catch (e) { e + 1; }"), 2);
    assert_eq!(run("try { throw 'text'; } catch (e) { e.length; }"), 4);
    assert_eq!(
        run("try { throw true; } catch (e) { e === true ? 7 : 0; }"),
        7
    );
    assert_eq!(
        run("try { throw null; } catch (e) { e === null ? 3 : 0; }"),
        3
    );
    assert_eq!(
        run("try { throw undefined; } catch (e) { e === undefined ? 4 : 0; }"),
        4
    );
}

#[test]
fn a_handler_without_a_binding_still_catches() {
    assert_eq!(run("var x = 0; try { throw 1; } catch { x = 5; } x;"), 5);
    assert_eq!(run("var x = 0; try { null.p; } catch { x = 6; } x;"), 6);
}

#[test]
fn a_value_thrown_in_a_callee_reaches_the_caller() {
    assert_eq!(
        run("function f() { throw 9; } try { f(); } catch (e) { e; }"),
        9
    );
    assert_eq!(
        run(
            "function f() { throw 8; } function g() { f(); } function h() { g(); } try { h(); } catch (e) { e; }"
        ),
        8
    );
}

#[test]
fn an_uncaught_exception_exits_with_one() {
    assert_eq!(status("throw 1;"), 1);
    assert_eq!(status("null.property;"), 1);
    assert_eq!(status("var f = 1; f();"), 1);
    assert_eq!(status("try { throw 1; } catch (e) { } 0;"), 0);
}

#[test]
fn a_handler_keeps_the_completion_value_of_its_body() {
    assert_eq!(run("try { throw 1; } catch (e) { 11; }"), 11);
    assert_eq!(run("try { 3; } catch (e) { 4; }"), 3);
    assert_eq!(run("try { 3; } finally { 5; }"), 3);
    assert_eq!(run("var x = 0; try { x = 1; } catch (e) { x = 2; } x;"), 1);
}

#[test]
fn a_return_from_a_handler_completes_the_function() {
    assert_eq!(
        run("function f() { try { throw 1; } catch (e) { return e + 4; } } f();"),
        5
    );
    assert_eq!(
        run("function f() { try { return 1; } finally { } } f();"),
        1
    );
}

// ---------------------------------------------------------------------------
// The Error family
// ---------------------------------------------------------------------------

#[test]
fn the_constructors_are_first_class_function_values() {
    assert_eq!(run("typeof Error === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("typeof TypeError === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("typeof RangeError === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("typeof SyntaxError === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("typeof ReferenceError === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("typeof EvalError === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("typeof URIError === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("Error.name === 'Error' ? 1 : 0;"), 1);
    assert_eq!(run("TypeError.name === 'TypeError' ? 1 : 0;"), 1);
}

#[test]
fn a_constructor_can_be_aliased_and_called_without_new() {
    assert_eq!(
        run("var E = Error; var e = E('boom'); e.message === 'boom' ? 1 : 0;"),
        1
    );
    assert_eq!(run("var e = Error('boom'); e instanceof Error ? 1 : 0;"), 1);
    assert_eq!(
        run(
            "function make() { return TypeError; } var e = new (make())('x'); e.name === 'TypeError' ? 1 : 0;"
        ),
        1
    );
}

#[test]
fn an_instance_reads_its_name_and_message() {
    assert_eq!(
        run("var e = new TypeError('bad input'); e.name === 'TypeError' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new Error('boom'); e.message === 'boom' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new Error(); e.message === '' && e.name === 'Error' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new RangeError(42); e.message === '42' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new Error('x'); e.stack === undefined ? 1 : 0;"),
        1
    );
}

#[test]
fn a_custom_name_shadows_the_prototype() {
    assert_eq!(
        run("var e = new Error('m'); e.name = 'Custom'; e.toString() === 'Custom: m' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new Error('m'); e.message = 'other'; e.message === 'other' ? 1 : 0;"),
        1
    );
}

#[test]
fn an_error_stringifies_as_name_colon_message() {
    assert_eq!(
        run("var e = new TypeError('bad'); e.toString() === 'TypeError: bad' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new Error('x'); String(e) === 'Error: x' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new Error('x'); ('' + e) === 'Error: x' ? 1 : 0;"),
        1
    );
    assert_eq!(run("String(new Error()) === 'Error' ? 1 : 0;"), 1);
    assert_eq!(
        run("var e = new Error('x'); `[${e}]` === '[Error: x]' ? 1 : 0;"),
        1
    );
}

#[test]
fn instanceof_walks_the_family_chain() {
    assert_eq!(run("new TypeError('x') instanceof Error ? 1 : 0;"), 1);
    assert_eq!(run("new TypeError('x') instanceof TypeError ? 1 : 0;"), 1);
    assert_eq!(run("new TypeError('x') instanceof RangeError ? 1 : 0;"), 0);
    assert_eq!(run("new Error('x') instanceof TypeError ? 1 : 0;"), 0);
    assert_eq!(
        run("Object.getPrototypeOf(Error.prototype) === Object.prototype ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("Object.getPrototypeOf(new RangeError('x')) === RangeError.prototype ? 1 : 0;"),
        1
    );
    assert_eq!(run("TypeError.prototype instanceof Error ? 1 : 0;"), 1);
}

#[test]
fn an_error_has_no_enumerable_keys() {
    assert_eq!(run("var e = new Error('x'); Object.keys(e).length;"), 0);
    assert_eq!(
        run("var e = new Error('x'); e.hasOwnProperty('message') ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var e = new Error('x'); e.hasOwnProperty('name') ? 1 : 0;"),
        0
    );
}

#[test]
fn an_error_value_survives_a_rethrow() {
    assert_eq!(
        run(
            "var saved = new SyntaxError('deep'); try { throw saved; } catch (e) { try { throw e; } catch (inner) { inner === saved ? 1 : 0; } }"
        ),
        1
    );
    assert_eq!(
        run(
            "function f(e) { throw e; } try { f(new RangeError('r')); } catch (e) { e.name === 'RangeError' ? 1 : 0; }"
        ),
        1
    );
}

#[test]
fn a_thrown_error_can_be_caught_after_a_finally_runs() {
    assert_eq!(
        run(
            "var x = 0; function f() { throw new TypeError('t'); } try { try { f(); } finally { x = 3; } } catch (e) { x = x + 1; } x;"
        ),
        4
    );
    assert_eq!(
        run(
            "function f() { try { throw new Error('a'); } catch (e) { throw new Error(e.message + 'b'); } } try { f(); } catch (e) { e.message === 'ab' ? 1 : 0; }"
        ),
        1
    );
}

// ---------------------------------------------------------------------------
// Exceptions the runtime raises
// ---------------------------------------------------------------------------

#[test]
fn calling_a_non_function_raises_a_type_error() {
    for js in [
        "var f = 1; try { f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }",
        "var f = 'text'; try { f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }",
        "var f; try { f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }",
        "var f = null; try { f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }",
        "var f = {}; try { f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }",
        "var f = true; try { f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }",
    ] {
        assert_eq!(run(js), 1, "{js}");
    }
}

#[test]
fn a_call_to_a_non_function_has_a_message() {
    assert_eq!(
        run(
            "var f = 1; try { f(); } catch (e) { e.message === 'value is not a function' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run("var o = { m: 3 }; try { o.m(); } catch (e) { e.message.length > 0 ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run("var a = [1]; try { a[0](); } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
}

#[test]
fn call_arguments_are_evaluated_before_the_callee_check() {
    assert_eq!(
        run(
            "var n = 0; function side() { n = n + 1; return 1; } var f = 5; try { f(side()); } catch (e) { } n;"
        ),
        1
    );
}

#[test]
fn reading_a_property_of_nullish_raises_a_type_error() {
    assert_eq!(
        run("try { null.x; } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run(
            "try { undefined.x; } catch (e) { e.message === 'cannot read properties of undefined' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run(
            "try { null['x']; } catch (e) { e.message === 'cannot read properties of null' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run("var k = 'y'; try { undefined[k]; } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run("var o = { a: null }; try { o.a.b; } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run(
            "function f(o) { return o.missing.deeper; } try { f({}); } catch (e) { e.name === 'TypeError' ? 1 : 0; }"
        ),
        1
    );
}

#[test]
fn writing_a_property_of_nullish_raises_a_type_error() {
    assert_eq!(
        run(
            "try { null.x = 1; } catch (e) { e.message === 'cannot set properties of null' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run(
            "try { undefined.x = 1; } catch (e) { e.message === 'cannot set properties of undefined' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run("var o = null; try { o['k'] = 1; } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run(
            "try { var e; e = undefined; e.v += 1; } catch (error) { error.name === 'TypeError' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run("try { null.v++; } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
}

#[test]
fn in_and_delete_on_nullish_raise_a_type_error() {
    assert_eq!(
        run(
            "try { 'x' in null; } catch (e) { e.message === \"cannot use 'in' on null\" ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run("try { 'x' in undefined; } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run(
            "try { delete null.x; } catch (e) { e.message === 'cannot delete properties of null' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run("try { delete undefined['x']; } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
}

#[test]
fn new_on_a_non_function_raises_a_type_error() {
    assert_eq!(
        run("var f = 5; try { new f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run("var f = {}; try { new f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }"),
        1
    );
    assert_eq!(
        run(
            "var f = 5; try { new f(); } catch (e) { e.message === 'value is not a constructor' ? 1 : 0; }"
        ),
        1
    );
}

#[test]
fn property_access_on_primitives_keeps_working() {
    assert_eq!(run("var s = 'abcd'; s.length;"), 4);
    assert_eq!(run("var s = 'abc'; s.charAt(1) === 'b' ? 1 : 0;"), 1);
    assert_eq!(run("var a = [1, 2]; a.length;"), 2);
    assert_eq!(run("var a = [1, 2]; a[5] === undefined ? 1 : 0;"), 1);
    assert_eq!(run("var o = {}; o.missing === undefined ? 1 : 0;"), 1);
    assert_eq!(run("var n = 5; n.missing === undefined ? 1 : 0;"), 1);
}

#[test]
fn an_optional_chain_does_not_raise() {
    assert_eq!(run("var o = null; o?.x === undefined ? 1 : 0;"), 1);
    assert_eq!(run("var o = undefined; o?.x === undefined ? 1 : 0;"), 1);
    assert_eq!(run("var o = null; o?.[0] === undefined ? 1 : 0;"), 1);
    assert_eq!(run("var o = null; (o?.m) === undefined ? 1 : 0;"), 1);
    assert_eq!(
        run("var o = null; var f = 0; o?.(f) === undefined ? 1 : 0;"),
        1
    );
}

// ---------------------------------------------------------------------------
// Unwinding
// ---------------------------------------------------------------------------

#[test]
fn a_raise_unwinds_every_finalizer_it_crosses() {
    assert_eq!(
        run(
            "var x = 0; function f() { try { null.a; } finally { x = x + 1; } } try { f(); } catch (e) { x = x + 10; } x;"
        ),
        11
    );
    assert_eq!(
        run("var x = 0; try { try { null.a; } finally { x = 1; } } catch (e) { x = x + 2; } x;"),
        3
    );
    assert_eq!(
        run(
            "var x = 0; function a() { try { null.a; } finally { x = x + 1; } } function b() { try { a(); } finally { x = x + 10; } } try { b(); } catch (e) { x = x + 100; } x;"
        ),
        111
    );
}

#[test]
fn a_raise_in_a_finalizer_replaces_the_pending_completion() {
    assert_eq!(
        run("var x = 0; try { try { null.a; } finally { throw 5; } } catch (e) { x = e; } x;"),
        5
    );
    assert_eq!(
        run(
            "function f() { try { return 1; } finally { null.x; } } try { f(); } catch (e) { e.name === 'TypeError' ? 7 : 0; }"
        ),
        7
    );
    assert_eq!(
        run(
            "var x = 0; try { try { null.a; } finally { undefined.b; } } catch (e) { x = e.name === 'TypeError' ? 2 : 0; } x;"
        ),
        2
    );
}

#[test]
fn a_raise_inside_a_handler_reaches_the_outer_one() {
    assert_eq!(
        run(
            "var x = 0; try { null.a; } catch (e) { try { undefined.b; } catch (inner) { x = inner.name === 'TypeError' ? 1 : 0; } } x;"
        ),
        1
    );
    assert_eq!(
        run(
            "try { try { null.a; } catch (e) { null.b; } } catch (e) { e.message === 'cannot read properties of null' ? 1 : 0; }"
        ),
        1
    );
}

#[test]
fn a_raise_inside_a_loop_runs_its_finalizers() {
    assert_eq!(
        run(
            "var x = 0; for (var i = 0; i < 3; i++) { try { if (i === 1) null.a; x = x + 1; } catch (e) { x = x + 10; } finally { x = x + 100; } } x;"
        ),
        312
    );
    assert_eq!(
        run("var x = 0; while (1) { try { null.a; } catch (e) { break; } finally { x = 5; } } x;"),
        5
    );
    assert_eq!(
        run(
            "var x = 0; outer: for (var i = 0; i < 2; i++) { try { null.a; } catch (e) { continue outer; } finally { x = x + 1; } } x;"
        ),
        2
    );
}

#[test]
fn a_raise_inside_a_switch_body_is_catchable() {
    assert_eq!(
        run(
            "var x = 0; switch (1) { case 1: try { null.a; } catch (e) { x = 4; } default: x = x + 1; } x;"
        ),
        5
    );
    assert_eq!(
        run("var x = 0; try { switch (1) { case 1: null.a; } } catch (e) { x = 9; } x;"),
        9
    );
}

#[test]
fn a_raise_inside_a_class_constructor_or_method_is_catchable() {
    assert_eq!(
        run(
            "class C { constructor() { throw new TypeError('ctor'); } } try { new C(); } catch (e) { e.message === 'ctor' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run(
            "class C { m() { return this.missing.deeper; } } try { new C().m(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }"
        ),
        1
    );
}

#[test]
fn a_raise_inside_a_default_parameter_is_catchable() {
    assert_eq!(
        run(
            "function boom() { null.a; } function f(a = boom()) { return a; } try { f(); } catch (e) { e.name === 'TypeError' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run(
            "function f(a = null.b) { return a; } try { f(); } catch (e) { e instanceof TypeError ? 1 : 0; }"
        ),
        1
    );
}

#[test]
fn an_error_thrown_by_a_required_module_is_catchable() {
    // `require` raises its own error objects through the same exception slot, so
    // a handler sees them as ordinary values.
    assert_eq!(
        run(
            "try { require('./definitely-not-here'); } catch (e) { e.code === 'MODULE_NOT_FOUND' ? 1 : 0; }"
        ),
        1
    );
    assert_eq!(
        run("try { require('./definitely-not-here'); } catch (e) { e instanceof Error ? 1 : 0; }"),
        0
    );
}

// ---------------------------------------------------------------------------
// The static backend
// ---------------------------------------------------------------------------

#[test]
fn the_static_backend_rejects_the_error_family() {
    let error = match Engine::new().compile("new Error('x');") {
        Ok(_) => panic!("the static backend must reject the error family"),
        Err(error) => error,
    };
    let text = error.to_string();
    assert!(text.contains("dynamic runtime"), "{text}");
    assert!(
        Engine::new()
            .compile("try { throw 1; } catch (e) { e; }")
            .is_ok()
    );
}
