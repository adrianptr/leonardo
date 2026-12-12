//! ES modules. The host adds the source of every module by name and runs the
//! entry module. The `import` and `export` declarations of a module become
//! calls to three functions the engine provides while a module runs, see
//! `parser::parse_module`.
//!
//! The graph of imports is read first and the modules run one after the other,
//! the ones that are imported before the ones that import them, so a module
//! never starts another one in the middle of its own run. A cycle is allowed,
//! the module that runs first sees the other one empty until it has run.
//! Imported names are live, a module reads them from the exports of the other
//! one each time they are used.
//!
//! A module can `await` at its top level, its body then runs as an async
//! function and the modules that import it wait until it is done. The
//! expression `import(name)` gives a promise for the exports of a module.
//! When the module was not added yet the engine asks the function
//! `$moduleLoader(name)`, which a host defines and which gives back, as a
//! promise or at once, an object of sources by module name, the module and
//! everything it imports. All of this advances between the jobs of the host,
//! see `Vm::run_jobs`, never in the middle of a script.

use super::*;
use crate::ast::Program;
use crate::parser::parse_module;

/// Where a module is in its run.
#[derive(Clone)]
enum State {
    Idle,
    /// The top level awaits, the promise settles when the module is done.
    Awaiting(Handle),
    Done,
    Failed(String),
}

/// A module the host added.
pub(super) struct EsModule {
    source: String,
    program: Option<Program>,
    /// The object that holds the exports, made when it is first needed.
    pub(super) namespace: Option<Value>,
    state: State,
}

impl EsModule {
    /// The promise of the top level while the module awaits.
    pub(super) fn awaiting_root(&self) -> Option<Value> {
        match self.state {
            State::Awaiting(p) => Some(Value::object(p)),
            _ => None,
        }
    }
}

/// What must run so that one module is ready, for the first run of the host or for an `import()`.
struct Task {
    entry: String,
    /// The modules still to run, the next one last. Empty until planned.
    order: Vec<String>,
    planned: bool,
    /// The promise of the loader while the sources are on their way.
    loading: Option<Handle>,
    /// The promise given to `import()`, none for the run of the host.
    result: Option<Handle>,
}

/// Where the run of the modules is. A preemptible machine can pause in the
/// middle of a module, `resume` then finishes it and goes on.
#[derive(Default)]
pub(super) struct Running {
    tasks: Vec<Task>,
    /// The module that runs or is paused, and the script name to put back after it.
    pub(super) current: Option<(String, Rc<str>)>,
    /// Something changed that the next pause between jobs must look at.
    pub(super) wanted: bool,
}

