use super::*;

/// Runs the first module with the others available, returns `globalThis.out`.
fn run(modules: &[(&str, &str)]) -> String {
    let mut vm = Vm::new();
    for (name, source) in modules {
        vm.add_module(name, source);
    }
    match vm.run_module(modules[0].0) {
        Ok(_) => match vm.eval("String(globalThis.out)") {
            Ok(v) => vm.display(v),
            Err(e) => alloc::format!("error: {e}"),
        },
        Err(e) => alloc::format!("error: {e}"),
    }
}

#[test]
fn named_default_and_renamed_imports() {
    let out = run(&[
        (
            "main.js",
            "import Greeter, { add, PI as TAU, Box } from './lib.js';\n\
                 globalThis.out = [new Greeter().hi(), add(2, 3), TAU, new Box(4).size].join();",
        ),
        (
            "lib.js",
            "export const PI = 3;\nexport function add(a, b) { return a + b; }\n\
                 export class Box { constructor(n) { this.size = n; } }\n\
                 export default class { hi() { return 'hi'; } }",
        ),
    ]);
    assert_eq!(out, "hi,5,3,4");
}

#[test]
fn namespace_and_reexports() {
    let out = run(&[
            (
                "main.js",
                "import * as all from './index.js';\n\
                 import { one as uno } from './index.js';\n\
                 globalThis.out = [all.one, all.two, all.three, uno, Object.keys(all).join('+'), all.default].join();",
            ),
            (
                "index.js",
                "export * from './a.js';\nexport { two } from './b.js';\nexport { three as three } from './b.js';\nexport default 'dflt';",
            ),
            ("a.js", "export const one = 1; export default 'ignored';"),
            ("b.js", "export const two = 2, three = 3;"),
        ]);
    assert_eq!(out, "1,2,3,1,one+two+three+default,dflt");
}

#[test]
fn export_lists_destructuring_and_hoisting() {
    let out = run(&[
            (
                "main.js",
                "import { a, b, c, f, g } from 'pkg/lib.js';\n\
                 globalThis.out = [a, b, c, f(), g].join();",
            ),
            (
                "pkg/lib.js",
                "const x = 1, y = 2;\nconst { z: c } = { z: 3 };\nexport { x as a, y as b, c };\n\
                 export function f() { return 'f' + helper(); }\nfunction helper() { return '!'; }\nexport let g = 'g';",
            ),
        ]);
    assert_eq!(out, "1,2,3,f!,g");
}

#[test]
fn modules_run_once_and_in_order() {
    let out = run(&[
            (
                "main.js",
                "import './one.js';\nimport './two.js';\nimport { n } from './one.js';\nglobalThis.out = log.join() + n;",
            ),
            ("one.js", "globalThis.log = ['one']; export const n = 1;"),
            ("two.js", "import { n } from './one.js'; log.push('two' + n);"),
        ]);
    assert_eq!(out, "one,two11");
}

#[test]
fn relative_paths_resolve_from_the_importer() {
    let out = run(&[
        (
            "k/main.js",
            "import { v } from './sub/x.js'; globalThis.out = v;",
        ),
        (
            "k/sub/x.js",
            "import { w } from '../y.js'; export const v = 'x' + w;",
        ),
        ("k/y.js", "export const w = 'y';"),
    ]);
    assert_eq!(out, "xy");
}

#[test]
fn cycles_work_for_functions() {
    let out = run(&[
            (
                "main.js",
                "import { even } from './even.js'; globalThis.out = even(10) + ',' + even(7);",
            ),
            (
                "even.js",
                "import { odd } from './odd.js'; export function even(n) { return n === 0 ? true : odd(n - 1); }",
            ),
            (
                "odd.js",
                "import { even } from './even.js'; export function odd(n) { return n === 0 ? false : even(n - 1); }",
            ),
        ]);
    assert_eq!(out, "true,false");
}

#[test]
fn errors_are_reported() {
    assert!(run(&[("main.js", "import './nope.js';")]).contains("cannot find module"));
    assert!(run(&[("main.js", "export const = 1;")]).contains("SyntaxError"));
    assert!(run(&[("main.js", "throw new Error('boom');")]).contains("boom"));
}

#[test]
fn exports_are_read_only_and_keep_their_values() {
    let out = run(&[
        (
            "main.js",
            "import * as m from './m.js';\ntry { m.v = 5; } catch (e) {}\nglobalThis.out = m.v;",
        ),
        ("m.js", "export const v = 'kept';"),
    ]);
    assert_eq!(out, "kept");
}

#[test]
fn imports_are_live_bindings() {
    let out = run(&[
            (
                "main.js",
                "import { counter, inc } from './c.js';\nconst before = counter;\ninc(); inc();\n\
                 const read = () => counter;\nglobalThis.out = [before, counter, read(), typeof counter, typeof missing].join();",
            ),
            ("c.js", "export let counter = 0; export function inc() { counter++; }"),
        ]);
    assert_eq!(out, "0,2,2,number,undefined");
}

#[test]
fn imports_cannot_be_assigned_and_can_be_shadowed() {
    assert!(run(&[
        ("main.js", "import { v } from './m.js'; v = 2;"),
        ("m.js", "export let v = 1;"),
    ])
    .contains("SyntaxError"));
    let out = run(&[
            (
                "main.js",
                "import { v } from './m.js';\nfunction f(v) { return v * 2; }\nglobalThis.out = f(5) + ',' + v;",
            ),
            ("m.js", "export const v = 1;"),
        ]);
    assert_eq!(out, "10,1");
}

#[test]
fn a_paused_module_goes_on_with_the_others() {
    let mut vm = Vm::new();
    vm.set_preemptible(true);
    vm.add_module(
        "main.js",
        "import { total } from './lib.js';\nglobalThis.out = 'main ' + total;",
    );
    vm.add_module(
        "lib.js",
        "let t = 0; for (let i = 0; i < 20000; i++) t += i;\nexport const total = t;",
    );
    vm.set_fuel(2000);
    let mut pauses = 0;
    let mut result = vm.run_module("main.js");
    while matches!(result, Err(Error::Paused)) {
        pauses += 1;
        vm.set_fuel(2000);
        result = vm.resume();
    }
    assert!(result.is_ok(), "{result:?}");
    assert!(pauses > 1, "the module never paused");
    let out = vm.eval("globalThis.out").unwrap();
    assert_eq!(vm.display(out), "main 199990000");
}
