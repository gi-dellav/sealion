#![cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]

use sealion_engine::{CompileOptions, Engine};

fn run(js: &str) -> i32 {
    let program = Engine::new()
        .compile_jit(js)
        .unwrap_or_else(|e| panic!("JIT compile failed: {e}\n{js}"));
    program.run()
}

#[test]
fn jit_is_supported_on_this_target() {
    assert!(sealion_engine::jit_supported());
}

#[test]
fn arithmetic_and_control_flow() {
    assert_eq!(run("1 + 2 * 3;"), 7);
    assert_eq!(run("5 % 3;"), 2);
    assert_eq!(run("(1 << 4) | 3;"), 19);
    assert_eq!(
        run("var i = 0; var s = 0; while (i < 5) { s = s + i; i = i + 1; } s;"),
        10
    );
    assert_eq!(
        run(
            "var x = 2; var r = 0; switch (x) { case 1: r = 1; break; case 2: r = 4; break; default: r = 9; } r;"
        ),
        4
    );
}

#[test]
fn functions_and_closures() {
    assert_eq!(run("function add(a, b) { return a + b; } add(4, 5);"), 9);
    assert_eq!(
        run(
            "function makeAdder(x) { function add(y) { return x + y; } return add; } var add5 = makeAdder(5); add5(3);"
        ),
        8
    );
    assert_eq!(
        run(
            "function outer(x) { function middle() { function inner() { return x; } return inner; } return middle(); } outer(7)();"
        ),
        7
    );
}

#[test]
fn calls_libm_and_libc() {
    assert_eq!(run("Math.sqrt(16);"), 4);
    assert_eq!(run("Math.pow(2, 8);"), 256);
    assert_eq!(run("Math.sin(0) + Math.log(1) + Math.floor(2.9);"), 2);
    assert!(run("Math.random() >= 0 ? 1 : 0;") == 1);
    assert_eq!(run("Date.now() > 0 ? 1 : 0;"), 1);
}

#[test]
fn exceptions_use_in_process_state() {
    assert_eq!(run("try { throw 7; } catch (e) { e; }"), 7);
    assert_eq!(run("throw 5;"), 1);
}

#[test]
fn runs_more_than_once() {
    let program = Engine::new().compile_jit("var x = 4; x * 2;").unwrap();
    assert_eq!(program.run(), 8);
    assert_eq!(program.run(), 8);
}

#[test]
fn exposes_ir_and_functions() {
    let program = Engine::new().compile_jit("1 + 1;").unwrap();
    assert!(program.clif().contains("__script"));
    assert!(!program.functions().is_empty());
}

#[test]
fn overrides_pic_for_jit() {
    let options = CompileOptions {
        is_pic: true,
        ..CompileOptions::default()
    };
    let program = Engine::new()
        .compile_jit_with_options("2 + 3;", &options)
        .unwrap();
    assert_eq!(program.run(), 5);
}

#[test]
fn rejects_cross_compilation() {
    let target = "aarch64-unknown-linux-gnu";
    let options = CompileOptions {
        target: Some(target.to_string()),
        ..CompileOptions::default()
    };
    match Engine::new().compile_jit_with_options("1 + 1;", &options) {
        Ok(_) => panic!("expected cross-compilation to be rejected"),
        Err(error) => assert!(error.to_string().contains("cannot cross-compile")),
    }
}