impl Running {
    /// The values the collector must keep.
    pub(super) fn roots(&self) -> Vec<Value> {
        let mut roots = Vec::new();
        for task in &self.tasks {
            roots.extend(task.loading.map(Value::object));
            roots.extend(task.result.map(Value::object));
        }
        roots
    }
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
                state: State::Idle,
            },
        );
    }

    /// True when a module of this name was added already, a host can skip loading it again.
    pub fn has_module(&self, name: &str) -> bool {
        self.es_modules.contains_key(name)
    }

    /// The names a module imports, as written in its source. A host reads them
    /// to know which modules to add before it runs the first one.
    pub fn module_imports(source: &str) -> Result<Vec<String>, Error> {
        Ok(parse_module(source).map_err(Error::Parse)?.imports)
    }

    /// Runs a module and the ones it imports, unless they ran already, and
    /// returns the object that holds its exports. On a preemptible machine it
    /// can return `Error::Paused`, `resume` goes on and ends the whole run.
    /// A module that awaits at its top level is not done when this returns,
    /// the host goes on with `run_jobs`.
    pub fn run_module(&mut self, name: &str) -> Result<Value, Error> {
        if self.module_run.current.is_some() {
            return Err(Error::Runtime(RuntimeError::Internal(
                "modules are already running",
            )));
        }
        let order = self.plan_modules(name)?;
        self.module_run.tasks.push(Task {
            entry: String::from(name),
            order,
            planned: true,
            loading: None,
            result: None,
        });
        self.pump_modules()?;
        Ok(self.namespace_of(name))
    }

    /// The modules below an entry in running order, the next one last.
    fn plan_modules(&mut self, name: &str) -> Result<Vec<String>, Error> {
        let mut order = Vec::new();
        let mut visiting = Vec::new();
        self.visit_module(name, &mut order, &mut visiting)?;
        order.reverse();
        Ok(order)
    }

    /// A paused module went on, finish it and run the rest.
    pub(super) fn module_resumed(&mut self, result: RResult<Value>) -> Result<Value, Error> {
        self.finish_module(result)?;
        self.pump_modules()?;
        Ok(Value::UNDEFINED)
    }

    fn missing(name: &str) -> Error {
        Error::Uncaught(format!("cannot find module {name}"))
    }

    /// Moves every waiting task as far as it can go. An error of the run of
    /// the host is returned, the ones of an `import()` reject its promise.
    pub(super) fn pump_modules(&mut self) -> Result<(), Error> {
        self.module_run.wanted = false;
        self.settle_awaiting();
        let mut index = 0;
        let mut failure = None;
        while index < self.module_run.tasks.len() {
            match self.advance_task(index) {
                Ok(false) => index += 1,
                Ok(true) => {
                    let task = self.module_run.tasks.remove(index);
                    self.finish_task(task, Ok(()));
                }
                Err(Error::Paused) => return Err(Error::Paused),
                Err(e) => {
                    let task = self.module_run.tasks.remove(index);
                    if task.result.is_none() && failure.is_none() {
                        failure = Some(e);
                    } else {
                        self.finish_task(task, Err(e));
                    }
                }
            }
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Looks at the modules that wait for their top level to end.
    fn settle_awaiting(&mut self) {
        let waiting: Vec<(String, Handle)> = self
            .es_modules
            .iter()
            .filter_map(|(name, m)| match m.state {
                State::Awaiting(p) => Some((name.clone(), p)),
                _ => None,
            })
            .collect();
        for (name, promise) in waiting {
            let Some(data) = self.promise_data(promise) else {
                continue;
            };
            let (state, value) = (data.state, data.value);
            let next = match state {
                PromiseState::Pending => continue,
                PromiseState::Fulfilled => State::Done,
                PromiseState::Rejected => State::Failed(self.describe_thrown(value)),
            };
            if let Some(module) = self.es_modules.get_mut(&name) {
                module.state = next;
            }
        }
    }

    /// Moves one task forward. True when its module is ready.
    fn advance_task(&mut self, index: usize) -> Result<bool, Error> {
        if self.module_run.current.is_some() {
            return Ok(false);
        }
        loop {
            if let Some(loading) = self.module_run.tasks[index].loading {
                let Some(data) = self.promise_data(loading) else {
                    return Ok(false);
                };
                let (state, value) = (data.state, data.value);
                match state {
                    PromiseState::Pending => return Ok(false),
                    PromiseState::Rejected => {
                        let text = self.describe_thrown(value);
                        return Err(Error::Uncaught(text));
                    }
                    PromiseState::Fulfilled => {
                        self.add_loaded(value)?;
                        self.module_run.tasks[index].loading = None;
                    }
                }
            }
            if !self.module_run.tasks[index].planned {
                let entry = self.module_run.tasks[index].entry.clone();
                let order = self.plan_modules(&entry)?;
                let task = &mut self.module_run.tasks[index];
                task.order = order;
                task.planned = true;
            }
            let Some(next) = self.module_run.tasks[index].order.last().cloned() else {
                return Ok(true);
            };
            let state = self
                .es_modules
                .get(&next)
                .map(|m| m.state.clone())
                .ok_or_else(|| Self::missing(&next))?;
            match state {
                State::Done => {
                    self.module_run.tasks[index].order.pop();
                }
                State::Failed(text) => return Err(Error::Uncaught(text)),
                State::Awaiting(_) => return Ok(false),
                State::Idle => {
                    self.evaluate_module(&next)?;
                }
            }
        }
    }

    /// Adds the modules an object of sources holds, except the ones the machine has.
    fn add_loaded(&mut self, bundle: Value) -> Result<(), Error> {
        let Some(object) = bundle.as_object() else {
            return Err(Error::Uncaught(String::from(
                "the module loader must give an object of sources",
            )));
        };
        let keys: Vec<PropertyKey> = self.heap.object(object).own_keys().collect();
        for key in keys {
            let PropertyKey::String(handle) = key else {
                continue;
            };
            let name = String::from_utf16_lossy(self.heap.string(handle));
            if self.es_modules.contains_key(&name) {
                continue;
            }
            let value = self
                .get_value(bundle, Key::Name(handle))
                .map_err(Error::Runtime)?;
            let source = self.display(value);
            self.add_module(&name, &source);
        }
        Ok(())
    }

    /// A task ended, give the promise of `import()` its answer.
    fn finish_task(&mut self, task: Task, outcome: Result<(), Error>) {
        let Some(promise) = task.result else {
            return;
        };
        match outcome {
            Ok(()) => {
                let namespace = self.namespace_of(&task.entry);
                let _ = self.resolve_promise(promise, namespace);
            }
            Err(e) => {
                let reason = self.new_error(ErrorKind::Error, &format!("{e}"));
                self.reject_promise(promise, reason);
            }
        }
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
        if matches!(entry.state, State::Done) {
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
            Some(e) if matches!(e.state, State::Done) => return Ok(()),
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
        let awaits = self
            .es_modules
            .get(&name)
            .and_then(|m| m.program.as_ref())
            .is_some_and(|p| p.top_level_await);
        let state = match result {
            Ok(value) if awaits => match self.as_promise(value) {
                Some(promise) => {
                    let pump = self.pump_function();
                    self.perform_then(promise, pump, pump, None);
                    State::Awaiting(promise)
                }
                None => State::Done,
            },
            Ok(_) => State::Done,
            Err(e) => {
                let text = match e {
                    RuntimeError::Thrown(v) => self.describe_thrown(v),
                    other => format!("{}", self.host_error(other)),
                };
                State::Failed(text)
            }
        };
        let failed = match &state {
            State::Failed(text) => Some(text.clone()),
            _ => None,
        };
        if let Some(module) = self.es_modules.get_mut(&name) {
            module.state = state;
        }
        match failed {
            Some(text) => Err(Error::Uncaught(text)),
            None => Ok(()),
        }
    }

    /// The function that asks for a look at the modules when a promise settles.
    fn pump_function(&mut self) -> Value {
        let global = Value::object(self.realm.global);
        let key = self.heap.intern("$modulePump");
        self.get_value(global, Key::Name(key))
            .unwrap_or(Value::UNDEFINED)
    }

    /// Starts the run for `import(name)` and returns its promise.
    fn dynamic_import(&mut self, target: String) -> Value {
        let promise = self.new_promise();
        let at = self.pinned.len();
        self.pinned.push(Value::object(promise));
        let mut loading = None;
        let mut failure = None;
        if !self.es_modules.contains_key(&target) {
            let global = Value::object(self.realm.global);
            let key = self.heap.intern("$moduleLoader");
            let loader = self
                .get_value(global, Key::Name(key))
                .unwrap_or(Value::UNDEFINED);
            if matches!(self.callable(loader), Callable::No) {
                failure = Some(format!("cannot find module {target}"));
            } else {
                let name = self.heap.alloc_string(&target);
                let outcome = self
                    .call_value(loader, Value::UNDEFINED, &[name])
                    .and_then(|v| self.coerce_promise(v));
                match outcome {
                    Ok(p) => {
                        let pump = self.pump_function();
                        self.perform_then(p, pump, pump, None);
                        loading = Some(p);
                    }
                    Err(e) => {
                        let value = self.error_to_value(e);
                        failure = Some(self.describe_thrown(value));
                    }
                }
            }
        }
        self.pinned.truncate(at);
        if let Some(text) = failure {
            let reason = self.new_error(ErrorKind::Error, &text);
            self.reject_promise(promise, reason);
            return Value::object(promise);
        }
        self.module_run.tasks.push(Task {
            entry: target,
            order: Vec::new(),
            planned: false,
            loading,
            result: Some(promise),
        });
        self.module_run.wanted = true;
        Value::object(promise)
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
    // Asks for a look at the modules, the host does it between jobs.
    vm.define_native(global, "$modulePump", |vm, _, _| {
        vm.module_run.wanted = true;
        Ok(Value::UNDEFINED)
    });
    vm.define_native(global, "$moduleSelf", |vm, _, _| {
        let name = vm.module_stack.last().cloned().unwrap_or_default();
        Ok(vm.heap.alloc_string(&name))
    });
    vm.define_native(global, "$moduleDynamic", |vm, _, a| {
        let spec = vm.display(a.first().copied().unwrap_or(Value::UNDEFINED));
        let importer = vm.display(a.get(1).copied().unwrap_or(Value::UNDEFINED));
        let target = resolve_specifier(&importer, &spec);
        Ok(vm.dynamic_import(target))
    });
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
