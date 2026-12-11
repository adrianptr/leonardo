//! `setTimeout`, `setInterval` and their friends, driven by the host.
//!
//! The machine keeps the pending timers. The host calls `Vm::run_timers`
//! whenever time has passed and sleeps until the delay it returns.

use super::*;

/// Callbacks run in one call of `run_timers` at most, so a script that keeps
/// scheduling zero delay timers cannot hold the host forever.
const MAX_PER_RUN: usize = 1000;

pub(super) struct Timer {
    id: u32,
    due: f64,
    /// Zero for a timeout, the period for an interval.
    interval: f64,
    callback: Value,
    args: Vec<Value>,
}

impl Timer {
    pub(super) fn roots(&self) -> impl Iterator<Item = Value> + '_ {
        core::iter::once(self.callback).chain(self.args.iter().copied())
    }
}

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    vm.define_native(global, "setTimeout", |vm, _, a| add_timer(vm, a, false));
    vm.define_native(global, "setInterval", |vm, _, a| add_timer(vm, a, true));
    vm.define_native(global, "clearTimeout", clear_timer);
    vm.define_native(global, "clearInterval", clear_timer);
    let performance = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    vm.define_value(global, "performance", Value::object(performance));
    vm.define_native(performance, "now", |vm, _, _| {
        Ok(Value::number((vm.monotonic)()))
    });
}

fn add_timer(vm: &mut Vm, args: &[Value], repeat: bool) -> RResult<Value> {
    let callback = args.first().copied().unwrap_or(Value::UNDEFINED);
    if matches!(vm.callable(callback), Callable::No) {
        return Err(RuntimeError::Type("timer callback is not a function"));
    }
    let delay = match args.get(1) {
        Some(v) => {
            let n = vm.to_number(*v)?;
            if n.is_nan() || n < 0.0 {
                0.0
            } else {
                n
            }
        }
        None => 0.0,
    };
    // A zero delay still lets the host breathe, as browsers do.
    let delay = delay.max(1.0);
    vm.next_timer += 1;
    let id = vm.next_timer;
    let due = (vm.monotonic)() + delay;
    vm.timers.push(Timer {
        id,
        due,
        interval: if repeat { delay } else { 0.0 },
        callback,
        args: args.iter().skip(2).copied().collect(),
    });
    Ok(Value::number(f64::from(id)))
}

fn clear_timer(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    if let Some(n) = args.first().and_then(|v| v.as_number()) {
        vm.timers.retain(|t| f64::from(t.id) != n);
    }
    Ok(Value::UNDEFINED)
}

impl Vm {
    /// Sets the source of the monotonic time, in milliseconds, that timers use.
    /// The default is the clock.
    pub fn set_monotonic(&mut self, monotonic: fn() -> f64) {
        self.monotonic = monotonic;
    }

    /// True when a timer is waiting.
    pub fn has_timers(&self) -> bool {
        !self.timers.is_empty()
    }

