//! The `debug` module, for stack traces and for looking inside a running machine.
//!
//! ```js
//! const debug = Mantis.require("debug");
//! debug.stack();               // [{ function, file, line, column }, ...] of the running code
//! new Error("x").stack;        // text with the trace, once the module is loaded
//! debug.setStackLimit(20);     // frames kept in a trace, 10 by default
//! debug.traceErrors(false);    // stop adding traces to errors
//! ```
//!
//! Until the module is loaded errors carry no trace and cost nothing extra.

use super::*;

/// How many frames an error trace keeps unless the script changes it.
const DEFAULT_STACK_LIMIT: usize = 10;

/// One entry of the call stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    /// The function name, or `None` for anonymous functions.
    pub function: Option<String>,
    /// True for the top level code of a script.
    pub is_script: bool,
    pub file: Rc<str>,
    /// Zero when the position is unknown.
    pub line: u32,
    pub column: u32,
}

impl StackFrame {
    /// The text of one line of a trace, without the indentation.
    pub fn describe(&self) -> String {
        let place = if self.line == 0 {
            format!("{}", self.file)
        } else {
            format!("{}:{}:{}", self.file, self.line, self.column)
        };
        match (&self.function, self.is_script) {
            (Some(name), false) => format!("at {name} ({place})"),
            (None, false) => format!("at <anonymous> ({place})"),
            (_, true) => format!("at {place}"),
        }
    }
}

pub(super) fn build(vm: &mut Vm) -> Value {
    vm.trace_errors = true;
    let module = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    vm.define_native(module, "stack", |vm, _, _| {
        let frames = vm.call_stack(usize::MAX);
        let mut items = Vec::new();
        for frame in frames {
            let object = vm.heap.alloc_object(Some(vm.realm.object_prototype));
            let name = frame.function.as_deref().unwrap_or("");
            let name = vm.heap.alloc_string(name);
            vm.define_value(object, "function", name);
            let file = vm.heap.alloc_string(&frame.file);
            vm.define_value(object, "file", file);
            vm.define_value(object, "line", Value::number(f64::from(frame.line)));
            vm.define_value(object, "column", Value::number(f64::from(frame.column)));
            items.push(Value::object(object));
        }
        Ok(Value::object(
            vm.heap.alloc_array(Some(vm.realm.array_prototype), items),
        ))
    });
    vm.define_native(module, "traceErrors", |vm, _, a| {
        let on = a.first().is_none_or(|v| vm.to_boolean(*v));
        vm.trace_errors = on;
        Ok(Value::UNDEFINED)
    });
    vm.define_native(module, "getStackLimit", |vm, _, _| {
        Ok(Value::number(vm.stack_limit as f64))
    });
    vm.define_native(module, "setStackLimit", |vm, _, a| {
        let n = vm.to_number(a.first().copied().unwrap_or(Value::UNDEFINED))?;
        if n.is_nan() || !(0.0..=1000.0).contains(&n) {
            return Err(RuntimeError::Range(
                "stack limit must be between 0 and 1000",
            ));
        }
        vm.stack_limit = n as usize;
        Ok(Value::UNDEFINED)
    });
    Value::object(module)
}

impl Vm {
    /// The default for `stack_limit`.
    pub(super) fn default_stack_limit() -> usize {
        DEFAULT_STACK_LIMIT
    }

    /// Sets the name shown in stack traces for scripts loaded from now on.
    pub fn set_script_name(&mut self, name: &str) {
        self.script_name = Rc::from(name);
    }

    /// The running calls, innermost first, at most `limit` of them.
    pub fn call_stack(&self, limit: usize) -> Vec<StackFrame> {
        let mut out = Vec::new();
        let top = self.frames.len();
        for (i, frame) in self.frames.iter().enumerate().rev() {
            if out.len() >= limit {
                break;
            }
            // The running frame keeps its counter in `cur_pc`, the others saved it
            // right after the instruction that made the call.
            let pc = if i + 1 == top { self.cur_pc } else { frame.pc };
            let at = pc.saturating_sub(1) as u32;
            let entry = frame.proto.lines.iter().rev().find(|e| e.pc <= at).copied();
            out.push(StackFrame {
                function: frame.proto.name.clone().filter(|n| !n.is_empty()),
                is_script: frame.proto.is_script,
                file: frame.proto.file.clone(),
                line: entry.map_or(0, |e| e.line),
                column: entry.map_or(0, |e| e.column),
            });
        }
        out
    }

    /// Adds a `stack` property with the trace to a new error, when traces are on.
    pub(super) fn attach_stack(&mut self, object: Handle) {
        if !self.trace_errors {
            return;
        }
        let this = Value::object(object);
        let header = match builtin_error_to_string(self, this, &[]) {
            Ok(v) => self.display(v),
            Err(_) => String::from("Error"),
        };
        let mut text = header;
        for frame in self.call_stack(self.stack_limit) {
            text.push_str("\n    ");
            text.push_str(&frame.describe());
        }
        let value = self.heap.alloc_string(&text);
        let key = self.heap.intern("stack");
        self.heap.define(
            object,
            PropertyKey::String(key),
            Property::Data {
                value,
                flags: WRITABLE | CONFIGURABLE,
            },
        );
    }
}
