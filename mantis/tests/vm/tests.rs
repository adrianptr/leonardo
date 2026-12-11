use super::*;
use alloc::format;

fn run(source: &str) -> String {
    let mut vm = Vm::new();
    match vm.eval(source) {
        Ok(v) => vm.display(v),
        Err(e) => format!("error: {e}"),
    }
}

#[test]
fn instruction_size() {
    assert_eq!(core::mem::size_of::<Op>(), 8);
}

#[test]
fn arithmetic_and_precedence() {
    assert_eq!(run("1 + 2 * 3"), "7");
    assert_eq!(run("(1 + 2) * 3"), "9");
    assert_eq!(run("2 ** 3 ** 2"), "512");
    assert_eq!(run("7 % 3 + -7 % 3"), "0");
    assert_eq!(run("0.1 + 0.2"), "0.30000000000000004");
    assert_eq!(run("1 / 0"), "Infinity");
    assert_eq!(run("0 / 0"), "NaN");
    assert_eq!(run("-0"), "0");
    assert_eq!(run("10 / 4"), "2.5");
}

#[test]
fn bitwise() {
    assert_eq!(run("5 & 3"), "1");
    assert_eq!(run("5 | 3"), "7");
    assert_eq!(run("5 ^ 3"), "6");
    assert_eq!(run("~5"), "-6");
    assert_eq!(run("1 << 31"), "-2147483648");
    assert_eq!(run("-1 >> 1"), "-1");
    assert_eq!(run("-1 >>> 0"), "4294967295");
    assert_eq!(run("2 ** 0.5 === Math.SQRT2"), "true");
}

#[test]
fn strings_and_coercion() {
    assert_eq!(run("'a' + 'b'"), "ab");
    assert_eq!(run("'a' + 1 + 2"), "a12");
    assert_eq!(run("1 + 2 + 'a'"), "3a");
    assert_eq!(run("'5' * '2'"), "10");
    assert_eq!(run("'5' - 2"), "3");
    assert_eq!(run("+'  42  '"), "42");
    assert_eq!(run("+'abc'"), "NaN");
    assert_eq!(run("1 + null"), "1");
    assert_eq!(run("1 + undefined"), "NaN");
    assert_eq!(run("true + true"), "2");
    assert_eq!(run("'x' + null"), "xnull");
}

#[test]
fn comparison_and_equality() {
    assert_eq!(run("1 < 2"), "true");
    assert_eq!(run("'a' < 'b'"), "true");
    assert_eq!(run("'10' < '9'"), "true");
    assert_eq!(run("'10' < 9"), "false");
    assert_eq!(run("NaN == NaN"), "false");
    assert_eq!(run("1 == '1'"), "true");
    assert_eq!(run("1 === '1'"), "false");
    assert_eq!(run("null == undefined"), "true");
    assert_eq!(run("null === undefined"), "false");
    assert_eq!(run("0 == false"), "true");
    assert_eq!(run("null == 0"), "false");
    assert_eq!(run("'a' === 'a'"), "true");
    assert_eq!(run("1 !== 2"), "true");
}

#[test]
fn typeof_and_logic() {
    assert_eq!(run("typeof 1"), "number");
    assert_eq!(run("typeof 'x'"), "string");
    assert_eq!(run("typeof null"), "object");
    assert_eq!(run("typeof undefined"), "undefined");
    assert_eq!(run("typeof nothingDeclared"), "undefined");
    assert_eq!(run("!0"), "true");
    assert_eq!(run("0 || 'a'"), "a");
    assert_eq!(run("1 && 'b'"), "b");
    assert_eq!(run("0 && 'b'"), "0");
    assert_eq!(run("null ?? 'd'"), "d");
    assert_eq!(run("0 ?? 'd'"), "0");
    assert_eq!(run("1 ? 'y' : 'n'"), "y");
    assert_eq!(run("void 0"), "undefined");
    assert_eq!(run("(1, 2, 3)"), "3");
}

#[test]
fn variables_and_assignment() {
    assert_eq!(run("let a = 1; let b = a + 1; a = b * 10; a"), "20");
    assert_eq!(run("var x = 5; x += 3; x *= 2; x"), "16");
    assert_eq!(run("let s = 'a'; s += 'b'; s += 1; s"), "ab1");
    assert_eq!(run("let i = 5; i++ + i"), "11");
    assert_eq!(run("let i = 5; ++i + i"), "12");
    assert_eq!(run("let i = 5; i--; --i; i"), "3");
    assert_eq!(run("let a = 1; a + (a = 5)"), "6");
    assert_eq!(run("let x = 1; x = x && 2; x"), "2");
    assert_eq!(run("let x = null; x ??= 7; x"), "7");
    assert_eq!(run("let x = 1; x &&= 9; x"), "9");
    assert_eq!(run("let x = 0; x ||= 4; x"), "4");
    assert_eq!(run("let a = 1, b = 2; [a, b]"), "1,2");
}

#[test]
fn scoping() {
    assert_eq!(run("let x = 1; { let x = 2; } x"), "1");
    assert_eq!(run("var x = 1; { var x = 2; } x"), "2");
    assert_eq!(run("x = 1; var x; x"), "1");
    assert_eq!(
        run("var before = typeof hoisted; var hoisted = 1; before"),
        "undefined"
    );
    assert_eq!(
        run("let a = 1; let a = 2;"),
        "error: SyntaxError identifier already declared"
    );
    assert_eq!(
        run("const c = 1; c = 2;"),
        "error: SyntaxError assignment to a constant"
    );
    assert_eq!(
        run("missing + 1"),
        "error: Uncaught ReferenceError: missing is not defined"
    );
}

#[test]
fn control_flow() {
    assert_eq!(run("let r; if (1 < 2) r = 'a'; else r = 'b'; r"), "a");
    assert_eq!(
        run("let s = 0; for (let i = 1; i <= 100; i++) s += i; s"),
        "5050"
    );
    assert_eq!(
        run("let s = 0, i = 0; while (i < 10) { i++; if (i % 2) continue; s += i; } s"),
        "30"
    );
    assert_eq!(run("let i = 0; do { i++ } while (i < 5); i"), "5");
    assert_eq!(run("let n = 0; for (;;) { if (++n > 7) break; } n"), "8");
    assert_eq!(
            run("let c = 0; outer: for (let i = 0; i < 5; i++) { for (let j = 0; j < 5; j++) { if (j == 2) continue outer; if (i == 3) break outer; c++; } } c"),
            "6"
        );
    assert_eq!(run("let r = 0; blk: { r = 1; break blk; r = 2; } r"), "1");
    assert_eq!(
        run("break;"),
        "error: SyntaxError break outside of a loop or label"
    );
}

#[test]
fn fibonacci_loop() {
    assert_eq!(
        run("let a = 0, b = 1; for (let i = 0; i < 50; i++) { let t = a + b; a = b; b = t; } a"),
        "12586269025"
    );
}

#[test]
fn string_churn_is_collected() {
    let mut vm = Vm::new();
    let v = vm
        .eval("let s = ''; for (let i = 0; i < 20000; i++) { s = 'x' + i; } s")
        .unwrap();
    assert_eq!(vm.display(v), "x19999");
    assert!(
        vm.heap.live_cells() < 10_000,
        "live cells: {}",
        vm.heap.live_cells()
    );
}

#[test]
fn functions_and_calls() {
    assert_eq!(run("function add(a, b) { return a + b; } add(2, 3)"), "5");
    assert_eq!(run("add(1, 2); function add(a, b) { return a + b; }"), "3");
    assert_eq!(run("function f() {} f()"), "undefined");
    assert_eq!(run("function f(a, b) { return b; } f(1)"), "undefined");
    assert_eq!(run("function f(a) { return a; } f(1, 2, 3)"), "1");
    assert_eq!(run("let sq = x => x * x; sq(7)"), "49");
    assert_eq!(
        run("let f = (a, b) => { let c = a * b; return c + 1; }; f(3, 4)"),
        "13"
    );
    assert_eq!(run("(function () { return 42; })()"), "42");
    assert_eq!(run("(x => x + 1)(1)"), "2");
    assert_eq!(run("typeof function () {}"), "function");
    assert_eq!(run("function f() { return; } f()"), "undefined");
    assert_eq!(
        run("function f(a = 5, b = a + 1) { return a + b; } f() + f(1) + f(1, 1)"),
        "16"
    );
    assert_eq!(run("function f(a, ...r) { return r; } f(1, 2, 3)"), "2,3");
    assert_eq!(run("function f(...r) { return r; } f()"), "");
    assert_eq!(run("function f() { return this; } f()"), "undefined");
}

#[test]
fn recursion() {
    assert_eq!(
        run("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(20)"),
        "6765"
    );
    assert_eq!(
        run("function fact(n) { if (n <= 1) return 1; return n * fact(n - 1); } fact(10)"),
        "3628800"
    );
    assert_eq!(
            run("function even(n) { return n == 0 ? true : odd(n - 1); } function odd(n) { return n == 0 ? false : even(n - 1); } even(10)"),
            "true"
        );
    assert_eq!(
        run("let f = function g(n) { return n ? n + g(n - 1) : 0; }; f(10)"),
        "55"
    );
    // Deep recursion uses the explicit frame stack, not the native one.
    assert_eq!(
        run("function d(n) { return n ? 1 + d(n - 1) : 0; } d(5000)"),
        "5000"
    );
    assert_eq!(
        run("function d(n) { return d(n + 1); } d(0)"),
        "error: Uncaught RangeError: Maximum call stack size exceeded"
    );
}

#[test]
fn closures() {
    assert_eq!(
        run("function counter() { let n = 0; return () => ++n; } let c = counter(); c(); c(); c()"),
        "3"
    );
    assert_eq!(
            run("function counter() { let n = 0; return () => ++n; } let a = counter(), b = counter(); a(); a(); b()"),
            "1"
        );
    assert_eq!(
            run("function mk() { let v = 1; let get = () => v; let set = x => { v = x; }; set(9); return get(); } mk()"),
            "9"
        );
    assert_eq!(
        run("function adder(a) { return b => c => a + b + c; } adder(1)(2)(3)"),
        "6"
    );
    assert_eq!(
        run("let x = 10; function f() { return x; } x = 20; f()"),
        "20"
    );
    assert_eq!(
        run("let t = 0; function inc() { t += 5; t++; } inc(); inc(); t"),
        "12"
    );
    assert_eq!(run("function f(a) { return () => a; } f(5)()"), "5");
    assert_eq!(
        run("function f(a) { return () => { a += 1; return a; }; } let g = f(1); g(); g()"),
        "3"
    );
    assert_eq!(
        run("function twice(f, x) { return f(f(x)); } twice(n => n * 3, 2)"),
        "18"
    );
    assert_eq!(
        run("let n; function f() { n ??= 4; n ||= 9; n &&= n + 1; return n; } f()"),
        "5"
    );
    assert_eq!(run("let s = 0; function f() { return s++ + s; } f()"), "1");
}

#[test]
fn loop_variables_are_per_iteration() {
    assert_eq!(
            run("let f0, f1, f2; for (let i = 0; i < 3; i++) { if (i == 0) f0 = () => i; else if (i == 1) f1 = () => i; else f2 = () => i; } f0() * 100 + f1() * 10 + f2()"),
            "12"
        );
    assert_eq!(
        run("let fs = 0; for (var i = 0; i < 3; i++) { fs = () => i; } fs()"),
        "3"
    );
    assert_eq!(
        run("let f; for (let i = 0; i < 2; i++) { let j = i * 10; f = () => j; } f()"),
        "10"
    );
}

#[test]
fn functions_see_later_declarations() {
    assert_eq!(run("function f() { return x; } let x = 5; f()"), "5");
    assert_eq!(
        run("function f() { return k * 2; } const k = 21; f()"),
        "42"
    );
    assert_eq!(run("function f() { x = 8; } let x = 1; f(); x"), "8");
    assert_eq!(
        run("function f() { let r = 0; function g() { return r + 1; } r = 4; return g(); } f()"),
        "5"
    );
}

#[test]
fn arrow_this_is_lexical() {
    assert_eq!(run("let f = () => this; f()"), "undefined");
    assert_eq!(
        run("function g() { return (() => this)(); } g()"),
        "undefined"
    );
}

#[test]
fn call_errors() {
    assert_eq!(
        run("let x = 1; x()"),
        "error: Uncaught TypeError: value is not a function"
    );
    assert_eq!(
        run("return 1;"),
        "error: SyntaxError return outside of a function"
    );
    assert_eq!(
        run("function f() { return missing; } f()"),
        "error: Uncaught ReferenceError: missing is not defined"
    );
    assert_eq!(run("undefined?.()"), "undefined");
    assert_eq!(run("function f() { return 1; } f?.()"), "1");
    assert_eq!(
        run("const f = () => 1; f = 2;"),
        "error: SyntaxError assignment to a constant"
    );
    assert_eq!(
        run("const c = 1; function f() { c = 2; } f()"),
        "error: SyntaxError assignment to a constant"
    );
}

#[test]
fn constants_of_nested_functions_survive_collection() {
    let mut vm = Vm::new();
    let v = vm
        .eval(
            "let n = 0;
                 for (let i = 0; i < 100000; i++) {
                   n += [{ s: 'a' + i }].filter((p) => p.s === 'a5').length;
                 }
                 n",
        )
        .unwrap();
    assert_eq!(vm.display(v), "1");
}

#[test]
fn closures_survive_collection() {
    let mut vm = Vm::new();
    let v = vm
        .eval(
            "function make(n) { let v = n; return () => v; }
                 let keep = make(7);
                 let sum = 0;
                 for (let i = 0; i < 30000; i++) { let f = make(i); sum += f() - i; }
                 keep() + sum",
        )
        .unwrap();
    assert_eq!(vm.display(v), "7");
    assert!(
        vm.heap.live_cells() < 20_000,
        "live cells: {}",
        vm.heap.live_cells()
    );
}

/// Rough speed check, run with `cargo test --release -- --ignored --nocapture`.
#[test]
#[ignore]
fn benchmark() {
    extern crate std;
    for (name, code) in [
        (
            "fib(30)",
            "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(30)",
        ),
        ("empty loop 10M", "for (let i = 0; i < 10000000; i++) ;"),
        ("while 10M", "let i = 0; while (i < 10000000) i = i + 1; i"),
        (
            "loop 10M",
            "let s = 0; for (let i = 0; i < 10000000; i++) s += i; s",
        ),
    ] {
        let mut vm = Vm::new();
        let start = std::time::Instant::now();
        let v = vm.eval(code).unwrap();
        std::println!("{name}: {} in {:?}", vm.display(v), start.elapsed());
    }
}

/// Measures the Array methods written in JavaScript (system/prelude/array.js)
/// against the native ones, to decide what can move out of the engine.
#[test]
#[ignore]
fn benchmark_prelude() {
    extern crate std;
    let prelude = include_str!("../../../system/prelude/array.js");
    let cases = [
        ("map", "a.map(f)", "P.map.call(a, f)"),
        ("filter", "a.filter(g)", "P.filter.call(a, g)"),
        ("forEach", "a.forEach(h)", "P.forEach.call(a, h)"),
        ("reduce", "a.reduce(r, 0)", "P.reduce.call(a, r, 0)"),
        ("find", "a.find(n)", "P.find.call(a, n)"),
    ];
    for (name, native, js) in cases {
        let mut times = [0.0f64; 2];
        for (slot, call) in [native, js].into_iter().enumerate() {
            let mut vm = Vm::new();
            let source = std::format!(
                "const P = (() => {{ {prelude}
 return methods; }})();
                     const a = []; for (let i = 0; i < 1000; i++) a.push(i);
                     const f = (x) => x + 1; const g = (x) => x % 2 === 0;
                     let sum = 0; const h = (x) => {{ sum += x; }};
                     const r = (acc, x) => acc + x; const n = (x) => x === 999;
                     for (let k = 0; k < 2000; k++) {call};"
            );
            let start = std::time::Instant::now();
            vm.eval(&source).unwrap();
            times[slot] = start.elapsed().as_secs_f64() * 1000.0;
        }
        std::println!(
            "{name}: native {:.1} ms, javascript {:.1} ms, {:.1}x",
            times[0],
            times[1],
            times[1] / times[0]
        );
    }
    let mut vm = Vm::new();
    let before = vm.heap.stats().total.bytes;
    vm.eval(&std::format!(
        "const P = (() => {{ {prelude}\n return methods; }})();"
    ))
    .unwrap();
    let after = vm.heap.stats().total.bytes;
    std::println!(
        "heap cost of the prelude: {} bytes, source {} bytes",
        after - before,
        prelude.len()
    );
}

