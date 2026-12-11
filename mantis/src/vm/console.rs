//! `console` and the way a machine reports text to its host.
//!
//! The host installs an output function with `Vm::set_output`. Without one,
//! everything printed is dropped.

use super::*;

/// Objects nested deeper than this are shown as `[Object]` or `[Array]`.
const MAX_DEPTH: usize = 3;
/// Items of a list shown before the rest is summarized.
const MAX_ITEMS: usize = 32;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let console = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    vm.define_value(global, "console", Value::object(console));
    for name in ["log", "info", "debug", "warn", "error"] {
        vm.define_native(console, name, console_print);
    }
}

fn console_print(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let mut line = String::new();
    for (i, v) in args.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        if let Some(h) = v.as_string() {
            line.push_str(&vm.heap.string_lossy(h));
        } else {
            let mut seen = Vec::new();
            vm.inspect(*v, 0, &mut seen, &mut line);
        }
    }
    line.push('\n');
    vm.write_output(&line);
    Ok(Value::UNDEFINED)
}

impl Vm {
    /// Installs the function that receives everything the machine prints.
    pub fn set_output(&mut self, output: fn(&str)) {
        self.output = Some(output);
    }

    /// Sends text to the host, if it listens.
    pub fn write_output(&self, text: &str) {
        if let Some(output) = self.output {
            output(text);
        }
    }

    /// Writes a readable form of a value, like a debugger would show it.
    /// It never runs scripts, so getters are only named.
    pub fn inspect(&mut self, v: Value, depth: usize, seen: &mut Vec<Handle>, out: &mut String) {
        if let Some(h) = v.as_string() {
            let text = self.heap.string_lossy(h);
            out.push('\'');
            out.push_str(&text);
            out.push('\'');
            return;
        }
        if let Some(b) = v.as_bigint() {
            out.push_str(&self.heap.bigint(b).to_decimal());
            out.push('n');
            return;
        }
        let Some(h) = v.as_object() else {
            out.push_str(&self.display(v));
            return;
        };
        if seen.contains(&h) {
            out.push_str("[Circular]");
            return;
        }
        match &self.heap.object(h).kind {
            ObjectKind::Function(f) => {
                let name = f.proto.name.clone().unwrap_or_default();
                match (f.proto.is_class, name.is_empty()) {
                    (true, true) => out.push_str("[class (anonymous)]"),
                    (true, false) => out.push_str(&alloc::format!("[class {name}]")),
                    (false, true) => out.push_str("[Function (anonymous)]"),
                    (false, false) => out.push_str(&alloc::format!("[Function: {name}]")),
                }
                return;
            }
            ObjectKind::Native(n) => {
                out.push_str(&alloc::format!("[Function: {}]", n.name));
                return;
            }
            ObjectKind::Proxy(p) => {
                // A proxy shows what it stands for.
                match p.target {
                    Some(t) => self.inspect(Value::object(t), depth, seen, out),
                    None => out.push_str("<revoked proxy>"),
                }
                return;
            }
            ObjectKind::Buffer(bytes) => {
                out.push_str(&alloc::format!(
                    "ArrayBuffer {{ byteLength: {} }}",
                    bytes.len()
                ));
                return;
            }
            ObjectKind::DataView(d) => {
                out.push_str(&alloc::format!(
                    "DataView {{ byteLength: {}, byteOffset: {} }}",
                    d.length,
                    d.offset
                ));
                return;
            }
            ObjectKind::Date(_) | ObjectKind::RegExp(_) | ObjectKind::Promise(_) => {
                let text = self.display(v);
                out.push_str(&text);
                return;
            }
            _ => {}
        }
        if self.is_error_object(h) {
            let name = self.property_text(h, self.realm.name);
            let message = self.property_text(h, self.realm.message);
            out.push_str(&name);
            if !message.is_empty() {
                out.push_str(": ");
                out.push_str(&message);
            }
            return;
        }
        if depth >= MAX_DEPTH {
            let is_array = matches!(self.heap.object(h).kind, ObjectKind::Array(_));
            out.push_str(if is_array { "[Array]" } else { "[Object]" });
            return;
        }
        seen.push(h);
        self.inspect_container(h, depth, seen, out);
        seen.pop();
    }