    /// Runs the timers that are due, and the promise jobs they cause, then
    /// returns how many milliseconds remain until the next timer, or `None`
    /// when no timer is left.
    pub fn run_timers(&mut self) -> Result<Option<f64>, Error> {
        for _ in 0..MAX_PER_RUN {
            let now = (self.monotonic)();
            let next = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.due <= now)
                .min_by(|(_, a), (_, b)| a.due.total_cmp(&b.due).then(a.id.cmp(&b.id)))
                .map(|(i, _)| i);
            let Some(index) = next else {
                break;
            };
            let timer = self.timers.remove(index);
            let (callback, args) = (timer.callback, timer.args.clone());
            if timer.interval > 0.0 {
                // Rescheduled before the callback runs so that it can clear itself.
                self.timers.push(Timer {
                    due: (timer.due + timer.interval).max(now + 1.0),
                    ..timer
                });
            }
            let at = self.pinned.len();
            self.pinned.push(callback);
            self.pinned.extend(args.iter().copied());
            let result = if self.preemptible {
                self.call_resumable_raw(callback, Value::UNDEFINED, &args)
            } else {
                self.call_value(callback, Value::UNDEFINED, &args)
            };
            self.pinned.truncate(at);
            match result {
                Ok(_) => {}
                Err(RuntimeError::Terminated) => return Err(Error::Terminated),
                Err(RuntimeError::Paused) => return Err(Error::Paused),
                Err(e) => {
                    let value = self.error_to_value(e);
                    let text = self.describe_thrown(value);
                    self.write_output(&alloc::format!("Uncaught {text}\n"));
                }
            }
            self.run_jobs()?;
        }
        let now = (self.monotonic)();
        Ok(self
            .timers
            .iter()
            .map(|t| (t.due - now).max(0.0))
            .min_by(f64::total_cmp))
    }

    /// The global object, for hosts that install their own functions.
    pub fn global_object(&self) -> Value {
        Value::object(self.realm.global)
    }

    /// Reads a property of a value by name, running getters.
    pub fn get_property(&mut self, target: Value, name: &str) -> Result<Value, Error> {
        let key = self.heap.intern(name);
        self.get_value(target, Key::Name(key))
            .map_err(Error::Runtime)
    }

    /// Makes an empty object and stores it as a property of the global object.
    pub fn host_object(&mut self, name: &str) -> Value {
        let object = self.heap.alloc_object(Some(self.realm.object_prototype));
        self.define_value(self.realm.global, name, Value::object(object));
        Value::object(object)
    }

    /// Stores a native function as a property of an object made by `host_object`.
    pub fn host_function(&mut self, object: Value, name: &'static str, function: NativeFn) {
        if let Some(h) = object.as_object() {
            self.define_native(h, name, function);
        }
    }

    /// Makes an object inside another one.
    pub fn host_child(&mut self, parent: Value, name: &str) -> Value {
        let object = self.heap.alloc_object(Some(self.realm.object_prototype));
        if let Some(h) = parent.as_object() {
            self.define_value(h, name, Value::object(object));
        }
        Value::object(object)
    }

    /// Makes a plain object whose properties are numbers, for hosts that report statistics.
    pub fn host_record(&mut self, fields: &[(&str, f64)]) -> Value {
        let object = self.heap.alloc_object(Some(self.realm.object_prototype));
        for (name, value) in fields {
            self.define_value(object, name, Value::number(*value));
        }
        Value::object(object)
    }

    /// Makes a string value.
    pub fn host_string(&mut self, text: &str) -> Value {
        self.heap.alloc_string(text)
    }

    /// Makes an array of the values.
    pub fn host_array(&mut self, items: Vec<Value>) -> Value {
        Value::object(
            self.heap
                .alloc_array(Some(self.realm.array_prototype), items),
        )
    }

    /// Sets a property of an object made by the host.
    pub fn host_set(&mut self, object: Value, name: &str, value: Value) {
        if let Some(h) = object.as_object() {
            self.define_value(h, name, value);
        }
    }

    /// The JSON text of a value, for messages between machines. `None` when the
    /// value has no JSON form (undefined, a function or a symbol).
    pub fn host_json_stringify(&mut self, value: Value) -> Result<Option<String>, Error> {
        let global = self.global_object();
        let json = self.get_property(global, "JSON")?;
        let function = self.get_property(json, "stringify")?;
        let at = self.pinned.len();
        self.pinned.push(value);
        let result = self.call_value(function, json, &[value]);
        self.pinned.truncate(at);
        let text = result.map_err(|e| match e {
            RuntimeError::Thrown(v) => Error::Uncaught(self.describe_thrown(v)),
            other => Error::Runtime(other),
        })?;
        Ok(text.as_string().map(|_| self.display(text)))
    }

    /// Reads JSON text into a value.
    pub fn host_json_parse(&mut self, text: &str) -> Result<Value, Error> {
        let global = self.global_object();
        let json = self.get_property(global, "JSON")?;
        let function = self.get_property(json, "parse")?;
        let text = self.heap.alloc_string(text);
        let at = self.pinned.len();
        self.pinned.push(text);
        let result = self.call_value(function, json, &[text]);
        self.pinned.truncate(at);
        result.map_err(|e| match e {
            RuntimeError::Thrown(v) => Error::Uncaught(self.describe_thrown(v)),
            other => Error::Runtime(other),
        })
    }

    /// Turns a value into text for messages, without failing.
    pub fn describe(&mut self, v: Value) -> String {
        // An error with a trace (the `debug` module) is shown with it.
        if let Ok(stack) = self.get_property(v, "stack") {
            if stack.as_string().is_some() {
                return self.display(stack);
            }
        }
        self.describe_thrown(v)
    }
}
