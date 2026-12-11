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

/// Where the run of the modules is. A preemptible machine can pause in the
/// middle of a module, `resume` then finishes it and goes on with the others.
#[derive(Default)]
pub(super) struct Running {
    /// The modules that did not start yet, the next one last.
    queue: Vec<String>,
    /// The module that runs or is paused, and the script name to put back after it.
    pub(super) current: Option<(String, Rc<str>)>,
    entry: String,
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

    /// The names a module imports, as written in its source. A host reads them
    /// to know which modules to add before it runs the first one.
    pub fn module_imports(source: &str) -> Result<Vec<String>, Error> {
        Ok(parse_module(source).map_err(Error::Parse)?.imports)
    }

    /// Runs a module and the ones it imports, unless they ran already, and
    /// returns the object that holds its exports. On a preemptible machine it
    /// can return `Error::Paused`, `resume` goes on and ends the whole run.
    pub fn run_module(&mut self, name: &str) -> Result<Value, Error> {
        if self.module_run.current.is_some() || !self.module_run.queue.is_empty() {
            return Err(Error::Runtime(RuntimeError::Internal(
                "modules are already running",
            )));
        }
        let mut order = Vec::new();
        let mut visiting = Vec::new();
        self.visit_module(name, &mut order, &mut visiting)?;
        order.reverse();
        self.module_run.queue = order;
        self.module_run.entry = String::from(name);
        self.continue_modules()?;
        Ok(self.namespace_of(name))
    }

    /// Starts the waiting modules one after the other.
    fn continue_modules(&mut self) -> Result<(), Error> {
        while let Some(next) = self.module_run.queue.pop() {
            if let Err(e) = self.evaluate_module(&next) {
                if !matches!(e, Error::Paused) {
                    self.module_run.queue.clear();
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// A paused module went on, finish it and run the rest.
    pub(super) fn module_resumed(&mut self, result: RResult<Value>) -> Result<Value, Error> {
        self.finish_module(result)?;
        self.continue_modules()?;
        let entry = self.module_run.entry.clone();
        Ok(self.namespace_of(&entry))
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
        self.module_run.current = Some((String::from(name), saved));
        let result = self.run(&chunk);
        self.finish_module(result)
    }

    /// Ends the bookkeeping of the module that ran, unless it only paused.
    fn finish_module(&mut self, result: RResult<Value>) -> Result<(), Error> {
        if matches!(result, Err(RuntimeError::Paused)) {
            return Err(Error::Paused);
        }
        let Some((name, saved)) = self.module_run.current.take() else {
            return Err(Error::Runtime(RuntimeError::Internal("no module runs")));
        };
        self.script_name = saved;
        self.module_stack.pop();
        match result {
            Ok(_) => {
                if let Some(entry) = self.es_modules.get_mut(&name) {
                    entry.done = true;
                }
                Ok(())
            }
            Err(e) => {
                self.module_run.queue.clear();
                Err(match e {
                    RuntimeError::Thrown(v) => Error::Uncaught(self.describe_thrown(v)),
                    other => self.host_error(other),
                })
            }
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
#[path = "../../tests/vm/esmodules/tests.rs"]
mod tests;
