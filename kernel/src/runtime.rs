//! The bridge between the native kernel and the JavaScript system: the
//! `Kernel` object that scripts use to reach hardware, and the event loop.

use crate::{cpu, events, host, memory};
use mantis::value::Value;
use mantis::vm::{RResult, RuntimeError, Vm};

/// Installs the `Kernel` object in the global scope.
pub fn install(vm: &mut Vm) {
    let kernel = vm.host_object("Kernel");
    vm.host_function(kernel, "ticks", |_, _, _| {
        Ok(Value::number(cpu::uptime_ms()))
    });
    vm.host_function(kernel, "breakpoint", |_, _, _| {
        cpu::trigger_breakpoint();
        Ok(Value::UNDEFINED)
    });
    vm.host_function(kernel, "breakpointsHandled", |_, _, _| {
        Ok(Value::number(cpu::breakpoints_handled() as f64))
    });
    vm.host_function(kernel, "halt", |_, _, _| cpu::halt_forever());
    let memory = vm.host_child(kernel, "memory");
    vm.host_function(memory, "stats", |vm, _, _| {
        let pages = memory::stats();
        let (heap_size, heap_free) = crate::heap_usage();
        Ok(vm.host_record(&[
            ("pageSize", pages.page_size as f64),
            ("totalPages", pages.total_pages as f64),
            ("freePages", pages.free_pages as f64),
            ("regions", pages.regions as f64),
            ("heapBytes", heap_size as f64),
            ("heapFreeBytes", heap_free as f64),
        ]))
    });
    let io = vm.host_child(kernel, "io");
    vm.host_function(io, "inb", |vm, _, a| {
        Ok(Value::number(f64::from(cpu::inb(port(vm, a, 0)?))))
    });
    vm.host_function(io, "inw", |vm, _, a| {
        Ok(Value::number(f64::from(cpu::inw(port(vm, a, 0)?))))
    });
    vm.host_function(io, "inl", |vm, _, a| {
        Ok(Value::number(f64::from(cpu::inl(port(vm, a, 0)?))))
    });
    vm.host_function(io, "outb", |vm, _, a| {
        cpu::outb(port(vm, a, 0)?, number(vm, a, 1)? as u8);
        Ok(Value::UNDEFINED)
    });
    vm.host_function(io, "outw", |vm, _, a| {
        cpu::outw(port(vm, a, 0)?, number(vm, a, 1)? as u16);
        Ok(Value::UNDEFINED)
    });
    vm.host_function(io, "outl", |vm, _, a| {
        cpu::outl(port(vm, a, 0)?, number(vm, a, 1)? as u32);
        Ok(Value::UNDEFINED)
    });
    let irq = vm.host_child(kernel, "irq");
    vm.host_function(irq, "enable", |vm, _, a| {
        cpu::enable_irq(irq_number(vm, a)?);
        Ok(Value::UNDEFINED)
    });
    vm.host_function(irq, "disable", |vm, _, a| {
        cpu::disable_irq(irq_number(vm, a)?);
        Ok(Value::UNDEFINED)
    });
}

fn number(vm: &mut Vm, args: &[Value], index: usize) -> RResult<f64> {
    vm.to_number(args.get(index).copied().unwrap_or(Value::UNDEFINED))
}

fn port(vm: &mut Vm, args: &[Value], index: usize) -> RResult<u16> {
    let n = number(vm, args, index)?;
    if (0.0..=65535.0).contains(&n) {
        Ok(n as u16)
    } else {
        Err(RuntimeError::Range("port is out of range"))
    }
}

fn irq_number(vm: &mut Vm, args: &[Value]) -> RResult<u8> {
    let n = number(vm, args, 0)?;
    if (0.0..16.0).contains(&n) {
        Ok(n as u8)
    } else {
        Err(RuntimeError::Range("irq is out of range"))
    }
}

/// Writes an error that a callback raised, without stopping anything.
fn report(vm: &mut Vm, what: &str, error: RuntimeError) {
    let text = match error {
        RuntimeError::Thrown(v) => vm.describe(v),
        other => alloc::format!("{other:?}"),
    };
    host::print(&alloc::format!("{what} failed, {text}\n"));
}

/// Hands an interrupt event to `Kernel.dispatch(vector, data)`, which the system defines.
fn dispatch(vm: &mut Vm, event: events::Event) {
    let global = vm.global_object();
    let Ok(kernel) = vm.get_property(global, "Kernel") else {
        return;
    };
    let Ok(handler) = vm.get_property(kernel, "dispatch") else {
        return;
    };
    if handler.is_undefined() {
        return;
    }
    let args = [
        Value::number(f64::from(event.vector)),
        Value::number(f64::from(event.data)),
    ];
    if let Err(e) = vm.call_value(handler, kernel, &args) {
        report(vm, "interrupt handler", e);
    }
}

/// Serves the system for ever. Each round delivers the interrupt events, runs
/// the promise jobs and the timers that are due, reports rejections nobody
/// handled, and sleeps until the next interrupt when nothing is left to do.
pub fn run(vm: &mut Vm) -> ! {
    loop {
        while let Some(event) = events::pop() {
            dispatch(vm, event);
        }
        if let Err(e) = vm.run_jobs() {
            host::print(&alloc::format!("job queue stopped, {e}\n"));
        }
        if let Err(e) = vm.run_timers() {
            host::print(&alloc::format!("timers stopped, {e}\n"));
        }
        for reason in vm.take_unhandled_rejections() {
            host::print(&alloc::format!("unhandled rejection, {reason}\n"));
        }
        if events::is_empty() && !vm.has_jobs() {
            cpu::idle();
        }
    }
}
