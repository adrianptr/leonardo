//! ES modules. The host adds the source of every module by name and runs the
//! entry module. The `import` and `export` declarations of a module become
//! calls to three functions the engine provides while a module runs, see
//! `parser::parse_module`.
//!
//! The graph of imports is read first and the modules run one after the other,
//! the ones that are imported before the ones that import them, so a module
//! never starts another one in the middle of its own run. A cycle is allowed,
//! the module that runs first sees the other one empty until it has run. Imported names are live, a module reads them from the exports
//! of the other one each time they are used. There is no `import()` expression
//! or top level `await` yet.

use super::*;
use crate::ast::Program;
use crate::parser::parse_module;

/// A module the host added.
pub(super) struct EsModule {
    source: String,
    program: Option<Program>,
    /// The object that holds the exports, made when it is first needed.
    pub(super) namespace: Option<Value>,
    done: bool,
}

/// Turns the name written in an import into the name the module was added with.
/// Names that start with `./` or `../` are relative to the importing module.
fn resolve_specifier(importer: &str, spec: &str) -> String {
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return String::from(spec);
    }
    let mut parts: Vec<&str> = match importer.rfind('/') {
        Some(i) => importer[..i].split('/').collect(),
        None => Vec::new(),
    };
    for part in spec.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    parts.join("/")
}

impl Vm {
    /// Adds the source of a module under a name, replacing an older one that did not run yet.
    pub fn add_module(&mut self, name: &str, source: &str) {
        self.es_modules.insert(
            String::from(name),
            EsModule {
                source: String::from(source),
                program: None,
                namespace: None,
                done: false,
            },
        );
    }

    /// Runs a module and the ones it imports, unless they ran already, and
    /// returns the object that holds its exports.
    pub fn run_module(&mut self, name: &str) -> Result<Value, Error> {
        let mut order = Vec::new();
        let mut visiting = Vec::new();
        self.visit_module(name, &mut order, &mut visiting)?;
        for module in order {
            self.evaluate_module(&module)?;
        }
        Ok(self.namespace_of(name))
    }

    fn missing(name: &str) -> Error {
        Error::Uncaught(format!("cannot find module {name}"))
    }

    /// Reads the imports of a module and of everything below it, in running order.
    fn visit_module(
        &mut self,
        name: &str,
        order: &mut Vec<String>,
        visiting: &mut Vec<String>,
    ) -> Result<(), Error> {
        if order.iter().any(|n| n == name) || visiting.iter().any(|n| n == name) {
            return Ok(());
        }
        if visiting.len() > 64 {
            return Err(Error::Uncaught(String::from("modules are nested too deep")));
        }
        let entry = self
            .es_modules
            .get(name)
            .ok_or_else(|| Self::missing(name))?;
        if entry.done {
            return Ok(());
        }
        if entry.program.is_none() {
            let program = parse_module(&entry.source).map_err(Error::Parse)?;
            if let Some(entry) = self.es_modules.get_mut(name) {
                entry.program = Some(program);
            }
        }
        let specs = self
            .es_modules
            .get(name)
            .and_then(|e| e.program.as_ref())
            .map(|p| p.imports.clone())
            .unwrap_or_default();
        visiting.push(String::from(name));
        for spec in specs {
            let target = resolve_specifier(name, &spec);
            self.visit_module(&target, order, visiting)?;
        }
        visiting.pop();
        order.push(String::from(name));
        Ok(())
    }

    fn namespace_of(&mut self, name: &str) -> Value {
        if let Some(ns) = self.es_modules.get(name).and_then(|e| e.namespace) {
            return ns;
        }
        let ns = Value::object(self.heap.alloc_object(None));
        if let Some(entry) = self.es_modules.get_mut(name) {
            entry.namespace = Some(ns);
        }
        ns
    }

    fn evaluate_module(&mut self, name: &str) -> Result<(), Error> {
        let program = match self.es_modules.get(name) {
            Some(e) if e.done => return Ok(()),
            Some(e) => e.program.clone().ok_or_else(|| Self::missing(name))?,
            None => return Err(Self::missing(name)),
        };
        self.namespace_of(name);
        let chunk = compile(&program).map_err(Error::Compile)?;
        self.module_stack.push(String::from(name));
        let saved = core::mem::replace(&mut self.script_name, Rc::from(name));
        let result = self.run(&chunk);
        self.script_name = saved;
        self.module_stack.pop();
        match result {
            Ok(_) => {
                if let Some(entry) = self.es_modules.get_mut(name) {
                    entry.done = true;
                }
                Ok(())
            }
            Err(RuntimeError::Thrown(v)) => Err(Error::Uncaught(self.describe_thrown(v))),
            Err(e) => Err(self.host_error(e)),
        }
    }

    /// The exports object of the module that is running.
    fn current_namespace(&mut self) -> RResult<Handle> {
        let name = self
            .module_stack
            .last()
            .cloned()
            .ok_or(RuntimeError::Type("only a module can use import or export"))?;
        self.namespace_of(&name)
            .as_object()
            .ok_or(RuntimeError::Internal("module namespace"))
    }
}

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    vm.define_native(global, "$moduleImport", |vm, _, a| {
        let spec = match a.first() {
            Some(v) if v.as_string().is_some() => vm.display(*v),
            _ => return Err(RuntimeError::Type("module name must be a string")),
        };
        let importer = vm
            .module_stack
            .last()
            .cloned()
            .ok_or(RuntimeError::Type("only a module can use import or export"))?;
        let target = resolve_specifier(&importer, &spec);
        if !vm.es_modules.contains_key(&target) {
            return Err(RuntimeError::Reference(format!(
                "cannot find module {spec}"
            )));
        }
        Ok(vm.namespace_of(&target))
    });
    // The exports of a module, an object of functions that read each value.
    vm.define_native(global, "$moduleExport", |vm, _, a| {
        let ns = vm.current_namespace()?;
        let source = a
            .first()
            .and_then(|v| v.as_object())
            .ok_or(RuntimeError::Type("exports must be an object"))?;
        let entries: Vec<(PropertyKey, Value)> = vm
            .heap
            .object(source)
            .own_keys()
            .filter_map(|k| match vm.heap.object(source).get_own(k) {
                Some(Property::Data { value, .. }) => Some((k, *value)),
                _ => None,
            })
            .collect();
        for (key, getter) in entries {
            vm.heap.define(
                ns,
                key,
                Property::Accessor {
                    get: getter,
                    set: Value::UNDEFINED,
                    flags: ENUMERABLE | CONFIGURABLE,
                },
            );
        }
        Ok(Value::UNDEFINED)
    });
    // `export * from`, all the exports of another module except the default one.
    vm.define_native(global, "$moduleExportAll", |vm, _, a| {
        let ns = vm.current_namespace()?;
        let other = a
            .first()
            .and_then(|v| v.as_object())
            .ok_or(RuntimeError::Type("exports must be an object"))?;
        let default = vm.heap.key("default");
        let accessors: Vec<(PropertyKey, Property)> = vm
            .heap
            .object(other)
            .own_keys()
            .filter(|k| *k != default)
            .filter_map(|k| vm.heap.object(other).get_own(k).copied().map(|p| (k, p)))
            .collect();
        for (key, property) in accessors {
            vm.heap.define(ns, key, property);
        }
        Ok(Value::UNDEFINED)
    });
}

#[cfg(test)]
mod tests {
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
}