    fn inspect_container(
        &mut self,
        h: Handle,
        depth: usize,
        seen: &mut Vec<Handle>,
        out: &mut String,
    ) {
        let mut parts: Vec<String> = Vec::new();
        let mut open = '{';
        let mut close = '}';
        let mut prefix = String::new();
        let mut hidden = 0usize;
        match &self.heap.object(h).kind {
            ObjectKind::Array(items) => {
                open = '[';
                close = ']';
                let items = items.clone();
                hidden = items.len().saturating_sub(MAX_ITEMS);
                for item in items.into_iter().take(MAX_ITEMS) {
                    let mut part = String::new();
                    self.inspect(item, depth + 1, seen, &mut part);
                    parts.push(part);
                }
            }
            ObjectKind::Typed(t) => {
                open = '[';
                close = ']';
                prefix = alloc::format!("{}({}) ", t.kind.name(), t.length);
                let items = self.typed_values(h);
                hidden = items.len().saturating_sub(MAX_ITEMS);
                for item in items.into_iter().take(MAX_ITEMS) {
                    let mut part = String::new();
                    self.inspect(item, depth + 1, seen, &mut part);
                    parts.push(part);
                }
            }
            ObjectKind::Collection(c) => {
                let (is_set, weak) = (c.is_set, c.weak);
                let entries: Vec<(Value, Value)> = c.entries.iter().flatten().copied().collect();
                let name = match (weak, is_set) {
                    (false, false) => "Map",
                    (false, true) => "Set",
                    (true, false) => "WeakMap",
                    (true, true) => "WeakSet",
                };
                if weak {
                    out.push_str(&alloc::format!("{name} {{ <items unknown> }}"));
                    return;
                }
                prefix = alloc::format!("{name}({}) ", entries.len());
                hidden = entries.len().saturating_sub(MAX_ITEMS);
                for (k, v) in entries.into_iter().take(MAX_ITEMS) {
                    let mut part = String::new();
                    self.inspect(k, depth + 1, seen, &mut part);
                    if !is_set {
                        part.push_str(" => ");
                        self.inspect(v, depth + 1, seen, &mut part);
                    }
                    parts.push(part);
                }
            }
            _ => {}
        }
        if parts.is_empty() && !matches!(self.heap.object(h).kind, ObjectKind::Collection(_)) {
            // Own properties of a plain object, or the extra properties of an array.
        }
        let is_array = open == '[';
        let entries = self.own_enumerable(h);
        for (key, property) in entries {
            let PropertyKey::String(name) = key else {
                continue;
            };
            let name_text = self.heap.string_lossy(name);
            if is_array && parse_index(self.heap.string(name)).is_some() {
                continue;
            }
            let mut part = name_text;
            part.push_str(": ");
            match property {
                Property::Data { value, .. } => self.inspect(value, depth + 1, seen, &mut part),
                Property::Accessor { get, set, .. } => {
                    part.push_str(match (get.is_undefined(), set.is_undefined()) {
                        (false, false) => "[Getter/Setter]",
                        (false, true) => "[Getter]",
                        _ => "[Setter]",
                    })
                }
            }
            parts.push(part);
        }
        if hidden > 0 {
            parts.push(alloc::format!("... {hidden} more items"));
        }
        out.push_str(&prefix);
        if parts.is_empty() {
            out.push(open);
            out.push(close);
            return;
        }
        out.push(open);
        out.push(' ');
        out.push_str(&parts.join(", "));
        out.push(' ');
        out.push(close);
    }

    pub(super) fn is_error_object(&self, h: Handle) -> bool {
        let base = self.realm.errors[0];
        let mut current = self.heap.object(h).proto;
        while let Some(o) = current {
            if o == base {
                return true;
            }
            current = self.heap.object(o).proto;
        }
        false
    }

    /// The text of a property found on the object or its prototypes, without running scripts.
    fn property_text(&mut self, h: Handle, name: Handle) -> String {
        let key = PropertyKey::String(name);
        let mut current = Some(h);
        while let Some(o) = current {
            if let Some(Property::Data { value, .. }) = self.heap.object(o).get_own(key).copied() {
                return value
                    .as_string()
                    .map(|s| self.heap.string_lossy(s))
                    .unwrap_or_default();
            }
            current = self.heap.object(o).proto;
        }
        String::new()
    }
}