#[test]
fn a_preemptible_machine_pauses_and_resumes() {
    let mut vm = Vm::new();
    vm.set_preemptible(true);
    vm.set_fuel(1_000);
    let mut pauses = 0;
    let mut result = vm.eval("let s = 0; for (let i = 0; i < 20000; i++) { s += i; } s");
    while matches!(result, Err(Error::Paused)) {
        pauses += 1;
        assert!(vm.is_paused());
        vm.set_fuel(1_000);
        result = vm.resume();
    }
    assert!(pauses >= 15, "{pauses}");
    assert_eq!(vm.display(result.unwrap()), "199990000");
    assert!(!vm.is_paused());
    // The machine runs the next script as usual.
    vm.set_fuel(1_000_000);
    assert_eq!(vm.eval("1 + 1").map(|v| vm.display(v)), Ok("2".into()));
}

#[test]
fn a_paused_call_keeps_its_state_and_other_calls_wait() {
    let mut vm = Vm::new();
    vm.set_preemptible(true);
    vm.set_fuel(100_000);
    vm.eval("globalThis.f = (n) => { let s = 0; for (let i = 0; i < n; i++) s += i; return s; }")
        .unwrap();
    let f = vm.eval("f").unwrap();
    vm.set_fuel(500);
    let mut result = vm.call_resumable(f, Value::UNDEFINED, &[Value::number(10_000.0)]);
    assert_eq!(result, Err(Error::Paused));
    // Another call cannot start until this one ends.
    assert!(matches!(
        vm.call_resumable(f, Value::UNDEFINED, &[Value::number(1.0)]),
        Err(Error::Runtime(_))
    ));
    while result == Err(Error::Paused) {
        vm.set_fuel(500);
        result = vm.resume();
    }
    assert_eq!(vm.display(result.unwrap()), "49995000");
}

#[test]
fn natives_cannot_pause_but_runaway_callbacks_still_end() {
    let mut vm = Vm::new();
    vm.set_preemptible(true);
    vm.set_fuel(1_000);
    // Fits in the borrowed slices, so the native call finishes.
    let ok = vm.eval("[1, 2, 3].map((x) => { let s = 0; for (let i = 0; i < 2000; i++) s += i; return s + x; }).length");
    assert_eq!(ok.map(|v| vm.display(v)), Ok("3".into()));
    // A callback that never ends is stopped for good.
    vm.set_fuel(1_000);
    let spin = vm.eval("[1].map(() => { while (true) {} })");
    assert_eq!(spin, Err(Error::Terminated));
    assert!(!vm.is_paused());
}

#[test]
fn immediate_operands_keep_js_semantics() {
    assert_eq!(run("let s = '5'; s + 1"), "51");
    assert_eq!(run("let s = '5'; s - 1"), "4");
    assert_eq!(run("let s = '5'; s++; s"), "6");
    assert_eq!(run("let s = '5'; let t = s++; t + '|' + s"), "5|6");
    assert_eq!(run("let s = '5'; let t = ++s; t + '|' + s"), "6|6");
    assert_eq!(run("let o = {n: '1'}; o.n++; o.n"), "2");
    assert_eq!(run("let o = {n: 1}; let a = o.n--; a + '|' + o.n"), "1|0");
    assert_eq!(
        run("function f(){ let i = 0; i++; ++i; i--; return i; } f()"),
        "1"
    );
    assert_eq!(run("let x = 2.5; x + 1 + (x - 2)"), "4");
    assert_eq!(run("let x; x + 1"), "NaN");
    assert_eq!(run("let x = 40000; x + 40000"), "80000");
    assert_eq!(run("let x = 1; x - -3"), "4");
}

#[test]
fn spread_in_calls() {
    assert_eq!(
        run("function f(a, b, c) { return a + b + c; } f(...[1, 2, 3])"),
        "6"
    );
    assert_eq!(
        run("function f(a, b, c) { return a + b + c; } f(1, ...[2], 3)"),
        "6"
    );
    assert_eq!(
        run("let o = {k: 10, m(a, b) { return this.k + a + b; }}; o.m(...[1, 2])"),
        "13"
    );
    assert_eq!(
        run("function f(...r) { return r.length; } f(...[1,2], ...[3,4,5])"),
        "5"
    );
}

#[test]
fn classes() {
    assert_eq!(
            run("class A { constructor(x) { this.x = x; } get2() { return this.x * 2; } } new A(4).get2()"),
            "8"
        );
    assert_eq!(run("class A {} typeof A"), "function");
    assert_eq!(
        run("class A { m() { return 1; } } let a = new A(); a instanceof A"),
        "true"
    );
    assert_eq!(
        run("class A { static make() { return new A(); } v() { return 7; } } A.make().v()"),
        "7"
    );
    assert_eq!(
            run("class A { get n() { return 5; } set n(v) { this._n = v; } } let a = new A(); a.n = 3; a.n + a._n"),
            "8"
        );
    assert_eq!(
        run("class A { f = 3; g = this.f + 1; } let a = new A(); a.f + a.g"),
        "7"
    );
    assert_eq!(run("class A { static s = 9; } A.s"), "9");
    assert_eq!(
            run("class A { m() {} } let a = new A(); Object.keys(a).length + Object.keys(A.prototype).length"),
            "0"
        );
    assert_eq!(
        run("let foo = 1; class A { foo() { return foo; } } new A().foo()"),
        "1"
    );
    assert_eq!(
        run("class A { ['a' + 'b']() { return 2; } } new A().ab()"),
        "2"
    );
    assert_eq!(run("let C = class { m() { return 6; } }; new C().m()"), "6");
}

#[test]
fn class_inheritance() {
    let base = "class A { constructor(n) { this.n = n; } who() { return 'A' + this.n; } static s() { return 's'; } } ";
    assert_eq!(
        run(&format!(
            "{base} class B extends A {{ who() {{ return 'B' + super.who(); }} }} new B(1).who()"
        )),
        "BA1"
    );
    assert_eq!(
            run(&format!("{base} class B extends A {{ constructor() {{ super(5); this.m = 1; }} }} let b = new B(); b.n + b.m")),
            "6"
        );
    assert_eq!(run(&format!("{base} class B extends A {{}} B.s()")), "s");
    assert_eq!(
        run(&format!(
            "{base} class B extends A {{ static s() {{ return super.s() + 't'; }} }} B.s()"
        )),
        "st"
    );
    assert_eq!(
            run(&format!("{base} class B extends A {{ f = 2; constructor() {{ super(1); this.g = this.f; }} }} new B().g")),
            "2"
        );
    assert_eq!(
        run(&format!(
            "{base} class B extends A {{ constructor(...a) {{ super(...a); }} }} new B(3).n"
        )),
        "3"
    );
    assert_eq!(
        run(&format!(
            "{base} class B extends A {{ w() {{ return (() => super.who())(); }} }} new B(2).w()"
        )),
        "A2"
    );
    assert_eq!(
            run("class E extends Error { constructor(m) { super(m); this.k = 1; } } let e = new E('boom'); e.message + e.k + (e instanceof Error)"),
            "boom1true"
        );
}

#[test]
#[ignore]
fn scratch() {
    extern crate std;
    let src = std::env::var("MANTIS_SRC").unwrap();
    let mut vm = Vm::new();
    vm.set_fuel(1_000_000);
    match vm.eval(&src) {
        Ok(v) => std::println!("=> {}", vm.display(v)),
        Err(e) => std::println!("!! {e:?}"),
    }
    let _ = vm.run_jobs();
    if let Ok(v) = vm.eval("globalThis.out ? out.join() : ''") {
        std::println!("=> jobs {}", vm.display(v));
    }
}

/// Runs `source`, then the promise jobs, then reads `globalThis.out.join()`.
fn run_async(source: &str) -> String {
    let mut vm = Vm::new();
    if let Err(e) = vm.eval(&format!("globalThis.out = []; {source}")) {
        return format!("error: {e}");
    }
    if let Err(e) = vm.run_jobs() {
        return format!("error: {e:?}");
    }
    match vm.eval("out.join()") {
        Ok(v) => vm.display(v),
        Err(e) => format!("error: {e}"),
    }
}

#[test]
fn iterators_wrappers_and_symbols() {
    assert_eq!(run("let it = [5, 6].values(); let a = it.next(); let b = it.next(); let c = it.next(); a.value + ',' + b.value + ',' + c.done + ',' + (it[Symbol.iterator]() === it)"), "5,6,true,true");
    assert_eq!(
        run("let r = []; for (let [i, v] of ['a', 'b'].entries()) r.push(i + v); r.join()"),
        "0a,1b"
    );
    assert_eq!(
        run("let a = [1, 2, 3]; let it = a.keys(); a.push(4); [...it].join()"),
        "0,1,2,3"
    );
    assert_eq!(run("let it = 'a\u{1F600}b'[Symbol.iterator](); [it.next().value.length, it.next().value.length, it.next().value].join()"), "1,2,b");
    assert_eq!(run("[...'hi'].join() + Array.from('ok').join()"), "h,io,k");
    assert_eq!(run("let it = 'a1b2'.matchAll(/\\d/g); it.next().value[0] + it.next().value.index + it.next().done"), "13true");
    assert_eq!(run("let n = new Number(5); typeof n + (n + 1) + n.toFixed(1) + (n instanceof Number) + (n == 5) + (n === 5)"), "object65.0truetruefalse");
    assert_eq!(run("let s = new String('abc'); typeof s + s.length + s.toUpperCase() + (s + 'd') + s.slice(1)"), "object3ABCabcdbc");
    assert_eq!(
        run("let b = new Boolean(false); typeof b + (b ? 'y' : 'n') + b.valueOf() + (b == false)"),
        "objectyfalsetrue"
    );
    assert_eq!(run("typeof Object(1) + typeof Object('a') + (Object(true) instanceof Boolean) + typeof Number('3') + typeof String(4)"), "objectobjecttruenumberstring");
    assert_eq!(
        run("Symbol.for('k') === Symbol.for('k') && Symbol.for('k') !== Symbol('k')"),
        "true"
    );
    assert_eq!(
        run("Symbol.keyFor(Symbol.for('x')) + Symbol.keyFor(Symbol('y'))"),
        "xundefined"
    );
    assert_eq!(
        run("let s = Symbol('desc'); s.description + s.toString() + Symbol().description"),
        "descSymbol(desc)undefined"
    );
    assert_eq!(
            run_async("Promise.any([Promise.reject(1), Promise.resolve(2), Promise.resolve(3)]).then(v => out.push('v' + v)); Promise.any([Promise.reject(1), Promise.reject(2)]).catch(e => out.push(e.name + e.errors.join())); Promise.any([]).catch(e => out.push(e.errors.length));"),
            "0,v2,AggregateError1,2"
        );
}

#[test]
fn regular_expressions() {
    assert_eq!(
        run("/b+/.test('abbbc') + ',' + /x/.test('abc')"),
        "true,false"
    );
    assert_eq!(run("let m = /(\\d+)-(\\d+)/.exec('tel 12-34 end'); m[0] + '|' + m[1] + '|' + m[2] + '|' + m.index + '|' + m.input.length"), "12-34|12|34|4|13");
    assert_eq!(
        run("let m = /(?<y>\\d{4})-(?<mo>\\d\\d)/.exec('on 2024-05'); m.groups.y + m.groups.mo"),
        "202405"
    );
    assert_eq!(run("/a/.exec('b')"), "null");
    assert_eq!(run("let r = /a/g; r.test('aa') + ',' + r.lastIndex + ',' + r.test('aa') + ',' + r.lastIndex + ',' + r.test('aa') + ',' + r.lastIndex"), "true,1,true,2,false,0");
    assert_eq!(
        run("let r = /a/y; r.test('ba') + ',' + (r.lastIndex = 1, r.test('ba'))"),
        "false,true"
    );
    assert_eq!(run("let x = 8; let y = 2; x / y / 2"), "2");
    assert_eq!(
        run("[1, 2].map(n => n / 2).join() + 'a/b'.split('/').length"),
        "0.5,12"
    );
    assert_eq!(
        run("new RegExp('a+', 'gi').flags + new RegExp(/x/g).global + RegExp('a/b').source"),
        "gitruea/b"
    );
    assert_eq!(
        run("String(/a\\/b/gi) + new RegExp('').source"),
        "/a\\/b/gi(?:)"
    );
    assert_eq!(run("'a1b22c333'.match(/\\d+/g).join()"), "1,22,333");
    assert_eq!(run("'abc'.match(/z/g)"), "null");
    assert_eq!(run("let m = 'abc'.match(/b/); m[0] + m.index"), "b1");
    assert_eq!(run("'a1b2'.replace(/\\d/g, d => d * 2)"), "a2b4");
    assert_eq!(
        run("'john smith'.replace(/(\\w+) (\\w+)/, '$2, $1')"),
        "smith, john"
    );
    assert_eq!(run("'aaa'.replace(/a/, 'b') + 'aaa'.replace(/a/g, 'b') + 'xay'.replace(/a/, '[$&|$`|$\\'|$$]')"), "baabbbx[a|x|y|$]y");
    assert_eq!(
        run("'2024-05'.replace(/(?<y>\\d+)-(?<m>\\d+)/, '$<m>/$<y>')"),
        "05/2024"
    );
    assert_eq!(run("'abc'.replace(/(?:)/g, '-')"), "-a-b-c-");
    assert_eq!(run("'a, b;c'.split(/[,;]\\s*/).join('|')"), "a|b|c");
    assert_eq!(
        run(
            "'abc'.split(/(b)/).join('|') + 'abc'.split(/(?:)/).join('|') + 'ab'.split(/x/).length"
        ),
        "a|b|ca|b|c1"
    );
    assert_eq!(run("'a1b2c3'.split(/\\d/, 2).join()"), "a,b");
    assert_eq!(
        run("'hello world'.search(/o/) + ',' + 'abc'.search(/z/)"),
        "4,-1"
    );
    assert_eq!(
        run("[...'a1b2'.matchAll(/[a-z](\\d)/g)].map(m => m[1] + m.index).join()"),
        "10,22"
    );
    assert_eq!(
        run("'x'.replaceAll(/x/g, 'y') + 'xx'.replaceAll('x', 'z')"),
        "yzz"
    );
    assert_eq!(
        run("let r; try { 'x'.replaceAll(/x/, 'y'); } catch (e) { r = e instanceof TypeError; } r"),
        "true"
    );
    assert_eq!(
        run("let r; try { new RegExp('('); } catch (e) { r = e instanceof SyntaxError; } r"),
        "true"
    );
    assert_eq!(run("let r; try { /(a+)+$/.test('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab'); } catch (e) { r = e instanceof RangeError; } r"), "true");
    assert_eq!(
        run("/^[\\w.+-]+@\\w+\\.\\w+$/.test('a.b+c@site.org')"),
        "true"
    );
    assert_eq!(
        run("let n = 0; for (let i = 0; i < 100; i++) { if (/a(b)c/.test('xabcx')) n++; } n"),
        "100"
    );
    assert_eq!(
        run("JSON.stringify('a-b_c'.split(/[-_]/))"),
        r#"["a","b","c"]"#
    );
}

