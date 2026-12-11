//! Optional engine modules.
//!
//! A module costs nothing until a script asks for it with
//! `Mantis.require(name)`, or the host calls `Vm::enable_module`. The host can
//! limit which modules a script may reach with `Vm::allow_modules`.

use super::*;

/// The modules the engine knows, with the function that builds each one.
/// Builds a module object on first use.
type Builder = fn(&mut Vm) -> Value;

const MODULES: [(&str, Builder); 2] = [("memory", memory::build), ("debug", debug::build)];

pub(super) fn install(vm: &mut Vm) {
    let mantis = vm.host_object("Mantis");
    vm.host_function(mantis, "require", |vm, _, a| {
        let name = match a.first() {
            Some(v) if v.as_string().is_some() => vm.display(*v),
            _ => return Err(RuntimeError::Type("module name must be a string")),
        };
        vm.module(&name)
            .ok_or(RuntimeError::Range("unknown or forbidden module"))
    });
    vm.host_function(mantis, "modules", |vm, _, _| {
        let mut names: Vec<Value> = Vec::new();
        for (name, _) in MODULES {
            if vm.module_allowed(name) {
                names.push(vm.heap.alloc_string(name));
            }
        }
        Ok(Value::object(
            vm.heap.alloc_array(Some(vm.realm.array_prototype), names),
        ))
    });
}

impl Vm {
    fn module_allowed(&self, name: &str) -> bool {
        self.allowed_modules
            .as_ref()
            .is_none_or(|list| list.iter().any(|n| n == name))
    }

    /// Limits the optional modules that scripts can reach to the listed ones.
    pub fn allow_modules(&mut self, names: &[&str]) {
        self.allowed_modules = Some(names.iter().map(|n| String::from(*n)).collect());
    }

    /// Builds an optional module on first use and returns it, or `None` when
    /// the name is unknown or the host does not allow it.
    pub fn module(&mut self, name: &str) -> Option<Value> {
        if !self.module_allowed(name) {
            return None;
        }
        if let Some((_, v)) = self.modules.iter().find(|(n, _)| *n == name) {
            return Some(*v);
        }
        let (known, build) = MODULES.iter().find(|(n, _)| *n == name)?;
        let value = build(self);
        self.modules.push((known, value));
        Some(value)
    }

    /// The same as `Mantis.require`, for the host.
    pub fn enable_module(&mut self, name: &str) -> Option<Value> {
        self.module(name)
    }
}