#[test]
fn strings_flow_through_the_dynamic_runtime() {
    assert_eq!(run(r#""hello" === "hello" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""hello" === "world" ? 1 : 0;"#), 0);
    assert_eq!(run(r#"var s = "abc"; s.length;"#), 3);
    assert_eq!(run(r#""a" + "b" === "ab" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""n=" + 42 === "n=42" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""5" - 2;"#), 3);
    assert_eq!(run(r#""10" < "9" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""10" < 9 ? 1 : 0;"#), 0);
    assert_eq!(run(r#"Number("42") + 1;"#), 43);
    assert_eq!(run(r#"String(123) === "123" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var r = 0; if ("") { r = 1; } else { r = 2; } r;"#),
        2
    );
    assert_eq!(
        run(r#"var r = 0; if ("x") { r = 1; } else { r = 2; } r;"#),
        1
    );
    assert_eq!(run(r#"Object.is("a", "a") ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var name = "world"; `hello ${name}` === "hello world" ? 1 : 0;"#),
        1
    );
}

#[test]
fn strings_capture_and_cross_calls() {
    assert_eq!(
        run(
            r#"function make() { var s = "captured"; return function () { return s; }; } make()() === "captured" ? 1 : 0;"#
        ),
        1
    );
    assert_eq!(
        run(r#"function id(s) { return s; } id("value") === "value" ? 1 : 0;"#),
        1
    );
}

#[test]
fn string_inspection_methods() {
    assert_eq!(run(r#""abc".charAt(1) === "b" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".charAt() === "a" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".charAt(9) === "" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".charAt(-1) === "" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".charCodeAt(2);"#), 99);
    assert_eq!(run(r#"Number.isNaN("abc".charCodeAt(7)) ? 1 : 0;"#), 1);
    assert_eq!(run(r#""A".codePointAt(0);"#), 65);
    assert_eq!(run(r#""abc".at(-1) === "c" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".at(9) === undefined ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abcabc".indexOf("bc");"#), 1);
    assert_eq!(run(r#""abcabc".indexOf("bc", 2);"#), 4);
    assert_eq!(run(r#""abc".indexOf("z");"#), -1);
    assert_eq!(run(r#""abcabc".lastIndexOf("bc");"#), 4);
    assert_eq!(run(r#""abcabc".lastIndexOf("bc", 3);"#), 1);
    assert_eq!(run(r#""abc".includes("b") ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".includes("z") ? 1 : 0;"#), 0);
    assert_eq!(run(r#""abc".startsWith("ab") ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".startsWith("ab", 1) ? 1 : 0;"#), 0);
    assert_eq!(run(r#""abc".endsWith("bc") ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".endsWith("ab", 2) ? 1 : 0;"#), 1);
}

#[test]
fn string_trimming_and_case_methods() {
    assert_eq!(run(r#""  x  ".trim() === "x" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""  x  ".trimStart() === "x  " ? 1 : 0;"#), 1);
    assert_eq!(run(r#""  x  ".trimEnd() === "  x" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".toUpperCase() === "ABC" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""ABC".toLowerCase() === "abc" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var up = "abc".toUpperCase; up() === "ABC" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var s = "  Ab  "; s.trim().toLowerCase() === "ab" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#""abc".repeat(3) === "abcabcabc" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".repeat(0) === "" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""5".padStart(3, "0") === "005" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""5".padEnd(3) === "5  " ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abcdef".padStart(3, "0") === "abcdef" ? 1 : 0;"#), 1);
}

#[test]
fn string_slicing_and_joining_methods() {
    assert_eq!(run(r#""abcdef".slice(1, 3) === "bc" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abcdef".slice(-2) === "ef" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abcdef".slice(3, 1) === "" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abcdef".substring(3, 1) === "bc" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abcdef".substring(-2, 2) === "ab" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abcdef".substr(1, 2) === "bc" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""a-b-c".split("-").length;"#), 3);
    assert_eq!(run(r#""a-b-c".split("-")[1] === "b" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".split("").length;"#), 3);
    assert_eq!(run(r#""abc".split().length;"#), 1);
    assert_eq!(run(r#""a-b-c".split("-", 2).length;"#), 2);
    assert_eq!(run(r#""a".concat("b", 1) === "ab1" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".toString() === "abc" ? 1 : 0;"#), 1);
}

#[test]
fn string_replace_methods() {
    assert_eq!(run(r#""a-b".replace("-", "+") === "a+b" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""a-b-c".replace("-", "+") === "a+b-c" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#""a-b-c".replaceAll("-", "+") === "a+b+c" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#""abc".replace("b", "[$&]") === "a[b]c" ? 1 : 0;"#), 1);
    assert_eq!(run(r#""abc".replace("z", "+") === "abc" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#""abc".replace("b", function (m) { return m.toUpperCase(); }) === "aBc" ? 1 : 0;"#),
        1
    );
}

#[test]
fn console_log_accepts_strings_and_other_values() {
    assert_eq!(
        run(
            r#"var s = "world"; console.log("hello", s); console.log(42, true, null, undefined); 0;"#
        ),
        0
    );
}

#[test]
fn object_literals_and_property_reads() {
    assert_eq!(run("var o = {a: 1}; o.a;"), 1);
    assert_eq!(run("({a: 1, b: 2}).b;"), 2);
    assert_eq!(run("var a = 3; var o = {a}; o.a;"), 3);
    assert_eq!(run("var o = {n: 1, n: 2}; o.n;"), 2);
    assert_eq!(run(r#"var o = {a: 7}; o["a"];"#), 7);
    assert_eq!(run(r#"var k = "x"; var o = {[k]: 5}; o.x;"#), 5);
    assert_eq!(run("var o = {1: 4}; o[1];"), 4);
    assert_eq!(run(r#"var o = {1: 4}; o["1"];"#), 4);
    assert_eq!(run("var o = {a: {b: 9}}; o.a.b;"), 9);
    assert_eq!(run("var o = {}; o.none === undefined ? 1 : 2;"), 1);
    assert_eq!(
        run("var o = {f: function (x) { return x + 1; }}; o.f(4);"),
        5
    );
}

#[test]
fn object_property_writes_updates_and_delete() {
    assert_eq!(run("var o = {}; o.a = 1; o.a;"), 1);
    assert_eq!(run("var o = {}; o.a = 1; o.a += 2; o.a;"), 3);
    assert_eq!(run("var o = {n: 1}; o.n++; o.n;"), 2);
    assert_eq!(run("var o = {n: 5}; o.n--;"), 5);
    assert_eq!(run("var o = {n: 5}; ++o.n;"), 6);
    assert_eq!(run("var o = {n: 5}; o.n *= 2; o.n;"), 10);
    assert_eq!(run("var o = {a: 1}; 'a' in o ? 1 : 2;"), 1);
    assert_eq!(run("var o = {a: 1}; delete o.a; 'a' in o ? 1 : 2;"), 2);
    assert_eq!(
        run("var o = {}; o.m = 1; delete o.m; o.m === undefined ? 1 : 2;"),
        1
    );
}

#[test]
fn inline_cached_property_accesses_stay_correct() {
    // A site that saw one shape must still answer for another.
    assert_eq!(
        run("function read(o) { return o.a; } read({a: 1}) * 10 + read({a: 2, b: 3});"),
        12
    );
    // The same site, alternating between shapes.
    assert_eq!(
        run(
            "function read(o) { return o.a; } var s = 0; var i = 0; while (i < 4) { s = s + read(i % 2 === 0 ? {a: 1} : {a: 2, b: 0}); i = i + 1; } s;"
        ),
        6
    );
    // A cached own property, then the same name from the prototype chain.
    assert_eq!(
        run(
            "function read(o) { return o.a; } var proto = {a: 5}; var child = Object.create(proto); child.a = 1; var first = read(child); delete child.a; first * 10 + read(child);"
        ),
        15
    );
    // Growth past the initial slot capacity keeps the layout in step.
    assert_eq!(
        run(
            "var o = {}; var i = 0; while (i < 12) { o['k' + i] = i; i = i + 1; } var s = 0; var j = 0; while (j < 12) { s = s + o['k' + j]; j = j + 1; } s;"
        ),
        66
    );
    // Writes at a cached site still append, and still reject `__proto__`.
    assert_eq!(run("var o = {}; o.a = 1; o.b = 2; o.a + o.b;"), 3);
    assert_eq!(run("var p = {z: 9}; var o = {}; o.__proto__ = p; o.z;"), 9);
    // An array and a plain object at the same site answer their own kinds.
    assert_eq!(
        run("function read(o) { return o.length; } read([1, 2, 3]) * 10 + read({length: 4});"),
        34
    );
    // Compound assignment, update and a member loop head at the same sites.
    assert_eq!(run("var o = {n: 1}; o.n += 2; o.n *= 2; o.n;"), 6);
    assert_eq!(
        run("var a = [1, 2]; var o = {}; for (o.v of a) { } o.v;"),
        2
    );
    assert_eq!(
        run("var a = [1, 2]; var n = 0; for (a.n of a) { n = n + 1; } n;"),
        2
    );
}

#[test]
fn accesses_past_the_inline_cache_pool_still_work() {
    // More statically named sites than the module's cache pool holds: the extra
    // sites are compiled as plain calls and must behave identically.
    let mut js = String::from("var o = {a: 0}; ");
    for _ in 0..300 {
        js.push_str("o.a = o.a + 1; ");
    }
    js.push_str("o.a;");
    assert_eq!(run(&js), 300);
}

#[test]
fn method_names_are_matched_without_decoding_the_key() {
    // A key built from code units names the same method as a literal.
    assert_eq!(
        run(
            "var a = [1]; var f = a[String.fromCharCode(112, 117, 115, 104)]; f.call(a, 2); a.length;"
        ),
        2
    );
    // A name that only `Object.prototype` has still binds, as it always did.
    assert_eq!(run(r#"var a = [1]; a.hasOwnProperty(0) ? 1 : 2;"#), 1);
    assert_eq!(run("var o = {a: 1}; o[String.fromCharCode(97)];"), 1);
    // A non-ASCII key names neither a method nor an element.
    assert_eq!(run(r#"var a = [1]; a["\u00e9"] === undefined ? 1 : 2;"#), 1);
    assert_eq!(run(r#"var a = []; a["01"] === undefined ? 1 : 2;"#), 1);
    assert_eq!(run("var a = [7]; a[0] + a['0'];"), 14);
}

#[test]
fn object_identity_truthiness_and_chaining() {
    assert_eq!(run("var o = {}; o === o ? 1 : 2;"), 1);
    assert_eq!(run("var o = {}; o === {} ? 1 : 2;"), 2);
    assert_eq!(run("var o = {}; Object.is(o, o) ? 1 : 0;"), 1);
    assert_eq!(run("var o = {}; Object.is(o, {}) ? 1 : 0;"), 0);
    assert_eq!(run("var r = 0; if ({}) { r = 1; } else { r = 2; } r;"), 1);
    assert_eq!(run("var o = null; o?.a === undefined ? 1 : 2;"), 1);
    assert_eq!(run("var o = {a: 4}; o?.a;"), 4);
    assert_eq!(run("var o = {a: 1}; o.a.x === undefined ? 1 : 2;"), 1);
}

#[test]
fn objects_stringify_and_flow_through_functions() {
    assert_eq!(
        run(r#"var o = {a: 1}; String(o) === "[object Object]" ? 1 : 2;"#),
        1
    );
    assert_eq!(
        run(r#"var o = {}; o + "" === "[object Object]" ? 1 : 2;"#),
        1
    );
    assert_eq!(run("function f(o) { return o.a; } f({a: 8});"), 8);
    assert_eq!(
        run("var o = {n: 1}; function g() { return o.n; } g(); o.n = 2; g();"),
        2
    );
    assert_eq!(run("var o = {n: 1}; console.log(o, o.n); 0;"), 0);
}

#[test]
fn object_literals_spread_and_define_accessors() {
    assert_eq!(run("var o = {...{a: 1}, b: 2}; o.a + o.b;"), 3);
    assert_eq!(
        run("var base = {a: 1}; var o = {b: 2, ...base}; o.a + o.b + o.b;"),
        5
    );
    assert_eq!(run("var o = {get a() { return 7; }}; o.a;"), 7);
    assert_eq!(
        run(
            "var o = {_v: 1, get v() { return this._v; }, set v(n) { this._v = n; }}; o.v = 5; o.v;"
        ),
        5
    );
    assert_eq!(run("var o = {...{a: 1}}; Object.keys(o).length;"), 1);
}

#[test]
fn object_prototype_chain() {
    assert_eq!(
        run("Object.getPrototypeOf({}) === Object.prototype ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("Object.getPrototypeOf([]) === Array.prototype ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("Object.getPrototypeOf(Array.prototype) === Object.prototype ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("Object.getPrototypeOf(Object.prototype) === null ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var o = Object.create(null); Object.getPrototypeOf(o) === null ? 1 : 0;"),
        1
    );
    assert_eq!(run("var p = {a: 1}; var o = Object.create(p); o.a;"), 1);
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); o.a = 2; p.a === 1 && o.a === 2 ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); o.b = 2; p.b === undefined ? 1 : 0;"),
        1
    );
    assert_eq!(
        run(
            "var p = {a: 1}; var o = Object.create(p); Array.prototype === Object.getPrototypeOf(o) ? 0 : 1;"
        ),
        1
    );
}

#[test]
fn object_prototype_membership_and_enumerability() {
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); Object.hasOwn(o, 'a') ? 0 : 1;"),
        1
    );
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); Object.hasOwn(p, 'a') ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); 'a' in o ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); delete o.a; 'a' in o ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); o.hasOwnProperty('a') ? 0 : 1;"),
        1
    );
    assert_eq!(
        run("var p = {}; var o = Object.create(p); p.isPrototypeOf(o) ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var o = {a: 1}; Object.keys(o).length === 1 ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var p = {a: 1}; var o = Object.create(p); Object.keys(o).length === 0 ? 1 : 0;"),
        1
    );
}

#[test]
fn object_proto_accessor_and_literals() {
    assert_eq!(run("var p = {a: 1}; var o = {__proto__: p}; o.a;"), 1);
    assert_eq!(
        run("var p = {a: 1}; var o = {__proto__: p}; Object.getPrototypeOf(o) === p ? 1 : 0;"),
        1
    );
    assert_eq!(run("var p = {a: 1}; var o = {}; o.__proto__ = p; o.a;"), 1);
    assert_eq!(
        run("var o = {}; o.__proto__ = null; Object.getPrototypeOf(o) === null ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var o = {}; o.__proto__ === Object.prototype ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var o = Object.create(null); o.toString === undefined ? 1 : 0;"),
        1
    );
}

#[test]
fn object_prototypes_are_mutable() {
    assert_eq!(
        run(
            "Array.prototype.double = function () { return this.length * 2; }; var a = [1, 2]; a.double();"
        ),
        4
    );
    assert_eq!(run("Object.prototype.tag = 7; var o = {}; o.tag;"), 7);
    assert_eq!(run("Object.setPrototypeOf({}, null) === null ? 0 : 1;"), 1);
}

#[test]
fn object_prototype_cycles_are_refused() {
    assert_eq!(
        run(
            "var a = {}; var b = {}; Object.setPrototypeOf(a, b); Object.setPrototypeOf(b, a); Object.getPrototypeOf(b) === a ? 0 : 1;"
        ),
        1
    );
    assert_eq!(
        run("var a = {}; Object.setPrototypeOf(a, a); Object.getPrototypeOf(a) === null ? 0 : 1;"),
        1
    );
}

#[test]
fn direct_calls_respect_reassignment_and_escapes() {
    assert_eq!(
        run(
            "function f(x) { return x + 1; } var g = f; f = function (x) { return x * 10; }; f(5) + g(1);"
        ),
        52
    );
}

#[test]
fn numeric_parameters_stay_correct_with_mixed_calls() {
    assert_eq!(
        run(
            r#"function add(a, b) { return a + b; } add(1, 2) + (add("a", "b") === "ab" ? 10 : 0);"#
        ),
        13
    );
}

#[test]
fn missing_and_default_arguments_keep_their_values() {
    assert_eq!(
        run("function f(a, b) { return b; } f(1) === undefined ? 1 : 0;"),
        1
    );
    assert_eq!(run("function f(a = 5) { return a; } f();"), 5);
}

#[test]
fn initialized_loop_bindings_compile_without_tdz_checks() {
    let ir = Engine::new()
        .compile(
            "function f(n) { let acc = 0.0; for (let i = 1; i <= n; i = i + 1) { acc = acc + Math.sqrt(i); } return acc; } f(10);",
        )
        .unwrap();
    let clif = ir.clif();
    assert!(!clif.contains("trapnz"), "{clif}");
    assert!(clif.contains("fcmp le"), "{clif}");
}

#[test]
fn numeric_comparison_conditions_match_js_semantics() {
    assert_eq!(
        run("var r = 0; if (NaN < 1) { r = 1; } else { r = 2; } r;"),
        2
    );
    assert_eq!(run("NaN !== NaN ? 1 : 0;"), 1);
    assert_eq!(run("-0 === 0 ? 1 : 0;"), 1);
    assert_eq!(run("-0 < 0 ? 1 : 0;"), 0);
}

#[test]
fn array_literals_length_and_indices() {
    assert_eq!(run("[];0;"), 0);
    assert_eq!(run("[1, 2, 3].length;"), 3);
    assert_eq!(run("var a = [10, 20, 30]; a[1];"), 20);
    assert_eq!(run(r#"var a = [10, 20]; a["1"];"#), 20);
    assert_eq!(run("var a = [1]; a[3] = 4; a.length;"), 4);
    assert_eq!(
        run("var a = [1, 2, 3]; a.length = 1; a[2] === undefined ? 1 : 0;"),
        1
    );
    assert_eq!(run("var a = [1, 2, 3]; a.length = 5; a.length;"), 5);
    assert_eq!(run("var a = [1, 2]; a[0]++; a[1] += 5; a[0] + a[1];"), 9);
    assert_eq!(run("var a = [1, 2]; 1 in a ? 1 : 0;"), 1);
    assert_eq!(run("var a = [1, 2]; 2 in a ? 1 : 0;"), 0);
    assert_eq!(
        run("var a = [1, 2]; delete a[0]; a[0] === undefined ? 1 : 0;"),
        1
    );
    assert_eq!(run("var a = [1, 2]; a === a ? 1 : 0;"), 1);
    assert_eq!(run("var a = []; a === [] ? 0 : 1;"), 1);
    assert_eq!(run("var r = 0; if ([]) { r = 1; } r;"), 1);
    assert_eq!(run("[1, , 3].length;"), 3);
    assert_eq!(run("var a = [[1, 2], [3]]; a[0][1] + a[1][0];"), 5);
}

#[test]
fn array_mutation_methods() {
    assert_eq!(run("var a = []; a.push(1, 2); a.length;"), 2);
    assert_eq!(run("var a = [1]; a.push(2); a[1];"), 2);
    assert_eq!(run("var a = [1, 2]; a.pop();"), 2);
    assert_eq!(run("var a = [1, 2]; a.pop(); a.length;"), 1);
    assert_eq!(run("var a = []; a.pop() === undefined ? 1 : 0;"), 1);
    assert_eq!(run("var a = [1, 2]; a.shift();"), 1);
    assert_eq!(run("var a = [1, 2]; a.shift(); a[0];"), 2);
    assert_eq!(run("var a = [3]; a.unshift(1, 2); a[0] + a[2];"), 4);
    assert_eq!(run("var a = [1, 2, 3]; a.reverse(); a[0];"), 3);
    assert_eq!(run("var a = [1, 2]; a.reverse() === a ? 1 : 0;"), 1);
}

#[test]
fn array_accessor_and_search_methods() {
    assert_eq!(run(r#"[1, 2, 3].join() === "1,2,3" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"[1, 2].join("-") === "1-2" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"[1, null, 3].join("-") === "1--3" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"String([1, 2]) === "1,2" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"[1, 2] + "" === "1,2" ? 1 : 0;"#), 1);
    assert_eq!(run("var a = [1, 2, 3, 4]; a.slice(1, 3).length;"), 2);
    assert_eq!(run("var a = [1, 2, 3, 4]; a.slice(-2)[0];"), 3);
    assert_eq!(run("var a = [1, 2]; a.concat([3, 4]).length;"), 4);
    assert_eq!(run("var a = [1, 2]; a.concat(3)[2];"), 3);
    assert_eq!(run("var a = [1, 2, 3]; a.indexOf(2);"), 1);
    assert_eq!(run("var a = [1, 2, 3]; a.indexOf(9);"), -1);
    assert_eq!(run("var a = [1, 2, 3]; a.indexOf(3, 0);"), 2);
    assert_eq!(run("var a = [1, 2, 3]; a.includes(2) ? 1 : 0;"), 1);
    assert_eq!(run("var a = [1, 2, 3]; a.includes(9) ? 0 : 1;"), 1);
    assert_eq!(run("var a = [NaN]; a.includes(NaN) ? 1 : 0;"), 1);
    assert_eq!(run(r#"var a = ["a", "b"]; a.indexOf("b");"#), 1);
}

#[test]
fn array_iteration_methods_call_closures() {
    assert_eq!(
        run("var s = 0; [1, 2, 3].forEach(function (x) { s = s + x; }); s;"),
        6
    );
    assert_eq!(
        run("var a = [1, 2, 3].map(function (x) { return x * 2; }); a[2];"),
        6
    );
    assert_eq!(
        run("var a = [1, 2, 3, 4].filter(function (x) { return x > 2; }); a.length;"),
        2
    );
    assert_eq!(
        run("[1, 2, 3].reduce(function (acc, x) { return acc + x; });"),
        6
    );
    assert_eq!(
        run("[1, 2].reduce(function (acc, x) { return acc + x; }, 10);"),
        13
    );
    assert_eq!(
        run("[1, 2, 3].some(function (x) { return x > 2; }) ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("[1, 2, 3].every(function (x) { return x > 0; }) ? 1 : 0;"),
        1
    );
    assert_eq!(run("[1, 2, 3].find(function (x) { return x > 1; });"), 2);
    assert_eq!(
        run("[1, 2, 3].findIndex(function (x) { return x > 1; });"),
        1
    );
    assert_eq!(
        run("var plus = [1, 2].map(function (x) { return x + 1; }); plus[0] + plus[1];"),
        5
    );
}

#[test]
fn array_at_search_and_right_folds() {
    assert_eq!(run("[1, 2, 3].at(1);"), 2);
    assert_eq!(run("[1, 2, 3].at(-1);"), 3);
    assert_eq!(run("[1, 2, 3].at();"), 1);
    assert_eq!(run("[1, 2, 3].at(9) === undefined ? 1 : 0;"), 1);
    assert_eq!(run("[1, 2, 3].at(-9) === undefined ? 1 : 0;"), 1);
    assert_eq!(run("[1, 2, 1].lastIndexOf(1);"), 2);
    assert_eq!(run("[1, 2, 1].lastIndexOf(1, 1);"), 0);
    assert_eq!(run("[1, 2].lastIndexOf(3);"), -1);
    assert_eq!(run("[1, 2].lastIndexOf(2, -5);"), -1);
    assert_eq!(
        run(r#"["a", "b"].reduceRight(function (acc, x) { return acc + x; }) === "ba" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run("[1, 2, 3].reduceRight(function (acc, x) { return acc + x; }, 10);"),
        16
    );
    assert_eq!(
        run("[1, 2, 3].findLast(function (x) { return x < 3; });"),
        2
    );
    assert_eq!(
        run("[1, 2, 3].findLastIndex(function (x) { return x < 3; });"),
        1
    );
    assert_eq!(
        run("[1, 2].findLast(function (x) { return x > 5; }) === undefined ? 1 : 0;"),
        1
    );
}

#[test]
fn array_fill_copy_and_flatten_methods() {
    assert_eq!(run("[1, 2, 3].fill(0)[1];"), 0);
    assert_eq!(
        run(r#"[1, 2, 3].fill(0, 1).join() === "1,0,0" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run("[1, 2, 3].fill(0, 1, 2).join() === \"1,0,3\" ? 1 : 0;"),
        1
    );
    assert_eq!(run("var a = [1, 2, 3]; a.fill(0) === a ? 1 : 0;"), 1);
    assert_eq!(
        run(r#"[1, 2, 3, 4].copyWithin(0, 2).join() === "3,4,3,4" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"[1, 2, 3].copyWithin(1, 0).join() === "1,1,2" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("[1, [2, [3]]].flat()[2][0];"), 3);
    assert_eq!(run("[1, [2, [3]]].flat().length;"), 3);
    assert_eq!(run("[1, [2, [3]]].flat(2).length;"), 3);
    assert_eq!(run("[1, [2, [3]]].flat(Infinity).length;"), 3);
    assert_eq!(run("[1, [2, [3]]].flat(0).length;"), 2);
    assert_eq!(
        run("[1, 2].flatMap(function (x) { return [x, x]; }).length;"),
        4
    );
    assert_eq!(run("[1, 2].flatMap(function (x) { return x; })[1];"), 2);
}

#[test]
fn array_sort_splice_and_copy_variants() {
    assert_eq!(run("[10, 9, 1].sort()[0];"), 1);
    assert_eq!(run("[10, 9, 1].sort()[2];"), 9);
    assert_eq!(
        run("[10, 9, 1].sort(function (a, b) { return b - a; })[0];"),
        10
    );
    assert_eq!(run("var a = [2, 1]; a.sort() === a ? 1 : 0;"), 1);
    assert_eq!(
        run(r#"var a = [1, 2, 3, 4]; a.splice(1, 2).join() === "2,3" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var a = [1, 2, 3, 4]; a.splice(1, 2, 9); a.join() === "1,9,4" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("var a = [1, 2, 3]; a.splice(1); a.length;"), 1);
    assert_eq!(run("var a = [1, 2, 3]; a.splice(-1)[0];"), 3);
    assert_eq!(run("[3, 1, 2].toReversed()[0];"), 2);
    assert_eq!(run("var a = [3, 1, 2]; a.toReversed(); a[0];"), 3);
    assert_eq!(run("[10, 9, 1].toSorted()[0];"), 1);
    assert_eq!(run("var a = [2, 1]; a.toSorted(); a[0];"), 2);
    assert_eq!(
        run(r#"[1, 2].toSpliced(0, 1, 7).join() === "7,2" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("var a = [1, 2]; a.toSpliced(0, 1); a.length;"), 2);
    assert_eq!(run("[1, 2].with(0, 9)[0];"), 9);
    assert_eq!(run("var a = [1, 2]; a.with(-1, 9)[1] + a[1];"), 11);
    assert_eq!(run("[1, 2].with(5, 9).length;"), 2);
    assert_eq!(run("[7, 8].keys()[1];"), 1);
    assert_eq!(run("[7, 8].values()[1];"), 8);
    assert_eq!(run("[7, 8].keys().length;"), 2);
    assert_eq!(run("[7, 8].entries()[1][0] + [7, 8].entries()[1][1];"), 9);
    assert_eq!(run("var a = [1]; a.valueOf() === a ? 1 : 0;"), 1);
}

#[test]
fn map_constructor_and_methods() {
    assert_eq!(run("new Map().size;"), 0);
    assert_eq!(run("Map().size;"), 0);
    assert_eq!(run(r#"var m = new Map(); m.set("a", 1); m.get("a");"#), 1);
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.set("a", 2); m.get("a");"#),
        2
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.set("a", 2); m.size;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.get("b") === undefined ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.has("a") ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"var m = new Map(); m.has("a") ? 0 : 1;"#), 1);
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.delete("a") ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.delete("a"); m.has("a") ? 0 : 1;"#),
        1
    );
    assert_eq!(run(r#"var m = new Map(); m.delete("a") ? 0 : 1;"#), 1);
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.clear(); m.size;"#),
        0
    );
    assert_eq!(run("new Map().set(1, 2).get(1);"), 2);
    assert_eq!(
        run(r#"var m = new Map(); m.set(1, 2); m.set("1", 3); m.size;"#),
        2
    );
    assert_eq!(run("var m = new Map(); m.set(NaN, 5); m.get(NaN);"), 5);
    assert_eq!(
        run("var k = {}; var m = new Map(); m.set(k, 7); m.get(k);"),
        7
    );
    assert_eq!(
        run(r#"var m = new Map(); var set = m.set; set("a", 3); m.get("a");"#),
        3
    );
    assert_eq!(run("Array.isArray(new Map()) ? 0 : 1;"), 1);
}

#[test]
fn map_for_each_calls_closures() {
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.set("b", 2); var s = 0; m.forEach(function (v, k) { s = s + v; }); s;"#
        ),
        3
    );
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.set("b", 2); var keys = ""; m.forEach(function (v, k) { keys = keys + k; }); keys === "ab" ? 1 : 0;"#
        ),
        1
    );
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.forEach(function (v, k, map) { m.delete(k); }); m.size;"#
        ),
        0
    );
}

#[test]
fn map_iteration_accessors_return_arrays() {
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.set("b", 2); m.keys().length;"#),
        2
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.set("b", 2); m.keys()[1] === "b" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.set("b", 2); m.values()[0];"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.entries()[0][0] === "a" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.entries()[0][1];"#),
        1
    );
    assert_eq!(run("new Map().keys().length;"), 0);
    assert_eq!(run("new Map().entries().length;"), 0);
}

#[test]
fn map_stays_correct_at_scale() {
    // The entry index replaces a linear scan, so a map has to keep insertion
    // order, overwrite in place and survive a delete of a key it still has to
    // be able to find. Tombstones are swept once they outnumber live entries,
    // which 200 deletes out of 256 entries reaches.
    assert_eq!(
        run(r#"var m = new Map();
               for (var i = 0; i < 256; i = i + 1) { m.set(i, i * 3); }
               var sum = 0;
               for (var i = 0; i < 256; i = i + 1) { sum = sum + m.get(i); }
               sum;"#),
        97920
    );
    assert_eq!(
        run(r#"var m = new Map();
               for (var i = 0; i < 256; i = i + 1) { m.set(i, i); }
               for (var i = 0; i < 256; i = i + 2) { m.delete(i); }
               m.size * 1000 + m.get(1) + (m.has(2) ? 0 : 100) + m.keys().length;"#),
        128229
    );
    // A key that comes back after a delete moves to the end of the order.
    assert_eq!(
        run(r#"var m = new Map();
               m.set("a", 1); m.set("b", 2); m.delete("a"); m.set("a", 3);
               var keys = "";
               m.forEach(function (v, k) { keys = keys + k; });
               keys === "ba" ? m.size : 0;"#),
        2
    );
    // `set` on a live key keeps its position and its value is the new one.
    assert_eq!(
        run(r#"var m = new Map();
               for (var i = 0; i < 32; i = i + 1) { m.set(i, 0); }
               for (var i = 0; i < 32; i = i + 1) { m.set(i, i); }
               m.keys()[0] * 1000 + m.get(31);"#),
        31
    );
    // More tombstones than live entries sweeps them, keeping the order.
    assert_eq!(
        run(r#"var m = new Map();
               for (var i = 0; i < 64; i = i + 1) { m.set(i, i); }
               for (var i = 0; i < 40; i = i + 1) { m.delete(i); }
               m.size * 10000 + m.keys()[0] * 100 + m.get(41);"#),
        244041
    );
    // SameValueZero: one key for -0 and 0, one for every NaN, identity for
    // strings and objects.
    assert_eq!(
        run("var m = new Map(); m.set(-0, 1); m.set(0, 2); m.size;"),
        1
    );
    assert_eq!(run("var m = new Map(); m.set(-0, 1); m.get(0);"), 1);
    assert_eq!(
        run("var m = new Map(); m.set(NaN, 1); m.set(NaN, 2); m.get(NaN);"),
        2
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("1", 1); m.set(1, 2); m.size;"#),
        2
    );
    assert_eq!(
        run(
            r#"var a = {}; var b = {}; var m = new Map(); m.set(a, 1); m.set(b, 2);
               (m.get(a) === 1 && m.get(b) === 2) ? m.size : 0;"#
        ),
        2
    );
    // A value read through the entry index is the one the key was set with.
    assert_eq!(
        run(r#"var m = new Map();
               for (var i = 0; i < 64; i = i + 1) { m.set(i * 7919 % 64, i); }
               m.get(3 * 7919 % 64);"#),
        3
    );
}

#[test]
fn property_sites_serve_several_shapes() {
    // One access site, eight layouts: the inline cache remembers enough of them
    // that the answer does not depend on how recently a shape was seen.
    assert_eq!(
        run(r#"function read(o) { return o.a + o.b + o.c + o.d; }
               var objs = [];
               for (var i = 0; i < 8; i = i + 1) {
                   objs.push(i === 0 ? { a: 1, b: 1, c: 1, d: 1 }
                            : i === 1 ? { d: 1, c: 1, b: 1, a: 1 }
                            : i === 2 ? { a: 1, b: 1, c: 1, d: 1, e: 9 }
                            : i === 3 ? { b: 1, a: 1, d: 1, c: 1 }
                            : i === 4 ? { a: 1, b: 1, c: 1, d: 1, e: 9, f: 9 }
                            : i === 5 ? { q: 1, a: 1, b: 1, c: 1, d: 1 }
                            : i === 6 ? { a: 1, x: 1, b: 1, c: 1, d: 1 }
                            : { d: 1, a: 1, b: 1, c: 1 });
               }
               var sum = 0;
               for (var p = 0; p < 4; p = p + 1) {
                   for (var i = 0; i < 8; i = i + 1) { sum = sum + read(objs[i]); }
               }
               sum;"#),
        128
    );
    // A shape that changes between accesses still reads the right slot: the
    // fast path trusts a shape match and nothing else.
    assert_eq!(
        run(r#"var o = { a: 1 };
               function bump(o, n) { o.a = n; o.b = n; o.c = n; return o.a + o.b + o.c; }
               var sum = 0;
               for (var i = 0; i < 8; i = i + 1) { sum = sum + bump(o, i); }
               sum;"#),
        84
    );
    // Two sites on the same object, one read after the other site added a
    // property: the first site's cached slot index must not be reused.
    assert_eq!(
        run(r#"var o = { a: 1, b: 2 };
               function reads(o) { return o.b; }
               function adds(o) { o.z = 9; return o.z; }
               var first = reads(o);
               adds(o);
               reads(o) * 100 + first + o.b;"#),
        204
    );
}

#[test]
fn array_constructor_and_method_references() {
    assert_eq!(run("Array.isArray([]) ? 1 : 0;"), 1);
    assert_eq!(run("Array.isArray({}) ? 0 : 1;"), 1);
    assert_eq!(run("Array.isArray(1) ? 0 : 1;"), 1);
    assert_eq!(run("Array().length;"), 0);
    assert_eq!(run("Array(1, 2, 3).length;"), 3);
    assert_eq!(run("Array(3).length;"), 3);
    assert_eq!(run("new Array(2).length;"), 2);
    assert_eq!(run("new Array(7, 8)[1];"), 8);
    assert_eq!(run("Array.of(7).length;"), 1);
    assert_eq!(run("Array.of(7)[0];"), 7);
    assert_eq!(run("Array.of(1, 2, 3).length;"), 3);
    assert_eq!(run("Array.of().length;"), 0);
    assert_eq!(run("Array.from([1, 2])[1];"), 2);
    assert_eq!(run("var a = [1]; Array.from(a) === a ? 0 : 1;"), 1);
    assert_eq!(run("Array.from('ab').length;"), 2);
    assert_eq!(run("Array.from('ab')[1] === 'b' ? 1 : 0;"), 1);
    assert_eq!(
        run("Array.from({length: 2, 0: 'x', 1: 'y'})[1] === 'y' ? 1 : 0;"),
        1
    );
    assert_eq!(run("var a = []; var push = a.push; push(4); a[0];"), 4);
}

#[test]
fn this_in_methods_and_arrows() {
    assert_eq!(
        run("var o = { x: 7, f: function () { return this.x; } }; o.f();"),
        7
    );
    assert_eq!(
        run("var o = { x: 7, f: function () { return this.x; } }; o['f']();"),
        7
    );
    assert_eq!(run("var o = { x: 2, f() { return this.x; } }; o.f();"), 2);
    assert_eq!(
        run("var o = { x: 1, f: function () { return this === o; } }; o.f() ? 1 : 0;"),
        1
    );
    assert_eq!(
        run(
            "var o = { x: 7, f: function () { return this.x; } }; var g = o.f; g() === undefined ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run("var o = { x: 5, f: function () { var g = () => this.x; return g(); } }; o.f();"),
        5
    );
    assert_eq!(
        run("var o = { x: 3, f: function () { return () => this.x; } }; var g = o.f(); g();"),
        3
    );
}

#[test]
fn typeof_operator() {
    assert_eq!(run(r#"typeof 1 === "number" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof "s" === "string" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof true === "boolean" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof undefined === "undefined" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof null === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof {} === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof [1] === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof function () {} === "function" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"function f() {} typeof f === "function" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"typeof notDefined === "undefined" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"typeof (alsoNotDefined) === "undefined" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"typeof Math === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Number === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"var x; typeof x === "undefined" ? 1 : 0;"#), 1);
}

#[test]
fn array_callbacks_receive_index_and_array() {
    assert_eq!(
        run("[10, 20].map(function (x, i) { return x + i; })[1];"),
        21
    );
    assert_eq!(
        run("[1, 2, 3].map(function (x, i, arr) { return arr.length; })[0];"),
        3
    );
    assert_eq!(
        run("[1, 2, 3].filter(function (x, i) { return i > 0; }).length;"),
        2
    );
    assert_eq!(
        run(
            r#"var out = ""; [1, 2, 3].forEach(function (x, i) { out = out + i; }); out === "012" ? 1 : 0;"#
        ),
        1
    );
    assert_eq!(
        run("var a = [1, 2, 3]; a.reduce(function (acc, x) { return acc * x; });"),
        6
    );
    assert_eq!(
        run("[1, 2, 3].findIndex(function (x) { return x === 9; }) === -1 ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("[1, 2, 3].some(function (x) { return x > 9; }) ? 0 : 1;"),
        1
    );
    assert_eq!(
        run("[1, 2, 3].every(function (x) { return x > 1; }) ? 0 : 1;"),
        1
    );
    assert_eq!(
        run("var a = [1, 2, 3]; a.map(function (x) { return [x, x * 2]; })[1][0];"),
        2
    );
    assert_eq!(
        run("[[1, 2], [3, 4]].map(function (p) { return p[0] + p[1]; })[1];"),
        7
    );
}

#[test]
fn array_methods_copy_and_compose() {
    assert_eq!(run("var a = [1, 2]; var b = a.slice(); b[0] = 9; a[0];"), 1);
    assert_eq!(
        run("var a = [1]; var b = a.concat([2]); a.length + b.length;"),
        3
    );
    assert_eq!(
        run(r#"var a = [1, 2, 3]; a.slice(1).join(",") === "2,3" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("var a = [1, 2, 3]; a.slice(5).length;"), 0);
    assert_eq!(run("var a = [1, 2, 3]; a.slice(-2, -1)[0];"), 2);
    assert_eq!(
        run(
            r#"var a = [1, 2, 3]; a.map(function (x) { return x * x; }).join(",") === "1,4,9" ? 1 : 0;"#
        ),
        1
    );
    assert_eq!(
        run(r#"var a = [1, 2, 3]; a.join("") === "123" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("var a = [1, 2, 3]; a.concat(a).length;"), 6);
    assert_eq!(
        run(r#"var a = ["a", "b"]; a.reverse(); a.join("") === "ba" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var a = [5]; a.unshift(1, 2, 3); a.join(",") === "1,2,3,5" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("[1, 2, 3].includes(3, 1) ? 1 : 0;"), 1);
    assert_eq!(run(r#"["a", "b", "c"].indexOf("c", 5) === -1 ? 1 : 0;"#), 1);
}

#[test]
fn array_indices_length_and_aliasing() {
    assert_eq!(run("var a = []; a[0] = 1; a.length;"), 1);
    assert_eq!(run("var a = [1, 2, 3]; a[10] = 5; a.length;"), 11);
    assert_eq!(run("var a = [1, 2, 3]; delete a[1]; a.length;"), 3);
    assert_eq!(
        run("var a = [1, 2, 3]; delete a[1]; a[1] === undefined ? 1 : 0;"),
        1
    );
    assert_eq!(
        run(r#"var a = [1, 2, 3]; a.length = 2; a.join(",") === "1,2" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var a = [1, 2, 3]; a[1] = 9; a.join(",") === "1,9,3" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("var a = [1, 2]; var b = a; b.push(3); a.length;"), 3);
    assert_eq!(run("[1, [2, [3]]][1][1][0];"), 3);
    assert_eq!(
        run("var a = [1, 2, 3]; a.reverse(); a[0] === 3 && a[2] === 1 ? 1 : 0;"),
        1
    );
    assert_eq!(
        run(r#"Array.isArray([1]) && !Array.isArray("x") ? 1 : 0;"#),
        1
    );
    assert_eq!(run("var a = [1, 2]; a.indexOf(1, 1) === -1 ? 1 : 0;"), 1);
}

#[test]
fn array_closures_capture_and_mutate() {
    assert_eq!(
        run("var a = []; function add(x) { a.push(x); } add(1); add(2); a.length;"),
        2
    );
    assert_eq!(
        run("var a = [1, 2]; var f = function () { return a.length; }; a.push(3); f();"),
        3
    );
    assert_eq!(
        run("var f = function () { var inner = [1]; inner.push(2); return inner; }; f().length;"),
        2
    );
    assert_eq!(
        run("var a = []; for (var i = 0; i < 5; i = i + 1) { a.push(i * i); } a[4];"),
        16
    );
    assert_eq!(
        run(
            "var a = [1, 2, 3, 4].filter(function (x) { return x > 2; }); a.map(function (x) { return x * 10; })[1];"
        ),
        40
    );
}

#[test]
fn map_values_hold_every_value_kind() {
    assert_eq!(run("new Map().size;"), 0);
    assert_eq!(run("new Map().set(1, 2).get(1);"), 2);
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1).set("b", 2); m.size;"#),
        2
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", [1, 2]); m.get("a")[1];"#),
        2
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", {n: 5}); m.get("a").n;"#),
        5
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("o", {n: 1}); m.get("o").n = 2; m.get("o").n;"#),
        2
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("f", function () { return 3; }); m.get("f")();"#),
        3
    );
    assert_eq!(run("var m = new Map(); m.set(true, 1); m.get(true);"), 1);
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", [1, 2]); m.get("a").push(3); m.get("a").length;"#),
        3
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set(1, "one"); typeof m.get(1) === "string" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.get("a") === 1 ? 1 : 0;"#),
        1
    );
}

#[test]
fn map_keys_use_same_value_zero_and_identity() {
    assert_eq!(
        run(r#"var m = new Map(); m.set(1, 1); m.set("1", 2); m.get(1);"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set(1, 1); m.set("1", 2); m.size;"#),
        2
    );
    assert_eq!(
        run("var m = new Map(); m.set(NaN, 1); m.set(NaN, 2); m.size;"),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set(0, "zero"); m.get(-0) === "zero" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("k", 1); m.get("K") === undefined ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run("var m = new Map(); var k = {}; m.set(k, 1); m.has(k) ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var m = new Map(); m.set({}, 1); m.has({}) ? 0 : 1;"),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.set("a", 2); m.size;"#),
        1
    );
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.delete("a"); m.get("a") === undefined ? 1 : 0;"#
        ),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.set("b", 2); m.delete("a"); m.size;"#),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.clear(); m.set("b", 2); m.get("b");"#),
        2
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); m.clear(); m.has("a") ? 0 : 1;"#),
        1
    );
}

#[test]
fn map_for_each_receives_map_and_preserves_order() {
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.set("b", 2); var out = ""; m.forEach(function (v, k) { out = out + k + v; }); out === "a1b2" ? 1 : 0;"#
        ),
        1
    );
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.set("b", 2); var t = 0; m.forEach(function (v) { t = t * 10 + v; }); t;"#
        ),
        12
    );
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); var same = 0; m.forEach(function (v, k, map) { same = map === m ? 1 : 0; }); same;"#
        ),
        1
    );
    assert_eq!(
        run("var m = new Map(); var c = 0; m.forEach(function () { c = c + 1; }); c;"),
        0
    );
    assert_eq!(
        run(
            "var count = 0; var m = new Map(); m.set(\"a\", 1); m.forEach(function () { count = count + 1; }); count;"
        ),
        1
    );
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.forEach(function (v, k, map) { map.set(k + "!", v * 10); }); m.size;"#
        ),
        2
    );
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); m.set("b", 2); m.forEach(function (v, k, map) { if (k === "a") { m.delete(k); } }); m.size;"#
        ),
        1
    );
}

#[test]
fn map_flows_through_functions_and_containers() {
    assert_eq!(
        run(
            r#"var m = new Map(); m.set("a", 1); function read(map, k) { return map.get(k); } read(m, "a");"#
        ),
        1
    );
    assert_eq!(
        run(r#"var m = new Map(); var o = {m: m}; o.m.set("a", 1); m.size;"#),
        1
    );
    assert_eq!(
        run(r#"var ms = [new Map()]; ms[0].set("a", 1); ms[0].get("a");"#),
        1
    );
    assert_eq!(
        run(
            r#"var outer = new Map(); outer.set("in", new Map()); outer.get("in").set("x", 5); outer.get("in").get("x");"#
        ),
        5
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", 1); var n = m; n.set("b", 2); m.size;"#),
        2
    );
    assert_eq!(run(r#"var m = new Map(); m === m ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var m = new Map(); var s = m.size; m.set("a", 1); s;"#),
        0
    );
    assert_eq!(
        run(r#"var m = new Map(); m.set("a", {}); typeof m.get("a") === "object" ? 1 : 0;"#),
        1
    );
}

#[test]
fn this_rebinds_to_the_call_site_receiver() {
    assert_eq!(
        run(
            "var o = {v: 1, get: function () { return this.v; }}; var p = {v: 2, get: o.get}; p.get();"
        ),
        2
    );
    assert_eq!(
        run("var o = {x: 2, f: function () { return this.x; }}; ({x: 5, f: o.f}).f();"),
        5
    );
    assert_eq!(
        run(
            "var o = {x: 1, a: function () { return this.b(); }, b: function () { return this.x + 1; }}; o.a();"
        ),
        2
    );
    assert_eq!(
        run(
            "var o = {x: 3, f: function () { return this.x; }}; function run1(x) { return x.f(); } run1(o);"
        ),
        3
    );
    assert_eq!(
        run("var o = {inner: {x: 7, f: function () { return this.x; }}}; o.inner.f();"),
        7
    );
    assert_eq!(
        run("function f() { return {x: 3, get: function () { return this.x; }}; } f().get();"),
        3
    );
    assert_eq!(
        run("var o = {f: function () { return this; }}; o.f() === o ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var o = {x: 9}; o.get = function () { return this.x; }; o.get();"),
        9
    );
}

#[test]
fn this_mutates_and_chains_on_the_receiver() {
    assert_eq!(
        run(
            "var o = {n: 1, inc: function () { this.n = this.n + 1; return this.n; }}; o.inc(); o.inc();"
        ),
        3
    );
    assert_eq!(
        run(
            "var o = {n: 0, add: function (x) { this.n = this.n + x; return this; }}; o.add(1).add(2).n;"
        ),
        3
    );
    assert_eq!(
        run(
            "var o = {x: 1, f: function () { return this.x; }}; var c = 0; while (c < 2) { o.f(); c = c + 1; } o.x;"
        ),
        1
    );
    assert_eq!(
        run("var a = [1, 2, 3]; a.get = function () { return this.length; }; a.get();"),
        3
    );
    assert_eq!(
        run("var o = {x: 5, f: function () { return this.x + this.x; }}; o.f();"),
        10
    );
    assert_eq!(
        run(r#"var o = {x: 4}; o["f"] = function () { return this.x; }; o.f();"#),
        4
    );
}

#[test]
fn this_in_computed_and_optional_member_calls() {
    assert_eq!(
        run(r#"var o = {x: 6, f: function () { return this.x; }}; var k = "f"; o[k]();"#),
        6
    );
    assert_eq!(
        run(r#"var o = {x: 6, f: function () { return this.x; }}; var k = "f"; o?.[k]();"#),
        6
    );
    assert_eq!(
        run("var o = {x: 6, f: function () { return this.x; }}; o?.f();"),
        6
    );
    assert_eq!(run("var o = null; o?.f() === undefined ? 1 : 0;"), 1);

    assert_eq!(
        run(r#"var o = {d: {v: 3, f: function () { return this.v; }}}; var k = "d"; o[k].f();"#),
        3
    );
}

#[test]
fn this_is_undefined_for_plain_and_detached_calls() {
    assert_eq!(
        run("function f() { return this === undefined ? 1 : 0; } f();"),
        1
    );
    assert_eq!(
        run(
            "var o = {x: 7, f: function () { return this.x; }}; var g = o.f; g() === undefined ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run(
            "var o = {f: function () { return typeof this; }}; var g = o.f; g() === \"undefined\" ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run(
            "var o = {f: function () { return this === o ? 1 : 0; }}; var g = function () { return o.f(); }; g();"
        ),
        1
    );
    assert_eq!(run("var g = () => this; g() === undefined ? 1 : 0;"), 1);
    assert_eq!(
        run("var t = 0; [1].forEach(function () { t = this === undefined ? 1 : 0; }); t;"),
        1
    );
    assert_eq!(
        run(
            r#"var t = 0; var m = new Map(); m.set("a", 1); m.forEach(function () { t = this === undefined ? 1 : 0; }); t;"#
        ),
        1
    );
    assert_eq!(
        run("var o = {f: function () { return this; }}; var fs = [o.f]; fs[0]() === fs ? 1 : 0;"),
        1
    );
}

#[test]
fn this_in_nested_ordinary_functions_and_arrows() {
    assert_eq!(
        run(
            "var o = {x: 1, f: function () { function inner() { return this; } return inner() === undefined ? 1 : 0; }}; o.f();"
        ),
        1
    );
    assert_eq!(
        run(
            "var o = {x: 1, f: function () { var g = function () { return this === undefined ? 1 : 0; }; return g(); }}; o.f();"
        ),
        1
    );
    assert_eq!(
        run("var o = {x: 4, f: function () { return (() => this.x)(); }}; o.f();"),
        4
    );
    assert_eq!(
        run("var o = {x: 4, f: function () { var g = () => () => this.x; return g()(); }}; o.f();"),
        4
    );
    assert_eq!(
        run("var o = {x: 3, f: function () { return () => this.x; }}; var g = o.f(); g();"),
        3
    );
    assert_eq!(
        run(
            "var o = {x: 1, f: function () { return typeof this.x; }}; o.f() === \"number\" ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run("var o = {f: function () { return typeof this; }}; o.f() === \"object\" ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var o = {x: 2, f: function () { return [1, 2].map(() => this.x).length; }}; o.f();"),
        2
    );
}

#[test]
fn typeof_covers_every_value_kind() {
    assert_eq!(run(r#"typeof 1 === "number" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof -1 === "number" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof NaN === "number" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof (0 / 0) === "number" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof "s" === "string" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof true === "boolean" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof (1 === 1) === "boolean" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof undefined === "undefined" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof null === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof {} === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof [] === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof new Map() === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof function () {} === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof (() => 1) === "function" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var o = {f: function () {}}; typeof o.f === "function" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"typeof [].push === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof new Map().get === "function" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var a = [1, "s"]; typeof a[1] === "string" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"typeof [1, 2] === typeof {} ? 1 : 0;"#), 1);
}

#[test]
fn typeof_builtin_globals_and_undeclared_names() {
    assert_eq!(run(r#"typeof Math === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Math.PI === "number" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof console === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Number === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof String === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Boolean === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Array === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Map === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Object === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof Date === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof isNaN === "function" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof notDefined === "undefined" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"typeof (alsoNotDefined) === "undefined" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"typeof typeof notDefined === "string" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var o = {}; typeof o.nope === "undefined" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"function f(a) { return typeof a; } f() === "undefined" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"var x; typeof x === "undefined" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"function f() {} typeof f() === "undefined" ? 1 : 0;"#),
        1
    );
}

#[test]
fn typeof_composes_with_operators_and_control_flow() {
    assert_eq!(run(r#"(typeof 1) + 2 === "number2" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"typeof typeof 1 === "string" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"var t = typeof 1; t === "number" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var o = {t: typeof 1}; o.t === "number" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var t = 0; if (typeof 1 === "number") { t = 1; } t;"#),
        1
    );
    assert_eq!(
        run(r#"var r = 0; switch (typeof 1) { case "number": r = 1; break; default: r = 2; } r;"#),
        1
    );
    assert_eq!(
        run(r#"function f(a) { return typeof a; } f(1) === "number" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"function f(a) { return typeof a; } f("s") === "string" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"function f(a) { return typeof a; } f({}) === "object" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"function f(a) { return typeof a; } f(function () {}) === "function" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var s = "x"; typeof s === "string" && typeof s.length === "number" ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"typeof [1, 2].length === "number" ? 1 : 0;"#), 1);
}

#[test]
fn string_from_char_code_and_code_point() {
    assert_eq!(run(r#"String.fromCharCode(72, 105) === "Hi" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"String.fromCharCode() === "" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"String.fromCharCode(65).charCodeAt(0) === 65 ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"String.fromCharCode(0x1F600).charCodeAt(0) === 0xF600 ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"String.fromCharCode("65") === "A" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"String.fromCodePoint(65, 66) === "AB" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"String.fromCodePoint().toString() === "" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"String.fromCodePoint(0x1F600).length === 2 ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"String.fromCodePoint(0x1F600).codePointAt(0) === 0x1F600 ? 1 : 0;"#),
        1
    );
    // A lone surrogate is a legal code point; an out-of-range or non-integral
    // one is skipped instead of raising `RangeError`.
    assert_eq!(
        run(r#"String.fromCodePoint(0xD800).length === 1 ? 1 : 0;"#),
        1
    );
    assert_eq!(run(r#"String.fromCodePoint(0x110000) === "" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"String.fromCodePoint(1.5) === "" ? 1 : 0;"#), 1);
    assert_eq!(
        run(r#"var f = String.fromCharCode; f(65) === "A" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var f = String.fromCodePoint; f(65) === "A" ? 1 : 0;"#),
        1
    );
}

#[test]
fn math_namespace_object() {
    assert_eq!(run(r#"typeof Math === "object" ? 1 : 0;"#), 1);
    assert_eq!(run(r#"var m = Math; m.floor(2.7) === 2 ? 1 : 0;"#), 1);
    assert_eq!(run(r#"var m = Math; m["abs"](-3) === 3 ? 1 : 0;"#), 1);
    assert_eq!(run(r#"var f = Math.max; f(1, 2) === 2 ? 1 : 0;"#), 1);
    assert_eq!(run(r#"var r = Math.random; r() >= 0 ? 1 : 0;"#), 1);
    assert_eq!(run(r#"Math.PI > 3.14 && Math.PI < 3.15 ? 1 : 0;"#), 1);
    assert_eq!(run(r#"var m = Math; m.E > 2.7 ? 1 : 0;"#), 1);
    assert_eq!(run("Object.keys(Math).length;"), 44);
    // The sign of zero survives the object path, as it does the inline path.
    assert_eq!(
        run(r#"var m = Math; 1 / m.round(-0.4) === -Infinity ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = Math; 1 / m.min(-0, 0) === -Infinity ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(r#"var m = Math; Number.isNaN(m.max(1, NaN)) ? 1 : 0;"#),
        1
    );
}

#[test]
fn math_namespace_matches_inline_calls() {
    for call in [
        "abs(-3)",
        "ceil(1.2)",
        "floor(-1.2)",
        "round(2.5)",
        "round(-0.4)",
        "trunc(-1.7)",
        "sqrt(16)",
        "cbrt(27)",
        "exp(1)",
        "log(1)",
        "log10(100)",
        "log2(8)",
        "sin(0)",
        "cos(0)",
        "atan2(1, 1)",
        "pow(2, 8)",
        "hypot(3, 4)",
        "sign(-3)",
        "clz32(1)",
        "imul(3, 4)",
        "fround(1.337)",
        "f16round(1.1)",
        "min(3, 1)",
        "max(3, 1)",
    ] {
        // `f64::cbrt` and friends may differ from the libm call the inline path
        // emits by one unit in the last place, so the two paths are compared
        // with a tolerance rather than bit for bit.
        let js = format!("var m = Math; Math.abs(m.{call} - Math.{call}) < 1e-9 ? 1 : 0;");
        assert_eq!(run(&js), 1, "{call}");
    }
}

#[test]
fn date_constructor_and_getters() {
    assert_eq!(run("new Date(0).getTime() === 0 ? 1 : 0;"), 1);
    assert_eq!(run("new Date(86400000).getUTCDate() === 2 ? 1 : 0;"), 1);
    assert_eq!(
        run(
            "var d = new Date(1500); d.getUTCSeconds() === 1 && d.getUTCMilliseconds() === 500 ? 1 : 0;"
        ),
        1
    );
    assert_eq!(run("new Date(0).getUTCDay() === 4 ? 1 : 0;"), 1);
    assert_eq!(run("new Date(2020, 0, 2).getDay() === 4 ? 1 : 0;"), 1);
    assert_eq!(run("Date.UTC(2020, 0, 1) === 1577836800000 ? 1 : 0;"), 1);
    assert_eq!(run("Date.UTC(2020, 0) === 1577836800000 ? 1 : 0;"), 1);
    // Year normalisation, month overflow and the 1900 offset for two digits.
    assert_eq!(
        run("new Date(2020, 13, 1).getFullYear() === 2021 ? 1 : 0;"),
        1
    );
    assert_eq!(run("new Date(99, 0, 1).getFullYear() === 1999 ? 1 : 0;"), 1);
    assert_eq!(
        run("new Date(2020, 5, 15, 12, 30).getHours() === 12 ? 1 : 0;"),
        1
    );
    // Local time is the system's: the offset the engine reports must reconcile
    // the local and UTC fields of the same instant.
    assert_eq!(
        run(
            "var d = new Date(0); d.getHours() === (24 + d.getUTCHours() - d.getTimezoneOffset() / 60) % 24 ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run("typeof new Date(0).getTimezoneOffset() === \"number\" ? 1 : 0;"),
        1
    );
    // An invalid time value stays invalid: every getter is `NaN`.
    assert_eq!(
        run("new Date(NaN).getTime() !== new Date(NaN).getTime() ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("new Date(\"nope\").getTime() !== new Date(\"nope\").getTime() ? 1 : 0;"),
        1
    );
    assert_eq!(run("Date.UTC(1e20) !== Date.UTC(1e20) ? 1 : 0;"), 1);
    // `Math.abs(Date.now() - new Date().getTime()) < 5000 ? 1 : 0;`
    assert_eq!(
        run("Math.abs(Date.now() - new Date().getTime()) < 5000 ? 1 : 0;"),
        1
    );
    assert_eq!(run("typeof Date.now() === \"number\" ? 1 : 0;"), 1);
}

#[test]
fn date_parse_and_validation() {
    assert_eq!(
        run("Date.parse(\"2020-01-01T00:00:00Z\") === 1577836800000 ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("Date.parse(\"2020-01-01\") === 1577836800000 ? 1 : 0;"),
        1
    );
    assert_eq!(run("Number.isNaN(Date.parse(\"nope\")) ? 1 : 0;"), 1);
    assert_eq!(
        run("new Date(\"2020-01-01T00:00:00Z\").getTime() === 1577836800000 ? 1 : 0;"),
        1
    );
    assert_eq!(run("Number.isNaN(Date.parse(\"\")) ? 1 : 0;"), 1);
}

#[test]
fn date_prototype_methods() {
    assert_eq!(run("typeof Date.prototype === \"object\" ? 1 : 0;"), 1);
    assert_eq!(run("Date.prototype.getTime ? 1 : 0;"), 1);
    assert_eq!(run("Object.keys(new Date(0)).length === 0 ? 1 : 0;"), 1);
    assert_eq!(
        run("var d = new Date(0); d.setTime(1000); d.getTime() === 1000 ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var d = new Date(0); d.setTime(\"x\"); d.getTime() !== d.getTime() ? 1 : 0;"),
        1
    );
    assert_eq!(run("var f = new Date(0).getTime; f() === 0 ? 1 : 0;"), 1);
    assert_eq!(run("var d = new Date(0); d.valueOf() === 0 ? 1 : 0;"), 1);
    assert_eq!(
        run("new Date(0).toISOString() === \"1970-01-01T00:00:00.000Z\" ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("new Date(0).toJSON() === \"1970-01-01T00:00:00.000Z\" ? 1 : 0;"),
        1
    );
    assert_eq!(run("new Date(NaN).toJSON() === null ? 1 : 0;"), 1);
    // Degrades instead of raising `RangeError`; see the TODO in `jit::dates`.
    assert_eq!(
        run("new Date(NaN).toISOString() === \"Invalid Date\" ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("new Date(NaN).toString() === \"Invalid Date\" ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("new Date(0).toUTCString() === \"Thu, 01 Jan 1970 00:00:00 GMT\" ? 1 : 0;"),
        1
    );
    assert_eq!(run("new Date(0).toDateString().length > 4 ? 1 : 0;"), 1);
    assert_eq!(run("new Date(0).toTimeString().length > 4 ? 1 : 0;"), 1);
    assert_eq!(
        run("typeof new Date(0).toLocaleString() === \"string\" ? 1 : 0;"),
        1
    );
    assert_eq!(run("typeof Date() === \"string\" ? 1 : 0;"), 1);
    assert_eq!(run("String(new Date(0)).length > 10 ? 1 : 0;"), 1);
    assert_eq!(
        run("var d = new Date(0); d.getTime = 1; d.getTime === 1 ? 1 : 0;"),
        1
    );
}

#[test]
fn unknown_namespace_members_are_compile_errors() {
    assert!(Engine::new().compile_jit("Math.is(1, 1);").is_err());
    assert!(Engine::new().compile_jit("Math.nope;").is_err());
    assert!(Engine::new().compile_jit("String.nope;").is_err());
    assert!(Engine::new().compile_jit("Date.nope();").is_err());
    assert!(Engine::new().compile_jit("new Number(1);").is_err());
}

#[test]
fn for_in_visits_enumerable_keys() {
    assert_eq!(
        run("var o = {a: 1, b: 2}; var s = 0; for (var k in o) { s = s + o[k]; } s;"),
        3
    );
    assert_eq!(
        run("var s = ''; for (var k in {a: 1, b: 2}) { s = s + k; } s === 'ab' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("var a = [10, 20, 30]; var s = 0; for (var k in a) { s = s + a[k]; } s;"),
        60
    );
    assert_eq!(
        run("var s = ''; for (var k in [7, 8]) { s = s + k; } s === '01' ? 1 : 0;"),
        1
    );
    // Inherited properties are visited after the own ones.
    assert_eq!(
        run(
            "function P() {} P.prototype.x = 1; var o = new P(); o.y = 2; var s = ''; for (var k in o) { s = s + k; } s === 'yx' ? 1 : 0;"
        ),
        1
    );
    // A shadowed name appears once.
    assert_eq!(
        run(
            "function P() {} P.prototype.x = 1; var o = new P(); o.x = 2; var n = 0; for (var k in o) { n = n + 1; } n;"
        ),
        1
    );
    assert_eq!(run("var n = 0; for (var k in null) { n = n + 1; } n;"), 0);
    assert_eq!(run("var n = 0; for (var k in {}) { n = n + 1; } n;"), 0);
    // A `var` head is hoisted out of the loop.
    assert_eq!(
        run("var s = ''; for (var k in {a: 1}) { } k === 'a' ? 1 : 0;"),
        1
    );
    // A lexical head does not leak.
    assert!(
        sealion_engine::Engine::new()
            .compile_jit("for (let k in {a: 1}) { } k;")
            .is_err()
    );
    // The key list is a snapshot: growing the object does not extend the loop.
    assert_eq!(
        run(
            "var o = {a: 1}; var n = 0; for (var k in o) { o.b = 2; n = n + 1; if (n > 4) { break; } } n;"
        ),
        1
    );
    assert_eq!(
        run(
            "var o = {a: 1, b: 2}; var s = 0; for (var k in o) { if (k === 'a') { continue; } s = s + o[k]; } s;"
        ),
        2
    );
}

#[test]
fn for_of_iterates_arrays_strings_and_maps() {
    assert_eq!(
        run("var a = [1, 2, 3]; var s = 0; for (var v of a) { s = s + v; } s;"),
        6
    );
    assert_eq!(
        run("var s = 0; for (const v of [1, 2, 3]) { s = s + v; if (v === 2) { break; } } s;"),
        3
    );
    assert_eq!(
        run("var s = 0; for (let v of [1, 2, 3]) { if (v === 2) { continue; } s = s + v; } s;"),
        4
    );
    assert_eq!(
        run(r#"var s = ""; for (const c of "abc") { s = s + c; } s === "abc" ? 1 : 0;"#),
        1
    );
    // Strings iterate code points, not UTF-16 code units.
    assert_eq!(
        run(r#"var n = 0; for (const c of "a\u{1F600}b") { n = n + 1; } n;"#),
        3
    );
    assert_eq!(
        run(r#"var s = ""; for (const c of "\u{1F600}") { s = s + c.length; } s === "2" ? 1 : 0;"#),
        1
    );
    assert_eq!(
        run(
            "var m = new Map(); m.set('a', 1); m.set('b', 2); var s = 0; for (const e of m) { s = s + e[1]; } s;"
        ),
        3
    );
    assert_eq!(
        run(
            "var m = new Map(); m.set('a', 1); var k = ''; for (const e of m) { k = k + e[0]; } k === 'a' ? 1 : 0;"
        ),
        1
    );
    // Anything else contributes no iterations instead of throwing.
    assert_eq!(run("var n = 0; for (const v of 5) { n = n + 1; } n;"), 0);
    assert_eq!(run("var n = 0; for (const v of {}) { n = n + 1; } n;"), 0);
    // An array-like object is iterated by index.
    assert_eq!(
        run(
            "var o = {length: 2, 0: 'a', 1: 'b'}; var s = ''; for (const v of o) { s = s + v; } s === 'ab' ? 1 : 0;"
        ),
        1
    );
    // The length is re-read each step.
    assert_eq!(
        run(
            "var a = [1]; var n = 0; for (const v of a) { a.push(2); n = n + 1; if (n > 5) { break; } } n;"
        ),
        6
    );
    assert_eq!(run("var a = [1, 2]; var s = 0; for (s of a) { } s;"), 2);
    assert_eq!(
        run("var a = [1, 2]; var o = {}; for (o.v of a) { } o.v;"),
        2
    );
    assert_eq!(
        run(
            "var n = 0; outer: for (const v of [1, 2, 3]) { for (const w of [1, 2]) { if (w === 2) { continue outer; } } n = n + 1; } n;"
        ),
        0
    );
    assert_eq!(
        run(
            "var s = 0; outer: for (const v of [1, 2, 3]) { if (v === 2) { break outer; } s = s + v; } s;"
        ),
        1
    );
    assert!(
        sealion_engine::Engine::new()
            .compile_jit("for (const v of [1]) { } v;")
            .is_err()
    );
    assert_eq!(
        run("var s = 0; for (const [a, b] of [[1, 2], [3, 4]]) { s = s + a + b; } s;"),
        10
    );
}

#[test]
fn for_of_binds_a_fresh_environment_per_iteration() {
    assert_eq!(
        run(
            "var a = [1, 2]; var b = []; for (let v of a) { b.push(function () { return v; }); } b[0]() + b[1]();"
        ),
        3
    );
    assert_eq!(
        run("var b = []; for (const v of [1, 2]) { b.push(function () { return v; }); } b[1]();"),
        2
    );
    // A `var` head shares one binding, so every closure sees the last value.
    assert_eq!(
        run("var b = []; for (var v of [1, 2]) { b.push(function () { return v; }); } b[0]();"),
        2
    );
}

#[test]
fn classes_create_instances_with_methods() {
    assert_eq!(run("class C { } new C() instanceof C ? 1 : 0;"), 1);
    assert_eq!(run("class C { } typeof C === 'function' ? 1 : 0;"), 1);
    assert_eq!(run("class C { } typeof new C() === 'object' ? 1 : 0;"), 1);
    assert_eq!(
        run("class C { constructor(x) { this.x = x; } get() { return this.x; } } new C(7).get();"),
        7
    );
    assert_eq!(run("class C { m() { return 1; } } new C().m();"), 1);
    assert_eq!(run("class C { static s() { return 2; } } C.s();"), 2);
    assert_eq!(
        run("class C { m() { return this.n; } } var c = new C(); c.n = 3; c.m();"),
        3
    );
    assert_eq!(
        run(
            "class C { constructor() { this.a = 1; } m() { return 2; } } var c = new C(); c.a + c.m();"
        ),
        3
    );
    assert_eq!(run("class C { } new C().constructor === C ? 1 : 0;"), 1);
    assert_eq!(run("var C = class { m() { return 3; } }; new C().m();"), 3);
    assert_eq!(
        run("var C = class Named { m() { return Named; } }; new C().m() === C ? 1 : 0;"),
        1
    );
    // A constructor that returns an object of its own replaces the receiver.
    assert_eq!(
        run("class C { constructor() { return {x: 9}; } } new C().x;"),
        9
    );
    assert_eq!(
        run("class C { constructor() { this.x = 1; } } new C().x;"),
        1
    );
    // Methods are ordinary functions: they can be detached and passed around.
    assert_eq!(
        run("class C { m() { return 1; } } var c = new C(); var f = c.m; f();"),
        1
    );
    assert_eq!(
        run("class C { m() { return 2; } } var c = new C(); [1].map(c.m.bind(c))[0];"),
        2
    );
    // Private members are the remaining class shape the object model cannot
    // express.
    for source in ["class C { #x() { } }", "class C { #x = 1; }"] {
        assert!(
            sealion_engine::Engine::new().compile_jit(source).is_err(),
            "{source}"
        );
    }
    // A class name is a constant.
    assert!(
        sealion_engine::Engine::new()
            .compile_jit("class C { } C = 1;")
            .is_err()
    );
}

#[test]
fn class_inheritance_and_super() {
    assert_eq!(
        run(
            "class A { hello() { return 'a'; } } class B extends A { } new B().hello() === 'a' ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run(
            "class A { } class B extends A { } var b = new B(); (b instanceof B && b instanceof A) ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run(
            "class A { constructor(x) { this.x = x; } } class B extends A { constructor() { super(5); } } new B().x;"
        ),
        5
    );
    assert_eq!(
        run("class A { constructor(x) { this.x = x; } } class B extends A { } new B(5).x;"),
        5
    );
    assert_eq!(
        run(
            "class A { m() { return 1; } } class B extends A { m() { return super.m() + 1; } } new B().m();"
        ),
        2
    );
    assert_eq!(
        run(
            "class A { m() { return this.x; } } class B extends A { constructor() { super(); this.x = 4; } m() { return super.m() + 1; } } new B().m();"
        ),
        5
    );
    // Static members are inherited through the constructor's prototype chain.
    assert_eq!(
        run("class A { static t() { return 1; } } class B extends A { } B.t();"),
        1
    );
    assert_eq!(
        run(
            "class A { static t() { return 1; } } class B extends A { } (new B() instanceof A) ? 1 : 0;"
        ),
        1
    );
    assert_eq!(
        run("class A { } class B extends A { } Object.getPrototypeOf(B) === A ? 1 : 0;"),
        1
    );
    assert_eq!(
        run(
            "class A { } class B extends A { } Object.getPrototypeOf(B.prototype) === A.prototype ? 1 : 0;"
        ),
        1
    );
    // `super.m()` in an arrow inside a method keeps the method's receiver.
    assert_eq!(
        run(
            "class A { m() { return 1; } } class B extends A { m() { var f = () => super.m() + 1; return f(); } } new B().m();"
        ),
        2
    );
    // `super.x` reads the parent prototype, not the receiver.
    assert_eq!(
        run(
            "class A { m() { return 1; } } class B extends A { m() { return 0; } n() { return super.m(); } } new B().n();"
        ),
        1
    );
    // Assigning through `super` writes on the receiver.
    assert_eq!(
        run(
            "class A { } class B extends A { set(v) { super.x = v; return this.x; } } new B().set(3);"
        ),
        3
    );
    // `super` outside a class is rejected, and so is a non-class parent.
    assert!(
        sealion_engine::Engine::new()
            .compile_jit("class C { m() { return super.x; } } var o = {}; o.m = new C().m;")
            .is_ok()
    );
    assert!(
        sealion_engine::Engine::new()
            .compile_jit("function f() { return super.x; } f();")
            .is_err()
    );
}

#[test]
fn new_constructs_user_functions() {
    assert_eq!(run("function F(x) { this.x = x; } new F(3).x;"), 3);
    assert_eq!(
        run("function F(x) { this.x = x; } new F(3) instanceof F ? 1 : 0;"),
        1
    );
    assert_eq!(run("function F() { } new F() instanceof F ? 1 : 0;"), 1);
    assert_eq!(
        run("function F() { } F.prototype.m = function () { return 1; }; new F().m();"),
        1
    );
    assert_eq!(run("function F() { return {y: 2}; } new F().y;"), 2);
    assert_eq!(run("function F() { this.x = 1; return 7; } new F().x;"), 1);
    assert_eq!(
        run("function F() { this.x = 1; } function G() { } (new F() instanceof G) ? 1 : 2;"),
        2
    );
    // A plain call still has no receiver, and `new` on a non-function value
    // yields an empty object instead of crashing.
    assert_eq!(
        run("function F() { return this === undefined ? 1 : 0; } new F();"),
        0
    );
    assert_eq!(run("var o = new (5)(); typeof o === 'object' ? 1 : 0;"), 1);
    // Constructors chain through the prototype they were given.
    assert_eq!(
        run(
            "function A() { this.a = 1; } function B() { A.call(this); this.b = 2; } B.prototype = Object.create(A.prototype); new B().a;"
        ),
        1
    );
    assert_eq!(
        run("function F() { } var f = new F(); f.constructor === F ? 1 : 0;"),
        1
    );
    // An arrow function has no prototype, so `new` falls back to an empty object.
    assert_eq!(run("var f = () => 1; new f() instanceof f ? 1 : 2;"), 2);
}

#[test]
fn function_call_apply_and_bind() {
    assert_eq!(
        run("function f(a, b) { return this.x + a + b; } var o = {x: 1}; f.call(o, 2, 3);"),
        6
    );
    assert_eq!(
        run("function f(a, b) { return this.x + a + b; } var o = {x: 1}; f.apply(o, [2, 3]);"),
        6
    );
    assert_eq!(
        run("function f(a) { return this.x + a; } var o = {x: 1}; var g = f.bind(o, 5); g();"),
        6
    );
    assert_eq!(
        run(
            "function f(a, b) { return this.x + a + b; } var o = {x: 1}; var g = f.bind(o, 2); g(3);"
        ),
        6
    );
    assert_eq!(
        run("function f() { return this === undefined ? 1 : 0; } f.call(undefined);"),
        1
    );
    // Sloppy-mode `this` boxing is not implemented: the receiver is passed
    // through unchanged.
    assert_eq!(
        run("function f() { return this === null ? 1 : 0; } f.call(null);"),
        1
    );
    // The bound function ignores a later receiver.
    assert_eq!(
        run(
            "function f() { return this.x; } var o = {x: 1}; var p = {x: 2}; var g = f.bind(o); g.call(p);"
        ),
        1
    );
    assert_eq!(
        run("function f() { return 1; } var g = f.bind(null); typeof g === 'function' ? 1 : 0;"),
        1
    );
    assert_eq!(
        run("function f(a) { return a; } var g = f.bind(null, 4); g();"),
        4
    );
    // Methods are bound to the receiver they are read from.
    assert_eq!(
        run("var o = {n: 1, f: function () { return this.n; }}; o.f.call(o);"),
        1
    );
    // A native array method is a function value too, so it can be rebound.
    assert_eq!(run("var a = [1]; var f = a.push; f.call(a, 9); a[1];"), 9);
    assert_eq!(
        run("var a = [1, 2]; var f = a.join; f.apply(a, ['-']) === '1-2' ? 1 : 0;"),
        1
    );
}

#[test]
fn numeric_element_access_matches_the_string_key() {
    // `a[i]` and `a["i"]` name the same element, and only canonical indices are
    // elements: a fraction, a negative number and `2**32 - 1` are properties.
    assert_eq!(run("var a = [1, 2, 3]; a[1];"), 2);
    assert_eq!(run("var a = [1, 2, 3]; a['1'];"), 2);
    assert_eq!(run("var a = [1]; a[0] = 7; a[0];"), 7);
    assert_eq!(run("var a = [1]; a[4] = 5; a.length;"), 5);
    assert_eq!(run("var a = [1, 2, 3]; a[1.5] === undefined ? 1 : 0;"), 1);
    assert_eq!(run("var a = [1, 2, 3]; a[-1] === undefined ? 1 : 0;"), 1);
    assert_eq!(
        run("var a = [1, 2, 3]; a[4294967295] === undefined ? 1 : 0;"),
        1
    );
    // A numeric key on an object that is not an array is still a named property.
    assert_eq!(run("var o = {}; o[1] = 4; o['1'];"), 4);
    // Reading past the end falls back to the prototype chain.
    assert_eq!(run("var a = []; a[0] === undefined ? 1 : 0;"), 1);
}

#[test]
fn string_length_reads_the_cached_length() {
    assert_eq!(run("'abcdefgh'.length;"), 8);
    assert_eq!(run("''.length;"), 0);
    assert_eq!(run("var s = 'ab'; s = s + s + s; s.length;"), 6);
    assert_eq!(
        run("var s = ''; for (var i = 0; i < 100; i = i + 1) { s = s + 'ab'; } s.length;"),
        200
    );
    assert_eq!(
        run("var s = ''; for (var i = 0; i < 100; i = i + 1) { s = s + 'ab'; } s.charCodeAt(199);"),
        98
    );
    // A named read of `length` on a non-string is still an ordinary property.
    assert_eq!(run("var o = {length: 3}; o.length;"), 3);
}

#[test]
fn long_concatenation_keeps_its_units_in_order() {
    // A rope flattens left to right, so the result must read back exactly as the
    // pieces were appended, including when the parts are not Latin1.
    assert_eq!(
        run("var s = ''; for (var i = 0; i < 50; i = i + 1) { s = s + i; } s.length;"),
        90
    );
    assert_eq!(
        run("var s = ''; for (var i = 0; i < 50; i = i + 1) { s = s + i; } s.indexOf('123') ;"),
        1
    );
    assert_eq!(
        run(
            "var s = '\u{4e16}'; for (var i = 0; i < 40; i = i + 1) { s = s + '\u{754c}'; } s.length;"
        ),
        41
    );
    assert_eq!(
        run("var s = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'; s = s + s; s.length;"),
        76
    );
}

#[test]
fn object_literals_keep_insertion_order_and_duplicate_keys() {
    assert_eq!(run("var o = {a: 1, b: 2, c: 3}; o.a + o.b + o.c;"), 6);
    assert_eq!(
        run("var o = {b: 1, a: 2}; Object.keys(o).join('') === 'ba' ? 1 : 0;"),
        1
    );
    // A repeated name shares one slot, holding the last value.
    assert_eq!(run("var o = {a: 1, a: 2}; o.a;"), 2);
    assert_eq!(run("var o = {a: 1, a: 2}; Object.keys(o).length;"), 1);
    // The literal still inherits from `Object.prototype`.
    assert_eq!(run("var o = {a: 1}; o.hasOwnProperty('a') ? 1 : 0;"), 1);
    // Two literals with the same names share a shape, so a site that alternates
    // between them keeps its fast path.
    assert_eq!(
        run(
            "function f(n) { var acc = 0; for (var i = 0; i < n; i = i + 1) { acc = acc + {a: i, b: 1}.a; } return acc; } f(100);"
        ),
        4950
    );
}

#[test]
fn remainder_keeps_javascript_semantics() {
    assert_eq!(run("7 % 3;"), 1);
    assert_eq!(run("-7 % 3;"), -1);
    assert_eq!(run("7 % -3;"), 1);
    assert_eq!(run("7.5 % 2;"), 1);
    assert_eq!(run("0 % 5;"), 0);
    // The result keeps the sign of the dividend, including the zero case.
    assert_eq!(run("1 / (-0 % 5) < 0 ? 1 : 0;"), 1);
    assert_eq!(run("1 / (-4 % 2) < 0 ? 1 : 0;"), 1);
    assert_eq!(run("1 / (4 % 2) < 0 ? 0 : 1;"), 1);
    // A non-integral divisor and an out-of-range dividend fall back to `fmod`.
    assert_eq!(run("7 % 2.5;"), 2);
    assert_eq!(run("(2147483648 % 3) === 2 ? 1 : 0;"), 1);
    assert_eq!(run("(NaN % 2) !== (NaN % 2) ? 1 : 0;"), 1);
    assert_eq!(run("(Infinity % 2) !== (Infinity % 2) ? 1 : 0;"), 1);
    assert_eq!(
        run(
            "var x = 2463534242; var acc = 0; for (var i = 0; i < 100; i = i + 1) { acc = (acc + x) % 65536; } acc;"
        ),
        61256
    );
}

#[test]
fn bitwise_operators_convert_their_operands() {
    assert_eq!(run("(13 << 2);"), 52);
    assert_eq!(run("(1 << 31) === -2147483648 ? 1 : 0;"), 1);
    assert_eq!(run("(-1 >>> 0) === 4294967295 ? 1 : 0;"), 1);
    assert_eq!(run("(5 & 3) + (5 | 3) + (5 ^ 3);"), 1 + 7 + 6);
    // A shift count is taken modulo 32, including from a literal.
    assert_eq!(run("(1 << 33);"), 2);
    assert_eq!(run("(1 << -1);"), -2147483648);
    // Bitwise not and compound forms.
    assert_eq!(run("~5;"), -6);
    assert_eq!(run("var x = 6; x &= 3; x;"), 2);
    assert_eq!(run("var x = 6; x |= 1; x;"), 7);
    assert_eq!(run("var x = 6; x ^= 3; x;"), 5);
    assert_eq!(run("var x = 1; x <<= 4; x;"), 16);
    // Out-of-range and fractional operands keep `ToInt32` semantics.
    assert_eq!(run("(4294967297 | 0);"), 1);
    assert_eq!(run("(1.9 | 0);"), 1);
    assert_eq!(run("(NaN | 0);"), 0);
    assert_eq!(run("(Infinity | 0);"), 0);
}

#[test]
fn spread_passes_array_elements_as_arguments() {
    assert_eq!(
        run("function f(a, b, c) { return a + b + c; } f(...[1, 2, 3]);"),
        6
    );
    assert_eq!(run("function f(a, b) { return a + b; } f(1, ...[2]);"), 3);
    assert_eq!(
        run("function f(a, b) { return a + b; } f(...[1], ...[2], 3);"),
        3
    );
    assert_eq!(
        run("function f(a, b) { return a + b; } f(...[], ...[4, 5]);"),
        9
    );
    // A spread argument reads as many elements as the array holds.
    assert_eq!(
        run("function f(a, b, c) { return c === undefined ? a + b : a + b + c; } f(...[1, 2]);"),
        3
    );
    // Order of evaluation is the source order of the arguments.
    assert_eq!(
        run(
            "var log = ''; function t(x) { log = log + x; return x; } function f() {} f(t(1), ...[t(2), t(3)], t(4)); log === '1234' ? 1 : 0;"
        ),
        1
    );
    // A receiver survives a spread call.
    assert_eq!(
        run("var o = {n: 2, add(a, b) { return this.n + a + b; }}; o.add(...[3, 4]);"),
        9
    );
}

#[test]
fn array_literals_spread_and_keep_holes() {
    assert_eq!(
        run("var a = [1, 2]; var b = [...a, 3]; b.join('-') === '1-2-3' ? 1 : 0;"),
        1
    );
    assert_eq!(run("var a = [1]; [...a, ...a, 2].length;"), 3);
    assert_eq!(run("var [, b] = [1, 2]; b;"), 2);
    assert_eq!(run("[1, , 3][1] === undefined ? 1 : 0;"), 1);
    assert_eq!(run("[...[], 1].length;"), 1);
}

#[test]
fn rest_parameters_collect_the_trailing_arguments() {
    assert_eq!(run("function f(...r) { return r.length; } f(1, 2, 3);"), 3);
    assert_eq!(
        run("function f(a, ...r) { return a + r.length; } f(1, 2, 3);"),
        3
    );
    assert_eq!(
        run("function f(...r) { return r.join('-'); } f(1, 2) === '1-2' ? 1 : 0;"),
        1
    );
    assert_eq!(run("function f(a, ...r) { return r.length; } f(1);"), 0);
    // A rest parameter is a real array, and a fresh one per call.
    assert_eq!(
        run("function f(...r) { r.push(9); return r.length; } f(1) + f(1);"),
        4
    );
    assert_eq!(
        run("function f(...r) { return Array.isArray(r) ? 1 : 0; } f();"),
        1
    );
}

#[test]
fn arguments_object_lists_the_call_arguments() {
    assert_eq!(
        run("function f() { return arguments.length; } f(1, 2, 3);"),
        3
    );
    assert_eq!(run("function f() { return arguments[1]; } f(1, 2, 3);"), 2);
    assert_eq!(run("function f() { return arguments.length; } f();"), 0);
    // It is array-like, not an array.
    assert_eq!(
        run("function f() { return Array.isArray(arguments) ? 1 : 0; } f();"),
        0
    );
    // An arrow reads the enclosing function's `arguments`.
    assert_eq!(
        run("function f() { var g = () => arguments.length; return g(); } f(1, 2);"),
        2
    );
    // A declaration of the same name shadows it, as the specification says.
    assert_eq!(
        run("function f() { var arguments = 5; return arguments; } f(1);"),
        5
    );
}

#[test]
fn destructuring_binds_every_shape() {
    assert_eq!(run("var [a, b] = [1, 2]; a + b;"), 3);
    assert_eq!(run("var {x, y: z} = {x: 1, y: 2}; x + z;"), 3);
    assert_eq!(run("let [a = 5] = []; a;"), 5);
    assert_eq!(run("let {a = 5} = {}; a;"), 5);
    assert_eq!(run("var {a: {b}} = {a: {b: 7}}; b;"), 7);
    assert_eq!(run("var [[a], [b]] = [[1], [2]]; a + b;"), 3);
    assert_eq!(run("var [a, ...r] = [1, 2, 3]; a + r.length;"), 3);
    assert_eq!(run("var {a, ...r} = {a: 1, b: 2, c: 3}; a + r.b + r.c;"), 6);
    // A default sees the earlier bindings of the same pattern.
    assert_eq!(run("var [a, b = a + 1] = [4]; a + b;"), 9);
    // Strings and maps iterate like `for..of`.
    assert_eq!(
        run(r#"var [a, b] = "hi"; a === "h" && b === "i" ? 1 : 0;"#),
        1
    );
    assert_eq!(run("const {a} = {a: 1}; a;"), 1);
    assert_eq!(run("var {['k']: v} = {k: 8}; v;"), 8);
}

#[test]
fn destructuring_reaches_parameters_catch_and_loop_heads() {
    assert_eq!(
        run("function f({a}, [b]) { return a + b; } f({a: 1}, [2]);"),
        3
    );
    assert_eq!(run("function f({a = 4} = {}) { return a; } f();"), 4);
    assert_eq!(run("function f(...[a, b]) { return a + b; } f(1, 2);"), 3);
    assert_eq!(
        run("function f([a, ...r]) { return a + r.length; } f([1, 2, 3]);"),
        3
    );
    assert_eq!(run("try { throw {code: 7}; } catch ({code}) { code; }"), 7);
    assert_eq!(
        run("var s = 0; for (const {k} of [{k: 1}, {k: 2}]) { s = s + k; } s;"),
        3
    );
    assert_eq!(
        run("var s = 0; for (const [a, b] of [[1, 2], [3, 4]]) { s = s + a + b; } s;"),
        10
    );
}

#[test]
fn class_fields_and_static_blocks_run_in_order() {
    assert_eq!(run("class C { x = 1; } var c = new C(); c.x;"), 1);
    assert_eq!(
        run("class C { y; } var c = new C(); c.y === undefined ? 1 : 0;"),
        1
    );
    // Fields initialise after `super()` and before the constructor body reads
    // them; the constructor body still wins when it assigns.
    assert_eq!(
        run("class C { constructor(v) { this.v = v; } d = 2; } var c = new C(3); c.v + c.d;"),
        5
    );
    assert_eq!(
        run(
            "class A { constructor() { this.a = 1; } } class B extends A { constructor() { super(); this.b = 2; } c = 3; } var b = new B(); b.a + b.b + b.c;"
        ),
        6
    );
    assert_eq!(run("class C { static k = 5; } C.k;"), 5);
    assert_eq!(run("class C { static { this.made = 9; } } C.made;"), 9);
    assert_eq!(
        run("class C { static a = 1; static b = this.a + 1; } C.b;"),
        2
    );
    // A field is per instance, not shared.
    assert_eq!(
        run("class C { x = []; } var a = new C(); var b = new C(); a.x.push(1); b.x.length;"),
        0
    );
}

#[test]
fn class_accessors_are_properties() {
    assert_eq!(
        run(
            "class C { constructor() { this._v = 1; } get v() { return this._v; } set v(n) { this._v = n; } } var c = new C(); c.v = 4; c.v;"
        ),
        4
    );
    assert_eq!(run("class C { static get k() { return 3; } } C.k;"), 3);
    assert_eq!(
        run("class C { get v() { return 2; } } var c = new C(); c.v === 2 ? 1 : 0;"),
        1
    );
    // A getter runs on every read, with the receiver as `this`.
    assert_eq!(
        run("var n = 0; class C { get v() { n = n + 1; return n; } } var c = new C(); c.v + c.v;"),
        3
    );
    // An object literal accessor and a class accessor behave alike.
    assert_eq!(run("var o = {get v() { return this.n; }, n: 6}; o.v;"), 6);
}