#[test]
fn dates() {
    assert_eq!(run("new Date(0).toISOString()"), "1970-01-01T00:00:00.000Z");
    assert_eq!(run("Date.UTC(2000, 0, 1)"), "946684800000");
    assert_eq!(
            run("let d = new Date('2024-02-29T12:34:56.789Z'); [d.getTime(), d.getFullYear(), d.getMonth(), d.getDate(), d.getDay(), d.getHours(), d.getMinutes(), d.getSeconds(), d.getMilliseconds()].join()"),
            "1709210096789,2024,1,29,4,12,34,56,789"
        );
    assert_eq!(
        run("new Date(2024, 0, 31, 10).toISOString()"),
        "2024-01-31T10:00:00.000Z"
    );
    assert_eq!(
        run("let d = new Date(Date.UTC(2023, 0, 31)); d.setMonth(1); d.toISOString().slice(0, 10)"),
        "2023-03-03"
    );
    assert_eq!(
        run(
            "let d = new Date(0); d.setDate(d.getDate() + 40); d.setHours(25, 61); d.toISOString()"
        ),
        "1970-02-11T02:01:00.000Z"
    );
    assert_eq!(
        run("let a = new Date(1000), b = new Date(4500); b - a"),
        "3500"
    );
    assert_eq!(
        run("new Date(0) + 1"),
        "Thu Jan 01 1970 00:00:00 GMT+0000 (UTC)1"
    );
    assert_eq!(run("new Date(1000) < new Date(2000)"), "true");
    assert_eq!(
        run("JSON.stringify({d: new Date(0)})"),
        r#"{"d":"1970-01-01T00:00:00.000Z"}"#
    );
    assert_eq!(
        run("let d = new Date('nope'); d.getTime() + ',' + d + ',' + JSON.stringify(d)"),
        "NaN,Invalid Date,null"
    );
    assert_eq!(run("let r; try { new Date(NaN).toISOString(); } catch (e) { r = e instanceof RangeError; } r"), "true");
    assert_eq!(run("Date.parse('Thu, 01 Jan 1970 00:00:01 GMT') + ',' + Date.parse(new Date(1e12).toString()) + ',' + Date.parse('2000-01-01')"), "1000,1000000000000,946684800000");
    assert_eq!(
        run("Date.parse('2000-01-01T00:00:00+02:00')"),
        "946677600000"
    );
    assert_eq!(
        run("new Date(-1).toISOString() + new Date(Date.UTC(-1, 0)).getUTCFullYear()"),
        "1969-12-31T23:59:59.999Z-1"
    );
    assert_eq!(
        run("new Date(1e12).toUTCString()"),
        "Sun, 09 Sep 2001 01:46:40 GMT"
    );
    assert_eq!(
        run("let c = new Date(new Date(5)); c.getTime() + typeof Date()"),
        "5string"
    );
    assert_eq!(run("new Date(8.64e15 + 1).getTime()"), "NaN");
    let mut vm = Vm::new();
    vm.set_clock(|| 1234.7);
    let v = vm.eval("Date.now() + ',' + new Date().getTime()").unwrap();
    assert_eq!(vm.display(v), "1234,1234");
}

#[test]
fn map_and_set() {
    assert_eq!(
            run("let m = new Map([[1, 'a'], ['1', 'b']]); m.set(NaN, 'n').set(-0, 'z'); m.get(1) + m.get('1') + m.get(NaN) + m.get(0) + m.size"),
            "abnz4"
        );
    assert_eq!(run("let m = new Map(); let k = {}; m.set(k, 1); m.has(k) + ',' + m.has({}) + ',' + m.delete(k) + ',' + m.delete(k) + ',' + m.size"), "true,false,true,false,0");
    assert_eq!(run("let m = new Map([['a', 1], ['b', 2], ['c', 3]]); let r = []; for (let [k, v] of m) r.push(k + v); r.join()"), "a1,b2,c3");
    assert_eq!(run("let m = new Map([['a', 1], ['b', 2]]); [...m.keys()].join() + [...m.values()].join() + [...m.entries()].join(';')"), "a,b1,2a,1;b,2");
    assert_eq!(run("let m = new Map([['a', 1], ['b', 2], ['c', 3]]); let r = []; for (let [k] of m) { r.push(k); if (k === 'a') { m.delete('b'); m.set('d', 4); } } r.join()"), "a,c,d");
    assert_eq!(run("let s = new Set([1, 2, 2, 3, 1]); s.size + ':' + [...s].join() + s.has(2) + s.add(9).size + s.delete(1) + s.size"), "3:1,2,3true4true3");
    assert_eq!(run("let r = []; new Set(['x', 'y']).forEach((v, k, s) => r.push(v + k + s.size)); r.join()"), "xx2,yy2");
    assert_eq!(
        run("let s = new Set('hello'); [...s].join('') + [...s.entries()][0].join()"),
        "heloh,h"
    );
    assert_eq!(
        run("let m = new Map([[1, 2]]); m.clear(); m.size + ',' + [...m].length"),
        "0,0"
    );
    assert_eq!(run("let m = new Map(); for (let i = 0; i < 200; i++) m.set(i, i); for (let i = 0; i < 195; i++) m.delete(i); m.set('x', 1); [...m.keys()].join()"), "195,196,197,198,199,x");
    assert_eq!(
        run("let r; try { Map(); } catch (e) { r = e instanceof TypeError; } r"),
        "true"
    );
    assert_eq!(
        run("let r; try { new Map([1]); } catch (e) { r = e instanceof TypeError; } r"),
        "true"
    );
}

#[test]
fn weak_collections() {
    assert_eq!(run("let k = {}; let w = new WeakMap([[k, 5]]); w.get(k) + ',' + w.has(k) + ',' + w.has({}) + ',' + w.delete(k) + ',' + w.has(k)"), "5,true,false,true,false");
    assert_eq!(
        run("let r; try { new WeakMap().set(1, 2); } catch (e) { r = e instanceof TypeError; } r"),
        "true"
    );
    assert_eq!(
        run("let k = {}; let s = new WeakSet(); s.add(k); s.has(k) + ',' + s.has({})"),
        "true,false"
    );
    // Entries whose key died are dropped, values stay alive while the key does.
    assert_eq!(
            run("let w = new WeakMap(); let keep = {}; w.set(keep, {n: 7}); for (let i = 0; i < 20000; i++) w.set({i}, {i}); let junk = []; for (let i = 0; i < 20000; i++) junk.push({i}); w.get(keep).n"),
            "7"
        );
}

#[test]
fn json_parse_and_stringify() {
    assert_eq!(
        run(
            r#"let o = JSON.parse('{"a": [1, 2.5, -3e2, true, null], "b": {"c": "x\\ny\\u0041"}}'); o.a.join() + '|' + o.b.c"#
        ),
        "1,2.5,-300,true,|x\nyA"
    );
    assert_eq!(
        run(
            r#"JSON.stringify({a: [1, 'x', null, undefined, () => 1], b: undefined, c: {d: true}})"#
        ),
        r#"{"a":[1,"x",null,null,null],"c":{"d":true}}"#
    );
    assert_eq!(
        run("JSON.stringify({a: [1, 2], b: {}}, null, 2)"),
        "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {}\n}"
    );
    assert_eq!(
        run(r#"JSON.stringify("a\"b\n\u0001")"#),
        r#""a\"b\n\u0001""#
    );
    assert_eq!(
        run("JSON.stringify(NaN) + JSON.stringify(undefined) + JSON.stringify(1/0)"),
        "nullundefinednull"
    );
    assert_eq!(
        run("JSON.stringify({a: 1, b: 2, c: 3}, ['a', 'c'])"),
        r#"{"a":1,"c":3}"#
    );
    assert_eq!(
        run("JSON.stringify({a: 1, b: 2}, (k, v) => typeof v === 'number' ? v * 2 : v)"),
        r#"{"a":2,"b":4}"#
    );
    assert_eq!(
        run("JSON.stringify({d: {toJSON() { return 7; }}})"),
        r#"{"d":7}"#
    );
    assert_eq!(
        run("JSON.parse('[1,2,{\"a\":3}]', (k, v) => typeof v === 'number' ? v + 1 : v).join()")
            .replace("[object Object]", "o"),
        "2,3,o"
    );
    assert_eq!(run("let o = {}; o.self = o; let r; try { JSON.stringify(o); } catch (e) { r = e instanceof TypeError; } r"), "true");
    for bad in ["{", "[1,]", "{'a':1}", "01", "1 2", "\"x", "tru", ""] {
        let src = alloc::format!("let r; try {{ JSON.parse({bad:?}); r = 'ok'; }} catch (e) {{ r = e instanceof SyntaxError; }} r");
        assert_eq!(run(&src), "true", "{bad}");
    }
}

#[test]
fn object_statics() {
    assert_eq!(
        run("let o = {a: 1, b: 2}; Object.values(o).join() + '|' + Object.entries(o).join(';')"),
        "1,2|a,1;b,2"
    );
    assert_eq!(run("Object.assign({a: 1}, {b: 2}, null, {a: 3}).a + Object.keys(Object.assign({}, {x: 1}, {y: 2})).join()"), "3x,y");
    assert_eq!(run("let o = Object.freeze({a: 1}); o.a = 2; o.b = 3; delete o.a; o.a + ',' + o.b + ',' + Object.isFrozen(o)"), "1,undefined,true");
    assert_eq!(
        run("let a = Object.freeze([1, 2]); a[0] = 9; a.length = 0; a.join() + Object.isFrozen(a)"),
        "1,2true"
    );
    assert_eq!(run("let a = Object.freeze([1]); let r; try { a.push(2); } catch (e) { r = e instanceof TypeError; } r"), "true");
    assert_eq!(run("let o = Object.seal({a: 1}); o.a = 5; o.b = 1; delete o.a; o.a + ',' + o.b + ',' + Object.isSealed(o) + Object.isFrozen(o)"), "5,undefined,truefalse");
    assert_eq!(
        run("let o = Object.preventExtensions({}); o.x = 1; Object.isExtensible(o) + '' + o.x"),
        "falseundefined"
    );
    assert_eq!(run("let p = {hi() { return 'hi'; }}; let o = Object.create(p); o.hi() + (Object.getPrototypeOf(o) === p)"), "hitrue");
    assert_eq!(run("Object.create(null).toString === undefined"), "true");
    assert_eq!(
        run("let o = Object.create({}, {x: {value: 5, enumerable: true}}); o.x"),
        "5"
    );
    assert_eq!(run("let o = {}; Object.defineProperty(o, 'x', {value: 1}); o.x = 2; o.x + ',' + Object.keys(o).length + ',' + o.propertyIsEnumerable('x')"), "1,0,false");
    assert_eq!(run("let o = {}; Object.defineProperty(o, 'g', {get() { return 7; }, enumerable: true}); o.g + Object.keys(o).join()"), "7g");
    assert_eq!(run("let o = {}; Object.defineProperty(o, 'x', {value: 1}); let r; try { Object.defineProperty(o, 'x', {value: 2}); } catch (e) { r = e instanceof TypeError; } r"), "true");
    assert_eq!(run("Object.defineProperties({}, {a: {value: 1, enumerable: true}, b: {value: 2, enumerable: true}}).b"), "2");
    assert_eq!(run("Object.getOwnPropertyNames({a: 1, b: 2}).join() + Object.getOwnPropertyNames([5]).join()"), "a,b0,length");
    assert_eq!(run("let d = Object.getOwnPropertyDescriptor({a: 1}, 'a'); d.value + '' + d.writable + d.enumerable + d.configurable"), "1truetruetrue");
    assert_eq!(run("Object.getOwnPropertyDescriptor({}, 'a')"), "undefined");
    assert_eq!(run("Object.fromEntries([['a', 1], ['b', 2]]).b + Object.fromEntries(Object.entries({x: 5})).x"), "7");
    assert_eq!(
        run("Object.is(NaN, NaN) + '' + Object.is(0, -0) + Object.is('a', 'a')"),
        "truefalsetrue"
    );
    assert_eq!(
        run("Object.hasOwn({a: 1}, 'a') + '' + Object.hasOwn({}, 'toString')"),
        "truefalse"
    );
    assert_eq!(run("let a = {}; let b = Object.setPrototypeOf({}, a); a.isPrototypeOf(b) + '' + b.isPrototypeOf(a)"), "truefalse");
    assert_eq!(run("let r; try { Object.setPrototypeOf(Object.prototype, {}); } catch (e) { r = e instanceof TypeError; } r"), "true");
    assert_eq!(run("let g = Object.groupBy([1, 2, 3, 4], x => x % 2 ? 'odd' : 'even'); g.odd.join() + '|' + g.even.join()"), "1,3|2,4");
    assert_eq!(
        run("Object.getPrototypeOf('s') === String.prototype"),
        "true"
    );
    assert_eq!(
        run("Object.keys('ab').length"),
        "error: Uncaught TypeError: Object.keys needs an object"
    );
}

#[test]
fn array_methods() {
    assert_eq!(
        run("let a = [1, 2, 3]; a.shift() + ',' + a.unshift(9, 8) + ',' + a.join('')"),
        "1,4,9823"
    );
    assert_eq!(run("[1, 2, 3, 4].slice(1, 3).join() + '|' + [1, 2, 3].slice(-2).join() + '|' + [1, 2].slice(5).length"), "2,3|2,3|0");
    assert_eq!(run("let a = [1, 2, 3, 4, 5]; let r = a.splice(1, 2, 'x', 'y', 'z'); r.join() + '|' + a.join()"), "2,3|1,x,y,z,4,5");
    assert_eq!(run("let a = [1, 2, 3]; a.splice(1); a.join()"), "1");
    assert_eq!(run("[1].concat([2, 3], 4, [[5]]).length"), "5");
    assert_eq!(
        run("[1, 2, 3].reverse().join() + [3, 1, 2].toReversed().join()"),
        "3,2,12,1,3"
    );
    assert_eq!(
        run("[1, 2, 3, 2].indexOf(2) + [1, 2, 3, 2].lastIndexOf(2) + [1].indexOf(5)"),
        "3"
    );
    assert_eq!(
        run("[1, NaN].includes(NaN) + '' + [1, 2].includes(3) + [1, 2, 3].includes(1, 1)"),
        "truefalsefalse"
    );
    assert_eq!(run("[5, 8, 12].find(x => x > 6) + ',' + [5, 8, 12].findIndex(x => x > 6) + ',' + [5, 8, 12].findLast(x => x < 12) + ',' + [1].find(x => x > 3)"), "8,1,8,undefined");
    assert_eq!(
        run("[1, 2, 3, 4].filter(x => x % 2 == 0).join() + [1, 2, 3].map(x => x * x).join()"),
        "2,41,4,9"
    );
    assert_eq!(
        run("let s = 0; [1, 2, 3].forEach((x, i) => s += x * i); s"),
        "8"
    );
    assert_eq!(run("[1, 2, 3, 4].reduce((a, b) => a + b) + ',' + [1, 2, 3].reduce((a, b) => a + b, 10) + ',' + [[1], [2]].reduceRight((a, b) => a.concat(b)).join()"), "10,16,2,1");
    assert_eq!(
        run("[].reduce((a, b) => a)"),
        "error: Uncaught TypeError: reduce of empty array with no initial value"
    );
    assert_eq!(
        run("[1, 2, 3].some(x => x > 2) + '' + [1, 2, 3].every(x => x > 2) + [].every(x => false)"),
        "truefalsetrue"
    );
    assert_eq!(
        run("[1, 2, 3, 4].fill(0, 1, 3).join() + new Array(3).fill(7).join()"),
        "1,0,0,47,7,7"
    );
    assert_eq!(run("[1, [2, [3, [4]]]].flat().length + ',' + [1, [2, [3, [4]]]].flat(Infinity).join() + ',' + [1, 2].flatMap(x => [x, x * 10]).join()"), "3,1,2,3,4,1,10,2,20");
    assert_eq!(run("[3, 1, 2].sort().join() + [10, 9, 1].sort().join() + [10, 9, 1].sort((a, b) => a - b).join()"), "1,2,31,10,91,9,10");
    assert_eq!(run("let r = [{k: 1, v: 'a'}, {k: 0, v: 'b'}, {k: 1, v: 'c'}, {k: 0, v: 'd'}].sort((x, y) => x.k - y.k).map(o => o.v).join(''); r"), "bdac");
    assert_eq!(run("[3, undefined, 1].sort().join()"), "1,3,");
    assert_eq!(
        run("let a = [3, 1, 2]; let b = a.toSorted(); a.join() + '|' + b.join()"),
        "3,1,2|1,2,3"
    );
    assert_eq!(run("[1, 2, 3].at(-1) + [1, 2, 3].at(5)"), "NaN");
    assert_eq!(
            run("[...[7, 8].keys()].join() + [...[7, 8].values()].join() + [...[7, 8].entries()].join(';')"),
            "0,17,80,7;1,8"
        );
    assert_eq!(run("Array.from('abc').join() + Array.from({length: 3}, (v, i) => i * 2).join() + Array.from([1, 2], x => x + 1).join()"), "a,b,c0,2,42,3");
    assert_eq!(run("Array.from(new Set([1, 1, 2])).join()"), "1,2");
    assert_eq!(run("Array.of(7, 8).length + Array.of(3)[0]"), "5");
    assert_eq!(
        run("Array.from((function*() { yield 1; yield 2; })()).join()"),
        "1,2"
    );
    assert_eq!(run("[1, 2, 3].copyWithin(0, 1).join()"), "2,3,3");
    assert_eq!(
        run("[1, 2, 3].map(x => { throw 'e'; })"),
        "error: Uncaught e"
    );
    assert_eq!(
        run("[1,2,3].filter(1)"),
        "error: Uncaught TypeError: callback is not a function"
    );
}

#[test]
fn string_methods() {
    assert_eq!(
        run("'hello'.charAt(1) + 'hello'.charCodeAt(0) + 'hello'.at(-1)"),
        "e104o"
    );
    assert_eq!(
        run("'hello'.indexOf('l') + 'hello'.lastIndexOf('l') + 'hello'.indexOf('z')"),
        "4"
    );
    assert_eq!(run("'hello'.includes('ell') + '' + 'hello'.startsWith('he') + 'hello'.endsWith('lo') + 'hello'.startsWith('x')"), "truetruetruefalse");
    assert_eq!(
        run("'hello world'.slice(3, 8) + '|' + 'hello'.slice(-3) + '|' + 'hello'.slice(2, -1)"),
        "lo wo|llo|ll"
    );
    assert_eq!(
        run("'hello'.substring(3, 1) + '|' + 'hello'.substr(1, 3) + '|' + 'hello'.substr(-2)"),
        "el|ell|lo"
    );
    assert_eq!(
        run("'Hello'.toUpperCase() + 'Hello'.toLowerCase() + 'stra\\u00dfe'.toUpperCase()"),
        "HELLOhelloSTRASSE"
    );
    assert_eq!(
        run("'  x y  '.trim() + '|' + '  x'.trimStart() + '|' + 'x  '.trimEnd() + '|'"),
        "x y|x|x|"
    );
    assert_eq!(
        run("'5'.padStart(3, '0') + '5'.padEnd(3, 'ab') + 'abc'.padStart(2)"),
        "0055ababc"
    );
    assert_eq!(run("'ab'.repeat(3) + 'x'.repeat(0)"), "ababab");
    assert_eq!(run("'a,b,c'.split(',').length + 'abc'.split('').join('-') + 'a,b,c'.split(',', 2).join('')"), "3a-b-cab");
    assert_eq!(
        run("'abc'.split().length + 'a--b'.split('--').join('+')"),
        "1a+b"
    );
    assert_eq!(run("'a'.concat('b', 1, null)"), "ab1null");
    assert_eq!(
        run("'aXbXc'.replace('X', '-') + 'aXbXc'.replaceAll('X', '-')"),
        "a-bXca-b-c"
    );
    assert_eq!(
        run("'abc'.replace('b', m => m.toUpperCase() + '!')"),
        "aB!c"
    );
    assert_eq!(run("'abc'.replace('b', '[$&|$`|$\\'|$$]')"), "a[b|a|c|$]c");
    assert_eq!(
        run("'a'.localeCompare('b') + 'b'.localeCompare('a') + 'a'.localeCompare('a')"),
        "0"
    );
    assert_eq!(
        run("String(12) + String(null) + String(undefined) + String([1, 2]) + String()"),
        "12nullundefined1,2"
    );
    assert_eq!(
        run("String.fromCharCode(72, 105) + String.fromCodePoint(128512).length"),
        "Hi2"
    );
    assert_eq!(run("'\u{1F600}'.codePointAt(0)"), "128512");
    assert_eq!(run("'abc'.length + 'abc'[1]"), "3b");
    assert_eq!(run("(5).toString().padStart(3, '0')"), "005");
    assert_eq!(
        run("''.padStart(1e9)"),
        "error: Uncaught RangeError: string too long"
    );
    assert_eq!(
        run("'x'.repeat(-1)"),
        "error: Uncaught RangeError: invalid repeat count"
    );
}

#[test]
fn math_object() {
    assert_eq!(
        run("Math.floor(2.7) + Math.ceil(2.1) + Math.round(2.5) + Math.trunc(-2.7)"),
        "6"
    );
    assert_eq!(run("Math.max(1, 5, 3) + Math.min(4, 2)"), "7");
    assert_eq!(run("Math.max()"), "-Infinity");
    assert_eq!(run("Math.max(1, NaN)"), "NaN");
    assert_eq!(run("Math.sqrt(144) + Math.abs(-3) + Math.pow(2, 8)"), "271");
    assert_eq!(run("Math.pow(2, 0.5) === Math.SQRT2"), "true");
    assert_eq!(run("2 ** 0.5 === Math.SQRT2"), "true");
    assert_eq!(run("Math.hypot(3, 4)"), "5");
    assert_eq!(run("Math.sign(-5) + Math.sign(0) + Math.sign(9)"), "0");
    assert_eq!(run("Math.log2(1024) + Math.log10(1000)"), "13");
    assert_eq!(run("Math.sin(0) + Math.cos(0)"), "1");
    assert_eq!(run("Math.atan2(1, 1) === Math.PI / 4"), "true");
    assert_eq!(run("let r = Math.random(); r >= 0 && r < 1"), "true");
    assert_eq!(run("Math.imul(65536, 65536) + Math.clz32(1)"), "31");
    assert_eq!(run("typeof Math.PI"), "number");
}

#[test]
fn number_functions() {
    assert_eq!(run("Number('42') + Number('') + Number(true)"), "43");
    assert_eq!(run("Number()"), "0");
    assert_eq!(
        run("Number.isInteger(5) + '' + Number.isInteger(5.5) + Number.isInteger('5')"),
        "truefalsefalse"
    );
    assert_eq!(
        run("Number.isNaN(NaN) + '' + Number.isNaN('x') + isNaN('x')"),
        "truefalsetrue"
    );
    assert_eq!(run("Number.MAX_SAFE_INTEGER"), "9007199254740991");
    assert_eq!(run("Number.EPSILON > 0"), "true");
    assert_eq!(
        run("parseInt('42px') + parseInt('0x1f') + parseInt('101', 2)"),
        "78"
    );
    assert_eq!(run("parseInt('abc')"), "NaN");
    assert_eq!(run("parseInt('  -7 ')"), "-7");
    assert_eq!(
        run("parseFloat('3.14abc') + parseFloat('.5') + parseFloat('1e3x')"),
        "1003.64"
    );
    assert_eq!(run("parseFloat('x')"), "NaN");
    assert_eq!(
        run("(255).toString(16) + (255).toString(2) + (0.5).toString(2)"),
        "ff111111110.1"
    );
    assert_eq!(run("(-255).toString(36)"), "-73");
    assert_eq!(run("(1.005).toFixed(2) + ',' + (1.45).toFixed(1) + ',' + (2.5).toFixed(0) + ',' + (-2.5).toFixed(0)"), "1.00,1.4,3,-3");
    assert_eq!(run("(0).toFixed(2) + ',' + (123.456).toFixed(1) + ',' + (0.000001).toFixed(7) + ',' + (-0.0001).toFixed(2)"), "0.00,123.5,0.0000010,0.00");
    assert_eq!(run("(1e21).toFixed(2)"), "1e+21");
    assert_eq!(run("(123.456).toPrecision(4) + ',' + (0.00001234).toPrecision(2) + ',' + (123456).toPrecision(2)"), "123.5,0.000012,1.2e+5");
    assert_eq!(
        run("(12345).toExponential(2) + ',' + (0.5).toExponential()"),
        "1.23e+4,5e-1"
    );
    assert_eq!(run("(5).toString() + true.toString()"), "5true");
    assert_eq!(
        run("Boolean(0) + '' + Boolean('x') + Boolean([])"),
        "falsetruetrue"
    );
    assert_eq!(run("isFinite('12') + '' + isFinite(Infinity)"), "truefalse");
}

#[test]
fn promises() {
    assert_eq!(
        run_async("out.push(1); Promise.resolve(2).then(v => out.push(v)); out.push(3);"),
        "1,3,2"
    );
    assert_eq!(
        run_async("new Promise((res) => res(5)).then(v => v + 1).then(v => out.push(v));"),
        "6"
    );
    assert_eq!(
        run_async("Promise.reject('e').catch(e => out.push('c' + e));"),
        "ce"
    );
    assert_eq!(
        run_async("new Promise(() => { throw 'x'; }).catch(e => out.push(e));"),
        "x"
    );
    assert_eq!(run_async("Promise.resolve(1).then(v => { throw 'bad'; }).then(() => out.push('no'), e => out.push(e));"), "bad");
    assert_eq!(
        run_async("Promise.resolve(1).finally(() => out.push('f')).then(v => out.push(v));"),
        "f,1"
    );
    assert_eq!(
        run_async("Promise.resolve(1).then(() => Promise.resolve(7)).then(v => out.push(v));"),
        "7"
    );
    assert_eq!(run_async("let t = { then(res) { res('thenable'); } }; Promise.resolve(t).then(v => out.push(v));"), "thenable");
    assert_eq!(run_async("Promise.all([1, Promise.resolve(2), new Promise(r => r(3))]).then(v => out.push(v.join('+')));"), "1+2+3");
    assert_eq!(
        run_async("Promise.all([1, Promise.reject('no')]).catch(e => out.push(e));"),
        "no"
    );
    assert_eq!(
        run_async("Promise.all([]).then(v => out.push(v.length));"),
        "0"
    );
    assert_eq!(run_async("Promise.race([new Promise(() => {}), Promise.resolve('first')]).then(v => out.push(v));"), "first");
    assert_eq!(run_async("Promise.allSettled([1, Promise.reject('r')]).then(v => out.push(v[0].status + v[1].reason));"), "fulfilledr");
    assert_eq!(
        run_async("queueMicrotask(() => out.push('m')); out.push('s');"),
        "s,m"
    );
    assert_eq!(run_async("let p = new Promise(r => r(1)); p.then(v => out.push('a' + v)); p.then(v => out.push('b' + v));"), "a1,b1");
    assert_eq!(
        run_async("let r; new Promise((a, b) => { a(1); a(2); b(3); }).then(v => out.push(v));"),
        "1"
    );
    assert_eq!(run_async("let p = new Promise(r => r()); let d = p.then(() => d); d.catch(e => out.push(e instanceof TypeError));"), "true");
    assert_eq!(
        run("Promise(function () {})"),
        "error: Uncaught TypeError: Promise constructor cannot be invoked without new"
    );
}

#[test]
fn promises_survive_collection() {
    let mut vm = Vm::new();
    vm.eval(
            "globalThis.total = 0; async function f(i) { let s = 'x' + i; let o = {a: [i, s]}; await null; await new Promise(r => r(o)); return s + 'y'; } \
             for (let i = 0; i < 20000; i++) { f(i).then(v => { total += v.length; }); } \
             Promise.all([1, 2, 3].map ? [] : []).then(() => {});",
        )
        .unwrap();
    vm.run_jobs().unwrap();
    let v = vm.eval("total").unwrap();
    assert_eq!(vm.display(v), "128890");
}

#[test]
fn async_functions() {
    assert_eq!(
        run_async("async function f() { return 4; } f().then(v => out.push(v));"),
        "4"
    );
    assert_eq!(run_async("async function f() { out.push('in'); await null; out.push('after'); } f(); out.push('out');"), "in,out,after");
    assert_eq!(run_async("async function f() { let a = await Promise.resolve(1); let b = await 2; return a + b; } f().then(v => out.push(v));"), "3");
    assert_eq!(
        run_async("async function f() { throw 'oops'; } f().catch(e => out.push(e));"),
        "oops"
    );
    assert_eq!(run_async("async function f() { try { await Promise.reject('r'); } catch (e) { return 'caught ' + e; } } f().then(v => out.push(v));"), "caught r");
    assert_eq!(run_async("async function g() { return 1; } async function f() { return (await g()) + (await g()); } f().then(v => out.push(v));"), "2");
    assert_eq!(
        run_async("let f = async (x) => x * 2; f(4).then(v => out.push(v));"),
        "8"
    );
    assert_eq!(
        run_async("let f = async x => await x + 1; f(1).then(v => out.push(v));"),
        "2"
    );
    assert_eq!(
        run_async(
            "let o = { async m(a) { return this.k + a; }, k: 10 }; o.m(1).then(v => out.push(v));"
        ),
        "11"
    );
    assert_eq!(run_async("class C { async m() { return 'c'; } static async s() { return 's'; } } new C().m().then(v => out.push(v)); C.s().then(v => out.push(v));"), "c,s");
    assert_eq!(
        run_async("async function f() { for (const p of [1, 2, 3]) { out.push(await p); } } f();"),
        "1,2,3"
    );
    assert_eq!(run_async("async function f(n) { if (n == 0) return 0; return n + await f(n - 1); } f(5).then(v => out.push(v));"), "15");
    assert_eq!(run_async("let async = 5; out.push(async);"), "5");
    assert_eq!(
        run_async("function f() { let await = 3; return await; } out.push(f());"),
        "3"
    );
    assert!(run("function f() { await 1; }").starts_with("error"));
    assert_eq!(run_async("async function f() { await new Promise(() => {}); out.push('never'); } f(); out.push('done');"), "done");
}

#[test]
fn generators() {
    assert_eq!(run("function* g() { yield 1; yield 2; return 3; } let it = g(); let a = it.next(); let b = it.next(); let c = it.next(); let d = it.next(); a.value + '' + b.value + c.value + c.done + d.done"), "123truetrue");
    assert_eq!(
        run("function* g() { yield 1; yield 2; yield 3; } [...g()].join()"),
        "1,2,3"
    );
    assert_eq!(
        run("function* g() { yield 1; yield 2; } let s = 0; for (const v of g()) s += v; s"),
        "3"
    );
    assert_eq!(run("function* g() { let x = yield 1; let y = yield x + 1; return x + y; } let it = g(); it.next(); let a = it.next(10).value; let r = it.next(5); a + ':' + r.value + r.done"), "11:15true");
    assert_eq!(run("function* nat() { let i = 0; while (true) yield i++; } let t = 0; for (const n of nat()) { if (n > 4) break; t += n; } t"), "10");
    assert_eq!(run("function* a() { yield 1; yield 2; } function* b() { yield 0; yield* a(); yield 3; } [...b()].join()"), "0,1,2,3");
    assert_eq!(
        run("function* g() { yield* [7, 8]; } [...g()].join()"),
        "7,8"
    );
    assert_eq!(
        run("function* g(a, b = 2) { yield a + b; yield arguments.length; } [...g(1)].join()"),
        "3,1"
    );
    assert_eq!(run("function* g() { try { yield 1; yield 2; } catch (e) { yield 'caught ' + e; } } let it = g(); it.next(); it.throw('x').value"), "caught x");
    assert_eq!(run("function* g() { try { yield 1; } finally { } } let it = g(); it.next(); let r = it.return(9); r.value + '' + r.done + it.next().done"), "9truetrue");
    assert_eq!(
        run("let o = { *g() { yield this.k; }, k: 5 }; [...o.g()].join()"),
        "5"
    );
    assert_eq!(
        run("class C { *[Symbol.iterator]() { yield 1; yield 2; } } [...new C()].join()"),
        "1,2"
    );
    assert_eq!(
        run("function* g() { yield 1; } let it = g(); it === it[Symbol.iterator]()"),
        "true"
    );
    assert_eq!(run("function* g() { throw new Error('boom'); } let r; try { g().next(); } catch (e) { r = e.message; } r"), "boom");
    assert_eq!(run("function* g() { let it = g2; yield it.next().value; } let g2 = g(); let r; try { g2.next(); } catch (e) { r = e instanceof TypeError; } r"), "true");
    assert_eq!(run("function* fibs() { let [a, b] = [0, 1]; for (;;) { yield a; [a, b] = [b, a + b]; } } let out = []; for (const f of fibs()) { if (out.length == 8) break; out.push(f); } out.join()"), "0,1,1,2,3,5,8,13");
    assert_eq!(
        run("function f() { yield 1; }"),
        "error: SyntaxError yield outside of a generator"
    );
}

#[test]
fn arguments_object() {
    assert_eq!(
        run("function f() { return arguments.length; } f(1, 2, 3)"),
        "3"
    );
    assert_eq!(
        run("function f(a) { return arguments[1] + a; } f(1, 2)"),
        "3"
    );
    assert_eq!(
        run("function f(a, ...r) { return arguments.length + r.length; } f(1, 2, 3)"),
        "5"
    );
    assert_eq!(
        run("function f() { let s = 0; for (const v of arguments) s += v; return s; } f(1, 2, 3)"),
        "6"
    );
    assert_eq!(
        run("function f() { return (() => arguments.length)(); } f(4, 5)"),
        "2"
    );
    assert_eq!(
        run("function f({a}, b) { return arguments.length + a + b; } f({a: 1}, 2)"),
        "5"
    );
    assert_eq!(
        run("function f() { return typeof arguments; } f()"),
        "object"
    );
}

#[test]
fn symbols_and_iterators() {
    assert_eq!(run("typeof Symbol()"), "symbol");
    assert_eq!(
        run("let a = Symbol('x'), b = Symbol('x'); a === b"),
        "false"
    );
    assert_eq!(run("let s = Symbol(); let o = {[s]: 5}; o[s]"), "5");
    assert_eq!(
            run("let it = { [Symbol.iterator]() { let i = 0; return { next() { i++; return i > 3 ? {done: true} : {value: i * 10, done: false}; } }; } }; let s = 0; for (const v of it) s += v; s"),
            "60"
        );
    assert_eq!(
            run("let it = { [Symbol.iterator]() { let i = 0; return { next() { i++; return {value: i, done: i > 3}; } }; } }; [...it].join()"),
            "1,2,3"
        );
    assert_eq!(
            run("let it = { [Symbol.iterator]() { let i = 0; return { next() { i++; return {value: i, done: i > 5}; } }; } }; let [a, b, ...r] = it; a + b + r.length"),
            "6"
        );
    assert_eq!(
            run("class R { constructor(n) { this.n = n; } [Symbol.iterator]() { let i = 0, n = this.n; return { next: () => ({ value: i, done: i++ >= n }) }; } } let t = 0; for (const v of new R(4)) t += v; t"),
            "6"
        );
    assert_eq!(
        run("for (const v of {}) ;"),
        "error: Uncaught TypeError: value is not iterable"
    );
    assert_eq!(
            run("let it = { [Symbol.iterator]() { return { next() { throw new Error('stop'); } }; } }; let r; try { for (const v of it) ; } catch (e) { r = e.message; } r"),
            "stop"
        );
}

#[test]
fn destructuring() {
    assert_eq!(run("let [a, b] = [1, 2]; a + b"), "3");
    assert_eq!(
        run("let [a, , c = 9, ...r] = [1, 2, undefined, 4, 5]; a + c + r.length"),
        "12"
    );
    assert_eq!(
        run("const {x, y: z = 5, ...rest} = {x: 1, p: 2, q: 3}; x + z + Object.keys(rest).length"),
        "8"
    );
    assert_eq!(run("let a = 1, b = 2; [a, b] = [b, a]; a * 10 + b"), "21");
    assert_eq!(
        run("let o = {}; ({a: o.p, b: o['q']} = {a: 1, b: 2}); o.p + o.q"),
        "3"
    );
    assert_eq!(
        run("function f({a, b = 2}, [c]) { return a + b + c; } f({a: 1}, [10])"),
        "13"
    );
    assert_eq!(run("var {k} = {k: 4}; k"), "4");
    assert_eq!(run("let {a: {b}} = {a: {b: 7}}; b"), "7");
    assert_eq!(run("let [x, y] = 'hi'; x + y"), "hi");
    assert_eq!(run("let fs = []; for (const [i, v] of [[0, 'a'], [1, 'b']]) fs.push(() => i + v); fs[0]() + fs[1]()"), "0a1b");
    assert_eq!(
        run("let r = 'ok'; try { let {a} = null; } catch (e) { r = e instanceof TypeError; } r"),
        "true"
    );
    assert_eq!(
        run("let [a] = 5"),
        "error: Uncaught TypeError: value is not iterable"
    );
}

#[test]
fn for_of_and_for_in() {
    assert_eq!(run("let s = 0; for (const v of [1, 2, 3]) s += v; s"), "6");
    assert_eq!(run("let s = ''; for (let c of 'abc') s = c + s; s"), "cba");
    assert_eq!(
        run("let s = ''; for (const c of 'a\u{1F600}b') s += '|'; s.length"),
        "3"
    );
    assert_eq!(
        run("let k = []; for (const i in {a: 1, b: 2}) k.push(i); k.join()"),
        "a,b"
    );
    assert_eq!(
        run("let k = []; for (const i in [5, 6]) k.push(i); k.join()"),
        "0,1"
    );
    assert_eq!(run("function P() { this.own = 1; } P.prototype.inh = 2; let k = []; for (const i in new P()) k.push(i); k.join()"), "own,inh");
    assert_eq!(run("let n = 0; for (const v of [1, 2, 3, 4]) { if (v == 2) continue; if (v == 4) break; n += v; } n"), "4");
    assert_eq!(run("let x; for (x of [7, 8]); x"), "8");
    assert_eq!(run("var t = 0; for (var v of [1, 2]) t += v; t + v"), "5");
    assert_eq!(
        run("let a = [1, 2]; let n = 0; for (const v of a) { if (n < 3) a.push(v); n++; } n"),
        "5"
    );
    assert_eq!(
        run("for (const v of 5) ;"),
        "error: Uncaught TypeError: value is not iterable"
    );
    assert_eq!(run("let n = 0; outer: for (const a of [1, 2]) { for (const b of [1, 2]) { if (b == 2) continue outer; n++; } } n"), "2");
}

#[test]
fn template_literals() {
    assert_eq!(run("`abc`"), "abc");
    assert_eq!(run("let a = 2; `a=${a} b=${a + 1}!`"), "a=2 b=3!");
    assert_eq!(run("`${1}${2}${3}`"), "123");
    assert_eq!(run("`x${`y${1 + 1}z`}w`"), "xy2zw");
    assert_eq!(run("let o = {a: 'q'}; `${o.a}${{}.x}`"), "qundefined");
    assert_eq!(run("let s = 'a'; s = `${s}${s}`; s"), "aa");
    assert_eq!(run("`line1\nline2`.length"), "11");
    assert_eq!(run("`${'}'}`"), "}");
    assert_eq!(run("function f() { return `n${[1,2].length}`; } f()"), "n2");
}

#[test]
fn deeply_nested_templates_are_an_error() {
    let source = format!("{}1{}", "`${".repeat(5000), "}`".repeat(5000));
    assert!(run(&source).starts_with("error"));
    let unterminated = "`${".repeat(5000);
    assert!(run(&unterminated).starts_with("error"));
}

#[test]
fn switch_statements() {
    let f = "function f(x) { let r = ''; switch (x) { case 1: r += 'a'; case 2: r += 'b'; break; case 3: { r += 'c'; break; } default: r += 'd'; case 9: r += 'e'; } return r; } ";
    assert_eq!(run(&format!("{f} f(1)")), "ab");
    assert_eq!(run(&format!("{f} f(2)")), "b");
    assert_eq!(run(&format!("{f} f(3)")), "c");
    assert_eq!(run(&format!("{f} f(4)")), "de");
    assert_eq!(run(&format!("{f} f(9)")), "e");
    assert_eq!(
        run("switch ('1') { case 1: 'num'; break; default: 'dflt' }"),
        "dflt"
    );
    assert_eq!(
            run("let n = 0; for (let i = 0; i < 5; i++) { switch (i) { case 1: continue; case 3: break; default: n += 10; } n += 1; } n"),
            "34"
        );
    assert_eq!(
        run("let r = 0; out: for (;;) { switch (1) { case 1: break out; } r = 1; } r"),
        "0"
    );
    assert_eq!(
        run("function g(x) { switch (x) { case 1: let y = 5; return y; } return 0; } g(1) + g(2)"),
        "5"
    );
    assert_eq!(run("switch (3) {}  7"), "7");
}

#[test]
fn private_class_members() {
    assert_eq!(
            run("class C { #n = 5; get() { return this.#n; } inc() { this.#n++; this.#n += 2; return this.#n; } } let c = new C(); c.inc() + ',' + c.get()"),
            "8,8"
        );
    // Private names are invisible from the outside.
    assert_eq!(
            run("class C { #n = 1; pub = 2; } let c = new C(); Object.keys(c).join() + JSON.stringify(c) + Object.getOwnPropertyNames(c).join()"),
            "pub{\"pub\":2}pub"
        );
    // Private methods, accessors and static members.
    assert_eq!(
            run("class C { #m() { return 3; } get #v() { return 4; } set #v(x) { this.w = x; } static #s = 6; static #sm() { return C.#s; } t() { this.#v = 9; return this.#m() + this.#v + C.#sm() + this.w; } } new C().t()"),
            "22"
        );
    // Fields see each other and the constructor arguments are not required.
    assert_eq!(
        run("class C { #a = 1; #b = this.#a + 1; r() { return this.#b; } } new C().r()"),
        "2"
    );
    // Brand checks.
    assert_eq!(
            run("class C { #n = 1; static read(o) { return o.#n; } static has(o) { return #n in o; } } let r = []; r.push(C.has(new C()), C.has({})); try { C.read({}); } catch (e) { r.push(e instanceof TypeError); } r.join()"),
            "true,false,true"
        );
    // A method cannot be assigned and each class evaluation has its own names.
    assert_eq!(
            run("class C { #m() {} f() { this.#m = 1; } } let r; try { new C().f(); } catch (e) { r = e instanceof TypeError; } r"),
            "true"
        );
    assert_eq!(
            run("function make() { return class { #x = 1; static get(o) { return o.#x; } }; } let A = make(), B = make(); let r; try { A.get(new B()); } catch (e) { r = 'no'; } r"),
            "no"
        );
    // Inheritance and nested closures.
    assert_eq!(
            run("class A { #p = 1; getP() { return (() => this.#p)(); } } class B extends A { #q = 2; sum() { return this.getP() + this.#q; } } new B().sum()"),
            "3"
        );
    assert_eq!(
        run("class C { #n = 1; } let c = Object.freeze(new C()); 'ok'"),
        "ok"
    );
}

#[test]
fn class_static_blocks_and_inner_name() {
    assert_eq!(
            run("let log = []; class C { static a = log.push('a'); static { log.push('b'); C.x = 7; } static c = log.push('c'); } log.join() + C.x"),
            "a,b,c7"
        );
    assert_eq!(
            run("let o = class Inner { who() { return Inner.name + typeof Inner; } }; new o().who() + typeof Inner"),
            "Innerfunctionundefined"
        );
    assert_eq!(
            run("class A { static make() { return new A(); } } let B = A; A = null; B.make() instanceof B"),
            "true"
        );
}

#[test]
fn class_native_parents_and_scoping() {
    assert_eq!(
            run("class L extends Array { sum() { return this.reduce((a, b) => a + b, 0); } } let l = new L(); l.push(1, 2, 3); l.sum() + ',' + l.length + ',' + Array.isArray(l) + ',' + (l instanceof L)"),
            "6,3,true,true"
        );
    assert_eq!(
            run("class M extends Map { n() { return this.size; } } let m = new M(); m.set(1, 2); m.n() + ',' + (m instanceof Map)"),
            "1,true"
        );
    // Field initializers do not see the constructor parameters.
    assert_eq!(
            run("let x = 5; class A { f = x; constructor(x) { this.g = x; } } new A(9).f + ',' + new A(9).g"),
            "5,9"
        );
    assert_eq!(
        run("function f(a, b) {} f.name + f.length + (class K {}).name"),
        "f2K"
    );
}

#[test]
fn iterators_are_closed_on_early_exit() {
    let setup = "let log = []; function mk(n) { let i = 0; return { [Symbol.iterator]() { return this; }, next() { return i < n ? { value: i++, done: false } : { value: undefined, done: true }; }, return() { log.push('closed'); return {}; } }; } ";
    let run_log = |body: &str| run(&format!("{setup}{body} log.join()"));
    // Break, return, throw and an outer continue close the iterator.
    assert_eq!(
        run_log("for (let x of mk(5)) { if (x == 1) break; }"),
        "closed"
    );
    assert_eq!(
        run_log("function f() { for (let x of mk(5)) { return x; } } f();"),
        "closed"
    );
    assert_eq!(
        run_log("try { for (let x of mk(5)) { throw 1; } } catch (e) {}"),
        "closed"
    );
    assert_eq!(
        run_log("outer: for (let a of [1, 2]) { for (let x of mk(5)) { continue outer; } }"),
        "closed,closed"
    );
    // Normal completion and continue do not close.
    assert_eq!(
        run_log("for (let x of mk(3)) { if (x == 1) continue; }"),
        ""
    );
    // An error from return replaces a break but not a throw.
    assert_eq!(
            run("let it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { throw 'late'; } }; let r; try { for (let x of it) { break; } } catch (e) { r = e; } try { for (let x of it) { throw 'first'; } } catch (e) { r += e; } r"),
            "latefirst"
        );
    // Destructuring closes an iterator it did not exhaust.
    assert_eq!(run_log("let [a, b] = mk(5);"), "closed");
    assert_eq!(run_log("let [a, ...rest] = mk(3);"), "");
    assert_eq!(run_log("let [a, b, c, d] = mk(2);"), "");
    // Generators run their finally blocks when closed by a loop.
    assert_eq!(
            run("let log = []; function* g() { try { yield 1; yield 2; } finally { log.push('fin'); } } for (let x of g()) { break; } log.join()"),
            "fin"
        );
}

#[test]
fn generator_return_and_delegation() {
    assert_eq!(
            run("let log = []; function* g() { try { yield 1; yield 2; } finally { log.push('f'); } } let i = g(); i.next(); let r = i.return(9); log.join() + JSON.stringify(r) + JSON.stringify(i.next())"),
            "f{\"value\":9,\"done\":true}{\"done\":true}"
        );
    // A finally block can override the return value.
    assert_eq!(
            run("function* g() { try { yield 1; } finally { return 7; } } let i = g(); i.next(); i.return(5).value"),
            "7"
        );
    // Returning from an outer generator closes the inner one first.
    assert_eq!(
            run("let log = []; function* a() { try { yield 1; } finally { log.push('a'); } } function* b() { try { yield* a(); } finally { log.push('b'); } } let i = b(); i.next(); i.return(0); log.join()"),
            "a,b"
        );
    // Sent values reach the inner generator and its return value is the result.
    assert_eq!(
            run("function* a() { let s = yield 1; return s + '!'; } function* b() { let r = yield* a(); yield r; } let i = b(); i.next(); i.next('x').value"),
            "x!"
        );
    assert_eq!(
            run("function* o2() { yield 9; return 'R'; } function* o() { yield* [1, 2]; yield* 'ab'; let r = yield* o2(); yield r; } [...o()].join()"),
            "1,2,a,b,9,R"
        );
}

#[test]
fn catch_parameter_patterns() {
    assert_eq!(
            run("let r; try { throw { a: 1, b: [2, 3] }; } catch ({ a, b: [x, y] }) { r = a + x + y; } r"),
            "6"
        );
    assert_eq!(
        run("let r; try { throw [5, 6]; } catch ([p, q = 1]) { r = p + q; } r"),
        "11"
    );
}

#[test]
fn async_generators_and_for_await() {
    assert_eq!(
            run_async("async function* g() { yield 1; let x = await Promise.resolve(2); yield x; return 3; } (async () => { for await (const v of g()) out.push(v); out.push('end'); })();"),
            "1,2,end"
        );
    // Manual driving: results are promises of iterator results.
    assert_eq!(
            run_async("async function* g() { let a = yield 1; out.push('got' + a); return 'r'; } let it = g(); it.next().then(r => out.push(r.value + ':' + r.done)); it.next('A').then(r => out.push(r.value + ':' + r.done)); it.next().then(r => out.push(String(r.value) + ':' + r.done));"),
            "gotA,1:false,r:true,undefined:true"
        );
    // for await over sync iterables awaits each value.
    assert_eq!(
            run_async("(async () => { for await (const v of [Promise.resolve('a'), 'b']) out.push(v); for await (const c of 'xy') out.push(c); })();"),
            "a,b,x,y"
        );
    // Errors, return and early exit.
    assert_eq!(
            run_async("async function* g() { try { yield 1; yield 2; } finally { out.push('fin'); } } (async () => { for await (const v of g()) { out.push(v); break; } })();"),
            "1,fin"
        );
    assert_eq!(
            run_async("async function* g() { yield 1; throw new Error('boom'); } (async () => { try { for await (const v of g()) out.push(v); } catch (e) { out.push(e.message); } })();"),
            "1,boom"
        );
    assert_eq!(
            run_async("let o = { async *items() { yield 'a'; yield 'b'; } }; class C { static async *s() { yield 'c'; } } (async () => { for await (const v of o.items()) out.push(v); for await (const v of C.s()) out.push(v); })();"),
            "a,b,c"
        );
    // A custom async iterator.
    assert_eq!(
            run_async("let it = { [Symbol.asyncIterator]() { let i = 0; return { next() { return Promise.resolve({ value: i, done: i++ >= 2 }); } }; } }; (async () => { for await (const v of it) out.push(v); })();"),
            "0,1"
        );
    // Requests are queued while the generator is busy.
    assert_eq!(
            run_async("async function* g() { out.push('s'); await null; yield 1; await null; yield 2; } let it = g(); Promise.all([it.next(), it.next(), it.next()]).then(rs => out.push(rs.map(r => r.done).join('')));"),
            "s,falsefalsetrue"
        );
}

#[test]
fn unhandled_rejections_are_reported() {
    let mut vm = Vm::new();
    vm.eval("async function f() { throw 'lost'; } f(); Promise.reject('also'); let ok = Promise.reject('fine'); ok.catch(() => {}); (async () => { try { await Promise.reject('caught'); } catch (e) {} })();")
            .unwrap();
    vm.run_jobs().unwrap();
    assert_eq!(vm.take_unhandled_rejections(), ["lost", "also"]);
    // Reported once, and a handler attached later clears a rejection.
    assert!(vm.take_unhandled_rejections().is_empty());
    vm.eval("globalThis.p = Promise.reject('late');").unwrap();
    vm.run_jobs().unwrap();
    vm.eval("p.catch(() => {});").unwrap();
    vm.run_jobs().unwrap();
    assert!(vm.take_unhandled_rejections().is_empty());
}

#[test]
fn async_generators_survive_collection() {
    assert_eq!(
            run_async("async function* g() { for (let i = 0; i < 300; i++) { let junk = []; for (let j = 0; j < 50; j++) junk.push({ a: 'x' + j }); await null; yield junk.length + i; } } (async () => { let sum = 0; for await (const v of g()) sum += v; out.push(sum); })(); let it = g(); let ps = []; for (let i = 0; i < 5; i++) ps.push(it.next()); Promise.all(ps).then(rs => out.push(rs.map(r => r.value).join('/')));"),
            "50/51/52/53/54,59850"
        );
}

#[test]
fn tagged_templates() {
    assert_eq!(
            run("function tag(s, ...v) { return s.length + ':' + s.join('|') + ':' + s.raw.join('|') + ':' + v.join(','); } tag`a${1}b\\n${2}c`"),
            "3:a|b\n|c:a|b\\n|c:1,2"
        );
    assert_eq!(
        run("let o = { k: 'K', t(s, x) { return this.k + s[0] + x; } }; o.t`p${5}`"),
        "Kp5"
    );
    assert_eq!(run("String.raw`a\\nb${1}c`"), "a\\nb1c");
    assert_eq!(run("let f = x => x; f`z`.length + f`y`[0]"), "1y");
    assert_eq!(run("(s => s.raw[0])`\\u0041`"), "\\u0041");
    assert_eq!(run("`line1\nline2`.length"), "11");
}

#[test]
fn well_known_symbols() {
    assert_eq!(
            run("let o = { [Symbol.toPrimitive](hint) { return hint === 'number' ? 42 : hint; } }; (+o) + ',' + `${o}` + ',' + (o + '')"),
            "42,string,default"
        );
    assert_eq!(
            run("class Even { static [Symbol.hasInstance](n) { return n % 2 === 0; } } (4 instanceof Even) + ',' + (3 instanceof Even)"),
            "true,false"
        );
    assert_eq!(
            run("class T { get [Symbol.toStringTag]() { return 'Tagged'; } } [String(new T()), Object.prototype.toString.call(new Map()), Object.prototype.toString.call([]), Object.prototype.toString.call(null), Object.prototype.toString.call(() => 1), Object.prototype.toString.call(new T())].join()"),
            "[object Tagged],[object Map],[object Array],[object Null],[object Function],[object Tagged]"
        );
    assert_eq!(
        run("typeof Symbol.toPrimitive + String(Symbol.hasInstance)"),
        "symbolSymbol(Symbol.hasInstance)"
    );
}

#[test]
fn console_writes_to_the_host() {
    use std::sync::Mutex;
    static LINES: Mutex<String> = Mutex::new(String::new());
    fn sink(text: &str) {
        LINES.lock().unwrap().push_str(text);
    }
    let mut vm = Vm::new();
    vm.set_output(sink);
    vm.eval("console.log('a', 1, true, null, undefined); console.log([1, 'x', [2, [3, [4]]]], { a: 1, b: { c: 'd' }, f() {} }); console.log(new Map([[1, 'a']]), new Set([1, 2]), new Error('bad'), class K {}, () => 1); let o = { n: 1 }; o.self = o; console.error(o, Symbol('s'));").unwrap();
    let got = LINES.lock().unwrap().clone();
    assert_eq!(
        got,
        "a 1 true null undefined\n\
             [ 1, 'x', [ 2, [ 3, [Array] ] ] ] { a: 1, b: { c: 'd' }, f: [Function: f] }\n\
             Map(1) { 1 => 'a' } Set(2) { 1, 2 } Error: bad [class K] [Function (anonymous)]\n\
             { n: 1, self: [Circular] } Symbol(s)\n"
    );
}

#[test]
fn timers_run_when_the_host_asks() {
    use core::sync::atomic::{AtomicU64, Ordering};
    static NOW: AtomicU64 = AtomicU64::new(0);
    fn now() -> f64 {
        NOW.load(Ordering::Relaxed) as f64
    }
    let mut vm = Vm::new();
    vm.set_monotonic(now);
    vm.eval("globalThis.out = []; setTimeout((a, b) => out.push('t' + a + b), 10, 1, 2); let n = 0; globalThis.iv = setInterval(() => { out.push('i'); if (++n == 3) clearInterval(iv); }, 5); let gone = setTimeout(() => out.push('never'), 7); clearTimeout(gone); setTimeout(() => Promise.resolve().then(() => out.push('micro')), 1);").unwrap();
    assert_eq!(vm.run_timers().unwrap(), Some(1.0));
    let mut steps = 0;
    while let Some(wait) = vm.run_timers().unwrap() {
        NOW.fetch_add(wait.max(1.0) as u64, Ordering::Relaxed);
        steps += 1;
        assert!(steps < 20);
    }
    let out = vm.eval("out.join()").unwrap();
    assert_eq!(vm.display(out), "micro,i,t12,i,i");
    assert!(!vm.has_timers());
    // A throwing callback is reported and the machine goes on.
    vm.eval("setTimeout(() => { throw new Error('late'); }, 1);")
        .unwrap();
    NOW.fetch_add(5, Ordering::Relaxed);
    assert_eq!(vm.run_timers().unwrap(), None);
}

#[test]
fn constants_of_finished_scripts_are_collected() {
    let mut vm = Vm::new();
    vm.eval("1").unwrap();
    vm.collect_now();
    let before = vm.memory_stats().strings.count;
    for i in 0..300 {
        vm.eval(&alloc::format!(
            "'constant number {i} that is long enough'.length"
        ))
        .unwrap();
    }
    vm.collect_now();
    let after = vm.memory_stats().strings.count;
    assert!(after < before + 20, "{before} -> {after}");
    // Functions keep what they need.
    vm.eval("globalThis.keep = function () { return 'kept constant'; };")
        .unwrap();
    vm.collect_now();
    let kept = vm.eval("keep()").unwrap();
    assert_eq!(vm.describe(kept), "kept constant");
}

#[test]
fn throw_is_forwarded_by_yield_star() {
    assert_eq!(
            run("function* inner() { try { yield 1; yield 2; } catch (e) { yield 'caught ' + e; } return 'end'; } function* outer() { const r = yield* inner(); yield 'r=' + r; } const g = outer(); const out = [g.next().value, g.throw('boom').value, g.next().value, g.next().done]; out + ''"),
            "1,caught boom,r=end,true"
        );
    assert_eq!(
            run("function* outer() { try { yield* [1, 2]; } catch (e) { yield 'outer ' + e.constructor.name; } } const g = outer(); g.next(); g.throw(new Error('x')).value"),
            "outer TypeError"
        );
    assert_eq!(
            run("let closed = false; const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { closed = true; return {}; } }; function* g() { yield* it; } const x = g(); x.next(); let m; try { x.throw(new Error('z')); } catch (e) { m = e.constructor.name; } m + closed"),
            "TypeErrortrue"
        );
}

#[test]
fn yield_star_in_async_generators() {
    assert_eq!(
            run_async("async function* inner() { yield 1; yield await Promise.resolve(2); return 'done'; } async function* outer() { const r = yield* inner(); yield r; yield* [7, Promise.resolve(8)]; } (async () => { for await (const v of outer()) out.push(v); })();"),
            "1,2,done,7,8"
        );
    assert_eq!(
            run_async("async function* inner() { const a = yield 'q1'; out.push('got ' + a); const b = yield 'q2'; out.push('got ' + b); } async function* outer() { yield* inner(); } (async () => { const g = outer(); await g.next(); await g.next('A'); await g.next('B'); })();"),
            "got A,got B"
        );
}

#[test]
fn bigint_values_and_operators() {
    assert_eq!(run("typeof 10n + ',' + (2n ** 100n) + ',' + (7n / 2n) + ',' + (-7n % 3n) + ',' + (5n - 8n) + ',' + 0x1fn + ',' + 0b11n + ',' + 1_000n"), "bigint,1267650600228229401496703205376,3,-1,-3,31,3,1000");
    assert_eq!(run("[1n < 2, 2n > 1.5, 1n == 1, 1n === 1, 1n == '1', 10n > '9', 3n === 3n, 2n <= 2n, 1n < 0.5, 1n == true].join()"), "true,true,true,false,true,true,true,true,false,true");
    assert_eq!(
        run("[6n & 3n, 6n | 3n, 6n ^ 3n, ~6n, 1n << 70n, -9n >> 1n, -(-5n)].join()"),
        "2,7,5,-7,1180591620717411303424,-5,5"
    );
    assert_eq!(run("let e = []; for (const f of [() => 1n + 1, () => 1n * 2.5, () => +1n, () => 1n >>> 1n, () => 1n / 0n, () => 2n ** -1n, () => BigInt(1.5), () => BigInt('x'), () => JSON.stringify({ a: 1n })]) { try { f(); } catch (x) { e.push(x.constructor.name); } } e.join()"), "TypeError,TypeError,TypeError,TypeError,RangeError,RangeError,RangeError,TypeError,TypeError");
    assert_eq!(run("[BigInt(42), BigInt('0x10'), BigInt(true), BigInt('  12  '), BigInt(2 ** 60), Number(2n ** 53n + 1n), String(5n), `${6n}`, 5n + 'x', (255n).toString(16), BigInt.asUintN(8, -1n), BigInt.asIntN(8, 255n)].join()"), "42,16,1,12,1152921504606846976,9007199254740992,5,6,5x,ff,255,-1");
    assert_eq!(run("let i = 0n; i++; i++; --i; const m = new Map([[1n, 'a']]); [i, m.get(1n), m.has(1), new Set([1n, 1n, 2n]).size, [3n, 1n, 2n].includes(2n), [10n, 9n, 100n].sort() + ''].join()"), "1,a,false,2,true,10,100,9");
    assert_eq!(run("let f = 1n; for (let n = 2n; n <= 25n; n++) f *= n; f + ',' + (f > 2n ** 80n) + ',' + (!0n) + ',' + (!!1n) + ',' + Object.prototype.toString.call(1n) + ',' + (1n ? 'y' : 'n')"), "15511210043330985984000000,true,true,true,[object BigInt],y");
}

#[test]
fn proxies_intercept_operations() {
    assert_eq!(
            run("const log = []; const p = new Proxy({ a: 1 }, { get(t, k, r) { log.push('get ' + String(k)); return k in t ? t[k] : 'none'; }, set(t, k, v) { log.push('set ' + k); t[k] = v * 2; return true; }, has(t, k) { return k === 'magic' || k in t; }, deleteProperty(t, k) { log.push('del ' + k); return delete t[k]; } }); p.b = 5; [p.a, p.b, p.zzz, 'magic' in p, 'a' in p, 'q' in p, delete p.a, p.a, log.length] + ''"),
            "1,10,none,true,true,false,true,none,6"
        );
    assert_eq!(run("const p = new Proxy({ x: 1, y: 2 }, {}); p.z = 3; Object.keys(p) + '|' + JSON.stringify(p) + '|' + p.x"), "x,y,z|{\"x\":1,\"y\":2,\"z\":3}|1");
    assert_eq!(run("const p = new Proxy({}, { ownKeys() { return ['a', 'b']; }, get(t, k) { return k.toUpperCase(); } }); Object.keys(p) + ',' + Reflect.ownKeys(p) + ',' + p.a"), "a,b,a,b,A");
    assert_eq!(run("const f = new Proxy(function (a, b) { return a + b; }, { apply(t, th, args) { return t(...args) * 10; } }); f(1, 2) + ',' + typeof f"), "30,function");
    assert_eq!(run("class A { constructor(x) { this.x = x; } } const P = new Proxy(A, { construct(t, args) { return new t(args[0] + 1); } }); new P(1).x"), "2");
    assert_eq!(run("const { proxy, revoke } = Proxy.revocable({ a: 1 }, {}); const before = proxy.a; revoke(); let e; try { proxy.a; } catch (x) { e = x instanceof TypeError; } before + ',' + e"), "1,true");
    assert_eq!(run("const t = []; const p = new Proxy(t, {}); p.push(1); p.push(2); p.length + ',' + t.length + ',' + p[1]"), "2,2,2");
}

#[test]
fn weak_refs_and_structured_clone() {
    assert_eq!(run("const o = {a: 1}; const w = new WeakRef(o); (w.deref() === o) + ',' + typeof new FinalizationRegistry(() => {}).register"), "true,function");
    assert_eq!(
            run("const src = { n: 1, d: new Date(5), list: [1, { x: 2 }], m: new Map([[1, { y: 3 }]]), s: new Set([4]), t: new Uint8Array([1, 2]) }; src.self = src; const c = structuredClone(src); [c !== src, c.self === c, c.list[1] !== src.list[1], c.list[1].x, c.d.getTime(), c.m.get(1).y, c.s.has(4), c.t + '', c.t.buffer !== src.t.buffer] + ''"),
            "true,true,true,2,5,3,true,1,2,true"
        );
    assert_eq!(run("let e = []; for (const bad of [() => 1, Symbol('s')]) { try { structuredClone(bad); } catch (x) { e.push(x.constructor.name); } } e + ''"), "TypeError,TypeError");
    assert_eq!(
        run("const c = structuredClone(new Error('m')); (c instanceof Error) + c.message"),
        "truem"
    );
}

#[test]
fn top_level_await() {
    assert_eq!(
            run_async("const v = await Promise.resolve(4); out.push(v); const w = await new Promise(r => queueMicrotask(() => r(6))); out.push(w); for await (const x of [1, 2]) out.push(x);"),
            "4,6,1,2"
        );
    assert_eq!(run("let await = 3; await + 1"), "4");
    assert_eq!(
        run_async(
            "try { await Promise.reject(new Error('no')); } catch (e) { out.push(e.message); }"
        ),
        "no"
    );
}

#[test]
fn string_protocol_symbols() {
    assert_eq!(
        run("'a-b'.split({ [Symbol.split](s, n) { return ['z', s, n]; } }, 3) + ''"),
        "z,a-b,3"
    );
    assert_eq!(
        run("'abc'.replace({ [Symbol.replace](s, r) { return s + '|' + r; } }, 'X')"),
        "abc|X"
    );
    assert_eq!(run("'abc'.search({ [Symbol.search](s) { return 42; } }) + ',' + 'abc'.match({ [Symbol.match](s) { return 'm' + s; } })"), "42,mabc");
    assert_eq!(
        run("'a1b'.replace(/\\d/, '-') + ',' + 'a,b'.split(',')"),
        "a-b,a,b"
    );
    assert_eq!(run("typeof Symbol.species + typeof Symbol.unscopables + (Array[Symbol.species] === Array) + (Map[Symbol.species] === Map)"), "symbolsymboltruetrue");
    assert_eq!(run("const o = { length: 2, 0: 'a', 1: 'b', [Symbol.isConcatSpreadable]: true }; const q = [3]; q[Symbol.isConcatSpreadable] = false; [1].concat(o, q).length"), "4");
}

#[test]
fn promise_subclasses() {
    assert_eq!(
            run_async("class P extends Promise { tag() { return 'p'; } } const a = P.resolve(1); out.push(a instanceof P); out.push(a.then(x => x).tag()); out.push(P.all([1]) instanceof P); out.push(P.reject(1).catch(() => 0) instanceof P); out.push(new P(r => r(5)).tag()); out.push(Promise.resolve(1) instanceof P); P.resolve(7).then(v => out.push(v));"),
            "true,p,true,true,p,false,7"
        );
}

#[test]
fn reflect_operations() {
    assert_eq!(run("Reflect.apply(Math.max, null, [1, 5, 2])"), "5");
    assert_eq!(run("class A { constructor(x) { this.x = x; } } Reflect.construct(A, [7]).x + ',' + (Reflect.construct(Map, []) instanceof Map)"), "7,true");
    assert_eq!(run("const o = {a: 1}; [Reflect.get(o, 'a'), Reflect.set(o, 'b', 2), o.b, Reflect.has(o, 'b'), Reflect.deleteProperty(o, 'a'), 'a' in o] + ''"), "1,true,2,true,true,false");
    assert_eq!(run("const o = {}; [Reflect.defineProperty(o, 'x', {value: 1}), Reflect.defineProperty(Object.freeze({}), 'y', {value: 1})] + ''"), "true,false");
    assert_eq!(run("const s = Symbol('k'); const o = {a: 1, [s]: 2}; Reflect.ownKeys(o).length + ',' + Object.getOwnPropertySymbols(o).length + ',' + (Object.getOwnPropertySymbols(o)[0] === s)"), "2,1,true");
    assert_eq!(run("const o = Object.freeze({a: 1}); [Reflect.set(o, 'a', 2), Reflect.isExtensible(o), Reflect.getPrototypeOf([]) === Array.prototype] + ''"), "false,false,true");
}

#[test]
fn typed_arrays_store_numbers_in_a_buffer() {
    assert_eq!(run("const a = new Uint8Array(3); a[0] = 257; a[1] = -1; a[5] = 9; [a[0], a[1], a[5], a.length] + ''"), "1,255,,3");
    assert_eq!(
        run("const a = new Int8Array([127, 128, -129]); a + ''"),
        "127,-128,127"
    );
    assert_eq!(
        run("const a = new Uint8ClampedArray([300, -5, 1.5, 2.5, 0.4]); a + ''"),
        "255,0,2,2,0"
    );
    assert_eq!(
        run("const a = new Float32Array([0.5, 1.1]); (a[0] + ',' + (a[1] === 1.1))"),
        "0.5,false"
    );
    assert_eq!(run("const a = new Int16Array([40000]); a[0]"), "-25536");
    assert_eq!(run("const a = new Uint32Array([-1]); a[0]"), "4294967295");
    assert_eq!(
        run("new Float64Array(2).byteLength + ',' + Float64Array.BYTES_PER_ELEMENT"),
        "16,8"
    );
}

#[test]
fn bigint_typed_arrays_wrap_to_64_bits() {
    assert_eq!(
        run(
            "const a = new BigInt64Array(3); a[0] = -5n; a[1] = 2n ** 63n; a[2] = 2n ** 64n - 1n;
                 String(a) + '|' + String(new BigUint64Array(a.buffer))"
        ),
        "-5,-9223372036854775808,-1|18446744073709551611,9223372036854775808,18446744073709551615"
    );
    assert_eq!(
        run("try { new BigInt64Array(1)[0] = 1; 'no' } catch (e) { e.constructor.name }"),
        "TypeError"
    );
    assert_eq!(
            run("String(BigInt64Array.from([5n, -1n, 3n]).sort()) + new BigUint64Array(2).fill(7n).join('-')"),
            "-1,3,57-7"
        );
    assert_eq!(
        run(
            "const d = new DataView(new ArrayBuffer(16)); d.setBigInt64(0, -2n);
                 d.setBigUint64(8, 2n ** 64n - 1n, true);
                 [d.getBigInt64(0), d.getBigUint64(0), d.getBigUint64(8, true)].join()"
        ),
        "-2,18446744073709551614,18446744073709551615"
    );
}

#[test]
fn proxy_traps_for_prototype_and_descriptors() {
    assert_eq!(
            run("const log = []; const P = {};
                 const p = new Proxy({ x: 1 }, {
                   getPrototypeOf() { log.push('gp'); return P; },
                   defineProperty(t, k, d) { log.push('dp:' + k + ':' + d.value); return true; },
                   getOwnPropertyDescriptor(t, k) { log.push('gd:' + k); return { value: 42, configurable: true }; },
                   has(t, k) { throw new Error('boom ' + String(k)); },
                 });
                 Object.defineProperty(p, 'y', { value: 7 });
                 const d = Object.getOwnPropertyDescriptor(p, 'q');
                 let e; try { 'z' in p; } catch (x) { e = x.message; }
                 [Object.getPrototypeOf(p) === P, Reflect.getPrototypeOf(p) === P, d.value, e, log.join()].join('|')"),
            "true|true|42|boom z|dp:y:7,gd:q,gp,gp"
        );
    assert_eq!(
        run("const t = { k: 1 }; const p = new Proxy(t, {});
                 Object.defineProperty(p, 'w', { value: 3 });
                 [t.w, Object.getOwnPropertyDescriptor(p, 'k').value].join()"),
        "3,1"
    );
}

#[test]
fn destructuring_closes_the_iterator_when_a_default_throws() {
    assert_eq!(
            run("const log = [];
                 const source = { [Symbol.iterator]() { return {
                   next() { return { value: undefined, done: false }; },
                   return() { log.push('closed'); return {}; },
                 }; } };
                 try { const [a = (() => { throw new Error('x'); })()] = source; } catch (e) { log.push(e.message); }
                 log.join()"),
            "closed,x"
        );
}

#[test]
fn async_generators_forward_throw_and_await_returned_values() {
    assert_eq!(
            run_async(
                "async function* inner() { try { yield 1; yield 2; } catch (e) { out.push('caught ' + e); yield 99; } }
                 async function* outer() { yield* inner(); }
                 (async () => { const g = outer(); await g.next(); out.push((await g.throw('E')).value); })();"
            ),
            "caught E,99"
        );
    assert_eq!(
            run_async(
                "async function* g() { yield 1; return Promise.resolve(5); }
                 (async () => { const it = g(); await it.next(); const r = await it.next(); out.push(r.value, r.done); })();
                 async function* h() { try { yield 1; } finally { out.push('fin'); } }
                 (async () => { const it = h(); await it.next(); const r = await it.return(Promise.resolve(8)); out.push(r.value); })();"
            ),
            "fin,5,true,8"
        );
}

#[test]
fn typed_arrays_share_buffers() {
    assert_eq!(
            run("const b = new ArrayBuffer(8); const w = new Uint32Array(b); const v = new Uint8Array(b, 4, 2); w[1] = 0x0102; [v[0], v[1], v.length, v.byteOffset, b.byteLength] + ''"),
            "2,1,2,4,8"
        );
    assert_eq!(
            run("const a = new Uint8Array([1,2,3,4,5]); const s = a.subarray(1, 4); s[0] = 9; const c = a.slice(1, 3); c[0] = 7; [a + '', s + '', c + ''].join('|')"),
            "1,9,3,4,5|9,3,4|7,3"
        );
    assert_eq!(run("new ArrayBuffer(10).slice(2, 6).byteLength"), "4");
    assert_eq!(
        run("ArrayBuffer.isView(new Uint8Array(1)) + ',' + ArrayBuffer.isView({})"),
        "true,false"
    );
    assert_eq!(run("let e; try { new Uint32Array(new ArrayBuffer(6)); } catch (x) { e = x instanceof RangeError; } e"), "true");
}

#[test]
fn typed_array_methods() {
    assert_eq!(
        run("const a = new Uint8Array(5); a.fill(7, 1, 4); a + ''"),
        "0,7,7,7,0"
    );
    assert_eq!(
        run("const a = new Int32Array(4); a.set([1, 2], 1); a + ''"),
        "0,1,2,0"
    );
    assert_eq!(
        run("new Float32Array([3, 1, 2, -1, 10]).sort() + ''"),
        "-1,1,2,3,10"
    );
    assert_eq!(
        run("new Uint8Array([3, 1, 2]).sort((a, b) => b - a) + ''"),
        "3,2,1"
    );
    assert_eq!(
        run("new Uint8Array([1, 2, 3]).map(x => x * 100) + ''"),
        "100,200,44"
    );
    assert_eq!(
        run("new Uint8Array([1, 2, 3, 4]).filter(x => x % 2 === 0) + ''"),
        "2,4"
    );
    assert_eq!(run("new Uint8Array([1, 2, 3]).reverse() + ''"), "3,2,1");
    assert_eq!(run("const a = new Uint16Array([5, 6, 7]); [a.indexOf(6), a.includes(9), a.join('-'), a.reduce((s, x) => s + x, 0), a.at(-1)] + ''"), "1,false,5-6-7,18,7");
    assert_eq!(run("[...new Uint8Array([1, 2])].length + ',' + Array.from(new Uint8Array([4, 5])) + ',' + Object.keys(new Uint8Array(2))"), "2,4,5,0,1");
    assert_eq!(run("let s = 0; for (const x of new Uint8Array([1, 2, 3])) s += x; for (const i in new Uint8Array(2)) s += 10; s"), "26");
    assert_eq!(
        run("Uint8Array.from([1, 2], x => x * 2) + ',' + Uint16Array.of(1, 2, 3).length"),
        "2,4,3"
    );
    assert_eq!(
        run("Object.prototype.toString.call(new Float64Array(1)) + new Uint8Array([1, 2])"),
        "[object Float64Array]1,2"
    );
    assert_eq!(run("class P extends Uint8Array { sum() { return this.reduce((a, b) => a + b, 0); } } new P([1, 2, 3]).sum()"), "6");
}

#[test]
fn data_views_read_and_write_with_byte_order() {
    assert_eq!(
            run("const v = new DataView(new ArrayBuffer(8)); v.setUint16(0, 0x1234); v.setUint16(2, 0x1234, true); v.setFloat32(4, 1.5, true); [v.getUint8(0), v.getUint8(1), v.getUint8(2), v.getUint16(0), v.getUint16(2, true), v.getFloat32(4, true), v.getInt8(2)] + ''"),
            "18,52,52,4660,4660,1.5,52"
        );
    assert_eq!(run("let e; try { new DataView(new ArrayBuffer(2)).getUint32(0); } catch (x) { e = x instanceof RangeError; } e"), "true");
    assert_eq!(
        run("const v = new DataView(new ArrayBuffer(8), 2, 4); v.byteOffset + ',' + v.byteLength"),
        "2,4"
    );
}

#[test]
fn errors_have_no_trace_until_the_debug_module_is_loaded() {
    assert_eq!(run("typeof new Error('x').stack"), "undefined");
    assert_eq!(
        run("Mantis.require('debug'); typeof new Error('x').stack"),
        "string"
    );
}

#[test]
fn stack_traces_name_functions_and_positions() {
    let text = run(
            "Mantis.require('debug');\nfunction inner() {\n  return new Error('boom');\n}\nfunction outer() {\n  return inner();\n}\nouter().stack",
        );
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Error: boom");
    assert_eq!(lines[1], "    at inner (script:3:10)");
    assert_eq!(lines[2], "    at outer (script:6:10)");
    assert_eq!(lines[3], "    at script:8:1");
}

#[test]
fn runtime_errors_and_thrown_errors_carry_traces() {
    let text = run(
            "Mantis.require('debug');\nfunction f() { null.x; }\nlet s; try { f(); } catch (e) { s = e.stack; } s",
        );
    assert!(text.starts_with("TypeError"), "{text}");
    assert!(text.contains("at f (script:"), "{text}");
    let text = run(
            "Mantis.require('debug');\nclass E extends Error {}\nfunction g() { throw new E('bad'); }\nlet s; try { g(); } catch (e) { s = e.stack; } s",
        );
    assert!(text.contains("at g (script:3:"), "{text}");
}

#[test]
fn traces_cross_native_callbacks_and_respect_the_limit() {
    let text = run(
        "Mantis.require('debug');\nfunction cb() { return new Error('x').stack; }\n[1].map(cb)[0]",
    );
    assert!(text.contains("at cb (script:2:"), "{text}");
    assert!(text.contains("at script:3:"), "{text}");
    let text = run(
            "const d = Mantis.require('debug'); d.setStackLimit(2);\nfunction a(n) { return n ? a(n - 1) : new Error('x').stack; }\na(10)",
        );
    assert_eq!(text.lines().count(), 3, "{text}");
    let text = run("const d = Mantis.require('debug'); function f() { return d.stack(); } JSON.stringify(f().map(x => x.function))");
    assert_eq!(text, "[\"f\",\"\"]");
}

#[test]
fn memory_module() {
    // Nothing exists until a script asks for it.
    assert_eq!(
        run("typeof Mantis + typeof Mantis.require + Mantis.modules().join()"),
        "objectfunctionmemory,debug"
    );
    assert_eq!(
            run("let m = Mantis.require('memory'); let a = []; for (let i = 0; i < 100; i++) a.push('s' + i); let s = m.stats(); (s.cells > 100) + ',' + (s.byKind.strings.count >= 100) + ',' + (s.bytes > 1000) + ',' + (m.stats === Mantis.require('memory').stats) + ',' + typeof m.gc().freedCells"),
            "true,true,true,true,number"
        );
    assert_eq!(
        run("try { Mantis.require('nope'); } catch (e) { e instanceof RangeError }"),
        "true"
    );
    // A host can hide modules.
    let mut vm = Vm::new();
    vm.allow_modules(&[]);
    assert!(
        vm.eval("try { Mantis.require('memory'); 'open' } catch (e) { 'closed' }")
            .map(|v| vm.display(v))
            .unwrap()
            == "closed"
    );
}

#[test]
fn memory_limit_raises_a_catchable_error() {
    let mut vm = Vm::new();
    vm.set_memory_limit(Some(2_000_000));
    let v = vm
            .eval("let kept = []; let r = 'none'; try { for (let i = 0; i < 100000; i++) kept.push({ a: i, b: 'x' + i }); } catch (e) { r = e instanceof RangeError ? e.message : 'other'; } kept = null; r")
            .unwrap();
    assert_eq!(vm.display(v), "out of memory");
    // After the data is gone the machine works again.
    vm.collect_now();
    let v = vm
        .eval("let t = 0; for (let i = 0; i < 1000; i++) t += i; t")
        .unwrap();
    assert_eq!(vm.display(v), "499500");
}

#[test]
fn memory_limit_far_exceeded_ends_the_script() {
    let mut vm = Vm::new();
    vm.set_memory_limit(Some(500_000));
    let e = vm
            .eval("let big = []; while (true) { try { big.push(new Array(1000).fill('x'.repeat(100))); } catch (e) {} }")
            .unwrap_err();
    assert!(matches!(e, Error::Terminated), "{e:?}");
}

#[test]
fn class_constructor_needs_new() {
    assert_eq!(
        run("class A {} let r; try { A(); } catch (e) { r = e instanceof TypeError; } r"),
        "true"
    );
}

#[test]
fn object_literals_and_members() {
    assert_eq!(run("let o = {a: 1, b: 2}; o.a + o.b"), "3");
    assert_eq!(
        run("let a = 5; let o = {a, ['k' + 1]: 7}; o.a + o.k1"),
        "12"
    );
    assert_eq!(run("let o = {x: 1}; o.x = 9; o.y = 2; o.x + o.y"), "11");
    assert_eq!(run("let o = {n: 1}; o.n += 4; o.n++; ++o.n; o.n"), "7");
    assert_eq!(
        run("let o = {'a b': 3, 5: 'five'}; o['a b'] + o[5]"),
        "3five"
    );
    assert_eq!(run("let o = {}; o.missing"), "undefined");
    assert_eq!(run("let o = {a: {b: {c: 42}}}; o.a.b.c"), "42");
    assert_eq!(run("let o = {a: 1}; delete o.a; o.a"), "undefined");
    assert_eq!(run("let o = {a: 1}; 'a' in o"), "true");
    assert_eq!(run("let o = {a: 1}; 'b' in o"), "false");
    assert_eq!(
        run("let o = {a: 1}; o.hasOwnProperty('a') && !o.hasOwnProperty('zz')"),
        "true"
    );
    assert_eq!(
        run("let a = {x: 1, y: 2}; let b = {...a, y: 3, z: 4}; b.x + b.y + b.z"),
        "8"
    );
    assert_eq!(run("typeof {}"), "object");
    assert_eq!(run("String({})"), "[object Object]");
    assert_eq!(run("({}) + ''"), "[object Object]");
    assert_eq!(run("let o = {a: 1}; o.a ??= 5; o.b ??= 6; o.a + o.b"), "7");
    assert_eq!(
        run("let n = null; n.x"),
        "error: Uncaught TypeError: cannot read properties of null or undefined"
    );
    assert_eq!(
        run("let u; u.x = 1"),
        "error: Uncaught TypeError: cannot set properties of null or undefined"
    );
}

#[test]
fn accessors() {
    assert_eq!(
            run("let o = {_v: 1, get v() { return this._v * 10; }, set v(x) { this._v = x; }}; o.v = 4; o.v"),
            "40"
        );
    assert_eq!(run("let o = {get a() { return 5; }}; o.a = 9; o.a"), "5");
}

#[test]
fn arrays() {
    assert_eq!(run("[1, 2, 3].length"), "3");
    assert_eq!(run("let a = [10, 20, 30]; a[1]"), "20");
    assert_eq!(run("let a = [1]; a[3] = 4; a.length + ':' + a"), "4:1,,,4");
    assert_eq!(run("let a = []; a.push(1, 2); a.push(3); a.length"), "3");
    assert_eq!(run("let a = [1, 2, 3]; a.pop() + a.length"), "5");
    assert_eq!(run("[1, 2, 3].join('-')"), "1-2-3");
    assert_eq!(run("let a = [1, 2, 3]; a.length = 1; a.join()"), "1");
    assert_eq!(run("let a = [1, [2, [3]]]; a[1][1][0]"), "3");
    assert_eq!(
        run("let x = [1, 2]; let y = [0, ...x, 3]; y.join()"),
        "0,1,2,3"
    );
    assert_eq!(run("[...'abc'].join('|')"), "a|b|c");
    assert_eq!(run("Array.isArray([]) && !Array.isArray({})"), "true");
    assert_eq!(run("let a = [5, 6]; a[0] += 10; a[1]++; a.join()"), "15,7");
    assert_eq!(
        run("let i = 0; let a = [1, 2, 3]; let s = 0; while (i < a.length) s += a[i++]; s"),
        "6"
    );
    assert_eq!(run("typeof []"), "object");
    assert_eq!(run("let a = [1, 2]; 1 in a"), "true");
    assert_eq!(run("let a = [1, 2]; 5 in a"), "false");
    assert_eq!(run("Object.keys([7, 8]).join()"), "0,1");
    assert_eq!(run("Object.keys({a: 1, b: 2}).join()"), "a,b");
    assert_eq!(run("'abc'.length + 'abc'[1]"), "3b");
    assert_eq!(
        run("let a = [3]; a.nope()"),
        "error: Uncaught TypeError: value is not a function"
    );
}

#[test]
fn methods_and_this() {
    assert_eq!(
        run("let o = {n: 3, get() { return this.n; }}; o.get()"),
        "3"
    );
    assert_eq!(
        run("let o = {n: 0, inc() { this.n++; return this; }}; o.inc().inc().inc().n"),
        "3"
    );
    assert_eq!(
        run("let o = {f() { return () => this.v; }, v: 8}; o.f()()"),
        "8"
    );
    assert_eq!(
        run("let o = {f() { return this; }}; let g = o.f; g()"),
        "undefined"
    );
    assert_eq!(
        run("function f(a, b) { return this.x + a + b; } f.call({x: 1}, 2, 3)"),
        "6"
    );
    assert_eq!(
        run("function f(a, b) { return this.x + a + b; } f.apply({x: 1}, [2, 3])"),
        "6"
    );
    assert_eq!(run("let o = {a: {b() { return 7; }}}; o.a.b()"), "7");
    assert_eq!(run("let o = {k: 'm', m() { return 1; }}; o[o.k]()"), "1");
    assert_eq!(run("typeof Object.keys"), "function");
    assert_eq!(run("function f() { return 1; } typeof f.call"), "function");
}

#[test]
fn optional_chaining() {
    assert_eq!(run("let o = null; o?.a"), "undefined");
    assert_eq!(run("let o = null; o?.a.b.c"), "undefined");
    assert_eq!(run("let o = {a: {b: 2}}; o?.a?.b"), "2");
    assert_eq!(run("let o = {}; o.a?.b"), "undefined");
    assert_eq!(run("let o = {}; o.f?.()"), "undefined");
    assert_eq!(run("let o = {f() { return 4; }}; o.f?.()"), "4");
    assert_eq!(run("let o = null; o?.[0]"), "undefined");
    assert_eq!(run("let o = null; o?.a.b()"), "undefined");
    assert_eq!(run("let n = 0; let o = null; o?.a(n++); n"), "0");
}

#[test]
fn constructors_and_prototypes() {
    assert_eq!(
        run("function P(x) { this.x = x; } let p = new P(5); p.x"),
        "5"
    );
    assert_eq!(
            run("function P(x) { this.x = x; } P.prototype.double = function () { return this.x * 2; }; new P(4).double()"),
            "8"
        );
    assert_eq!(
        run("function P() {} let p = new P(); p instanceof P"),
        "true"
    );
    assert_eq!(
        run("function P() {} function Q() {} new P() instanceof Q"),
        "false"
    );
    assert_eq!(run("function P() {} [] instanceof P"), "false");
    assert_eq!(run("[] instanceof Array"), "true");
    assert_eq!(run("({}) instanceof Object"), "true");
    assert_eq!(run("function P() { return {z: 1}; } new P().z"), "1");
    assert_eq!(run("function P() { return 5; } typeof new P()"), "object");
    assert_eq!(
        run("let f = () => 1; new f()"),
        "error: Uncaught TypeError: value is not a constructor"
    );
    assert_eq!(
        run("new 5"),
        "error: Uncaught TypeError: value is not a constructor"
    );
    assert_eq!(
        run("function A() {} A.prototype.k = 1; function B() {} B.prototype = new A(); new B().k"),
        "1"
    );
    assert_eq!(run("function P() {} P.prototype.constructor === P"), "true");
}

#[test]
fn globals() {
    assert_eq!(run("typeof undefinedThing"), "undefined");
    assert_eq!(run("typeof Object"), "function");
    assert_eq!(run("g = 5; g + 1"), "6");
    assert_eq!(run("g = 5; function f() { return g; } f()"), "5");
    assert_eq!(run("g = 1; g += 2; g++; g"), "4");
    assert_eq!(run("globalThis.q = 3; q"), "3");
    assert_eq!(
        run("nope"),
        "error: Uncaught ReferenceError: nope is not defined"
    );
}

#[test]
fn objects_survive_collection() {
    let mut vm = Vm::new();
    let v = vm
            .eval(
                "let keep = {list: [1, 2, 3], name: 'kept'};
                 let sum = 0;
                 for (let i = 0; i < 30000; i++) { let t = {a: [i], b: {c: 'x' + i}}; sum += t.a[0] - i; }
                 keep.list.join() + keep.name + sum",
            )
            .unwrap();
    assert_eq!(vm.display(v), "1,2,3kept0");
    assert!(
        vm.heap.live_cells() < 20_000,
        "live cells: {}",
        vm.heap.live_cells()
    );
}

#[test]
fn script_getters_can_be_called_while_collecting() {
    let mut vm = Vm::new();
    let v = vm
            .eval(
                "let o = {n: 0, get v() { let t = []; for (let i = 0; i < 2000; i++) t.push({i}); return ++this.n; }};
                 let s = 0;
                 for (let k = 0; k < 20; k++) s += o.v;
                 s",
            )
            .unwrap();
    assert_eq!(vm.display(v), "210");
}

#[test]
fn throw_and_catch() {
    assert_eq!(run("try { throw 5; } catch (e) { e + 1 }"), "6");
    assert_eq!(run("let r = 0; try { r = 1; } catch (e) { r = 2; } r"), "1");
    assert_eq!(
        run("let r = ''; try { r += 'a'; throw 1; r += 'b'; } catch { r += 'c'; } r"),
        "ac"
    );
    assert_eq!(
        run("function f() { throw 'boom'; } try { f(); } catch (e) { e }"),
        "boom"
    );
    assert_eq!(
            run("function a() { b(); } function b() { c(); } function c() { throw 7; } try { a(); } catch (e) { e }"),
            "7"
        );
    assert_eq!(
        run("try { try { throw 1; } catch (e) { throw e + 1; } } catch (e) { e }"),
        "2"
    );
    assert_eq!(
        run("let x = 0; try { x = 1; throw 0; } catch (e) {} x"),
        "1"
    );
    assert_eq!(
        run("throw 'nobody catches this'"),
        "error: Uncaught nobody catches this"
    );
    assert_eq!(run("throw 42"), "error: Uncaught 42");
}

#[test]
fn error_objects() {
    assert_eq!(
        run("try { null.x } catch (e) { e.name + '|' + e.message }"),
        "TypeError|cannot read properties of null or undefined"
    );
    assert_eq!(
        run("try { nope } catch (e) { e.name + '|' + e.message }"),
        "ReferenceError|nope is not defined"
    );
    assert_eq!(
        run("try { (1)() } catch (e) { e instanceof TypeError }"),
        "true"
    );
    assert_eq!(
        run("try { nope } catch (e) { e instanceof ReferenceError && e instanceof Error }"),
        "true"
    );
    assert_eq!(run("let e = new Error('x'); e.message + e.name"), "xError");
    assert_eq!(run("String(new RangeError('r'))"), "RangeError: r");
    assert_eq!(run("'' + new TypeError('bad')"), "TypeError: bad");
    assert_eq!(run("new Error('plain') + ''"), "Error: plain");
    assert_eq!(run("Error('no new').message"), "no new");
    assert_eq!(
        run("throw new Error('oops')"),
        "error: Uncaught Error: oops"
    );
    assert_eq!(
        run("throw new TypeError('t')"),
        "error: Uncaught TypeError: t"
    );
    assert_eq!(
        run("function f() { return f(); } try { f(); } catch (e) { e instanceof RangeError }"),
        "true"
    );
    assert_eq!(
        run("class_ = 1; try { new Array(-1) } catch (e) { e.name }"),
        "RangeError"
    );
    assert_eq!(
        run("let e = new Error('m'); e.name = 'Custom'; e + ''"),
        "Custom: m"
    );
    assert_eq!(
        run("let o = {toString() { return 'custom'; }}; o + '!'"),
        "custom!"
    );
    assert_eq!(run("[1, [2, 3]] + ''"), "1,2,3");
}

#[test]
fn finally_blocks() {
    assert_eq!(
        run("let r = ''; try { r += 'a'; } finally { r += 'f'; } r"),
        "af"
    );
    assert_eq!(
        run("let r = ''; try { try { throw 1; } finally { r += 'f'; } } catch (e) { r += 'c'; } r"),
        "fc"
    );
    assert_eq!(
        run("let r = ''; try { throw 1; } catch (e) { r += 'c'; } finally { r += 'f'; } r"),
        "cf"
    );
    assert_eq!(
        run("function f() { try { return 'try'; } finally { sink = 'ran'; } } f() + sink"),
        "tryran"
    );
    assert_eq!(
        run("function f() { try { return 'try'; } finally { return 'finally'; } } f()"),
        "finally"
    );
    assert_eq!(
        run("function f() { try { throw 1; } finally { return 'swallowed'; } } f()"),
        "swallowed"
    );
    assert_eq!(
            run("let r = ''; for (let i = 0; i < 4; i++) { try { if (i == 1) continue; if (i == 3) break; r += i; } finally { r += 'f'; } } r"),
            "0ff2ff"
        );
    assert_eq!(
            run("function f() { try { try { return 1; } finally { n = 'inner'; } } finally { n += 'outer'; } } f() + n"),
            "1innerouter"
        );
    assert_eq!(
            run("let r = ''; try { try { throw 'a'; } finally { r += '1'; } } catch (e) { r += e; } finally { r += '2'; } r"),
            "1a2"
        );
    assert_eq!(
        run("try { try { throw 1; } finally { } } catch (e) { 'outer ' + e }"),
        "outer 1"
    );
    assert_eq!(run("try { throw 1; } finally { }"), "error: Uncaught 1");
}

#[test]
fn exceptions_cross_native_calls() {
    assert_eq!(
        run("function f() { throw 'inner'; } try { f.call(null); } catch (e) { e }"),
        "inner"
    );
    assert_eq!(
        run("let o = {get v() { throw 'from getter'; }}; try { o.v; } catch (e) { e }"),
        "from getter"
    );
    assert_eq!(
        run("let o = {set v(x) { throw 'from setter'; }}; try { o.v = 1; } catch (e) { e }"),
        "from setter"
    );
    assert_eq!(
            run("let n = 0; let o = {get v() { n++; throw 1; }}; for (let i = 0; i < 5; i++) { try { o.v; } catch (e) {} } n"),
            "5"
        );
}

#[test]
fn the_engine_survives_script_errors() {
    let mut vm = Vm::new();
    for bad in [
        "throw 'x'",
        "null.x",
        "undefinedName",
        "function f() { return f(); } f()",
        "let a = []; a.length = -5",
        "(1)()",
        "new 3",
        "x = ; ;",
        "[].nope()",
    ] {
        assert!(vm.eval(bad).is_err(), "{bad} should fail");
        // The machine keeps working after every failure.
        let v = vm.eval("1 + 1").unwrap();
        assert_eq!(vm.display(v), "2");
    }
    // Even an uncaught error deep inside nested calls leaves no state behind.
    assert!(vm
        .eval("function a() { b(); } function b() { throw new Error('deep'); } a()")
        .is_err());
    let v = vm.eval("let x = {a: [1, 2]}; x.a.length").unwrap();
    assert_eq!(vm.display(v), "2");
}

#[test]
fn runaway_scripts_can_be_stopped() {
    let mut vm = Vm::new();
    vm.set_fuel(10_000);
    assert_eq!(vm.eval("while (true) {}"), Err(Error::Terminated));
    // The script cannot swallow the termination.
    vm.set_fuel(10_000);
    assert_eq!(
        vm.eval("try { while (true) {} } catch (e) { 'caught' } finally { 'finally' }"),
        Err(Error::Terminated)
    );
    vm.set_fuel(5_000);
    assert_eq!(
        vm.eval("function f() { f(); f(); } f()"),
        Err(Error::Terminated)
    );
    // With a fresh budget the machine runs normally again.
    vm.set_fuel(1_000_000);
    let v = vm
        .eval("let s = 0; for (let i = 0; i < 1000; i++) s += i; s")
        .unwrap();
    assert_eq!(vm.display(v), "499500");
    assert!(vm.fuel() < 1_000_000);
}

#[test]
fn memory_hungry_scripts_get_an_error() {
    let mut vm = Vm::new();
    let v = vm
            .eval("let s = 'x'; try { for (let i = 0; i < 40; i++) s += s; 'no error' } catch (e) { e.name }")
            .unwrap();
    assert_eq!(vm.display(v), "RangeError");
    let v = vm
            .eval("let a = [0]; try { for (let i = 0; i < 40; i++) a = [...a, ...a]; 'no error' } catch (e) { e.name }")
            .unwrap();
    assert_eq!(vm.display(v), "RangeError");
}

#[test]
fn random_programs_never_panic() {
    random_programs(4000);
}

/// A much longer run, with `cargo test --release -- --ignored`.
#[test]
#[ignore]
fn random_programs_never_panic_long() {
    random_programs(400_000);
}

/// Random token soup must never make the engine panic, whatever it does.
fn random_programs(rounds: u32) {
    const PIECES: &[&str] = &[
        "let ",
        "const ",
        "var ",
        "function ",
        "return ",
        "if ",
        "else ",
        "while ",
        "for ",
        "do ",
        "break ",
        "continue ",
        "try ",
        "catch ",
        "finally ",
        "throw ",
        "new ",
        "typeof ",
        "delete ",
        "in ",
        "instanceof ",
        "this ",
        "null ",
        "undefined ",
        "true ",
        "x ",
        "y ",
        "f ",
        "o ",
        "a ",
        "length ",
        "push ",
        "Object ",
        "Array ",
        "Error ",
        "1 ",
        "0 ",
        "-1 ",
        "2.5 ",
        "'s' ",
        "\"t\" ",
        "( ",
        ") ",
        "{ ",
        "} ",
        "[ ",
        "] ",
        "; ",
        ", ",
        ". ",
        "?. ",
        ": ",
        "? ",
        "= ",
        "+= ",
        "++ ",
        "-- ",
        "+ ",
        "- ",
        "* ",
        "/ ",
        "% ",
        "** ",
        "== ",
        "=== ",
        "!= ",
        "< ",
        "> ",
        "&& ",
        "|| ",
        "?? ",
        "! ",
        "~ ",
        "=> ",
        "... ",
        "& ",
        "| ",
        "^ ",
        "<< ",
        ">>> ",
    ];
    let mut seed: u64 = 0x2545F4914F6CDD1D;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut vm = Vm::new();
    let mut ran = 0;
    for _ in 0..rounds {
        let mut src = String::new();
        for _ in 0..(next() % 24 + 1) {
            src.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
        }
        vm.set_fuel(20_000);
        if vm.eval(&src).is_ok() {
            ran += 1;
        }
    }
    // The soup is mostly invalid, but some programs do run to completion.
    assert!(ran > 0);
    vm.set_fuel(u64::MAX);
    let v = vm.eval("1 + 2").unwrap();
    assert_eq!(vm.display(v), "3");
}

#[test]
fn errors_come_from_every_stage() {
    assert!(run("let = ;").starts_with("error: SyntaxError"));
    assert!(run("@").starts_with("error: SyntaxError"));
}
