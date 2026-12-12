//! The bridge between the native kernel and the JavaScript system: the
//! `Kernel` object that scripts use to reach hardware, and the event loop.

use crate::{cpu, events, host, memory, process};
use mantis::value::Value;
use mantis::vm::{RResult, RuntimeError, Vm};

/// The vector `Kernel.dispatch` gets when processes sent messages to the kernel.
pub const MAIL_VECTOR: u8 = 0x40;

/// Data files that came with the boot image, by name. They are set once at boot.
static FILES: core::sync::atomic::AtomicPtr<(&'static str, &'static str)> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
static FILE_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Remembers the data files of the boot image.
pub fn set_files(files: &'static [(&'static str, &'static str)]) {
    use core::sync::atomic::Ordering;
    FILE_COUNT.store(files.len(), Ordering::SeqCst);
    FILES.store(files.as_ptr().cast_mut(), Ordering::SeqCst);
}

fn files() -> &'static [(&'static str, &'static str)] {
    use core::sync::atomic::Ordering;
    let pointer = FILES.load(Ordering::SeqCst);
    if pointer.is_null() {
        return &[];
    }
    // SAFETY: the pointer and the count come from one static slice stored by set_files.
    unsafe { core::slice::from_raw_parts(pointer, FILE_COUNT.load(Ordering::SeqCst)) }
}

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
    // The names of the data files of the boot image, and the text of one of them.
    vm.host_function(kernel, "resources", |vm, _, _| {
        let items = files().iter().map(|(n, _)| vm.host_string(n)).collect();
        Ok(vm.host_array(items))
    });
    vm.host_function(kernel, "resource", |vm, _, a| {
        let name = vm.display(a.first().copied().unwrap_or(Value::UNDEFINED));
        Ok(match files().iter().find(|(n, _)| *n == name) {
            Some((_, text)) => vm.host_string(text),
            None => Value::UNDEFINED,
        })
    });
    let module = vm.host_child(kernel, "module");
    // True when the engine has a module of this name, such as the ones in the boot image.
    vm.host_function(module, "loaded", |vm, _, a| {
        let name = vm.display(a.first().copied().unwrap_or(Value::UNDEFINED));
        Ok(Value::bool(vm.has_module(&name)))
    });
    // The names that a module imports, so a loader can fetch them before the module runs.
    vm.host_function(module, "imports", |vm, _, a| {
        let source = vm.display(a.first().copied().unwrap_or(Value::UNDEFINED));
        let names = Vm::module_imports(&source)
            .map_err(|e| RuntimeError::Reference(alloc::format!("{e}")))?;
        let items = names.iter().map(|n| vm.host_string(n)).collect();
        Ok(vm.host_array(items))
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
    let cpu_object = vm.host_child(kernel, "cpu");
    vm.host_function(cpu_object, "list", |vm, _, _| {
        let mut items = alloc::vec::Vec::new();
        if let Some(machine) = crate::acpi::machine() {
            for cpu in &machine.cpus {
                let ticks = if cpu.apic_id == crate::apic::local_id() {
                    cpu::ticks()
                } else {
                    crate::smp::core_ticks(cpu.apic_id)
                };
                let object = vm.host_record(&[
                    ("apicId", f64::from(cpu.apic_id)),
                    ("ticks", ticks as f64),
                    ("turns", crate::smp::core_turns(cpu.apic_id) as f64),
                ]);
                vm.host_set(object, "enabled", Value::bool(cpu.enabled));
                items.push(object);
            }
        }
        Ok(vm.host_array(items))
    });
    vm.host_function(cpu_object, "info", |vm, _, _| {
        let Some(machine) = crate::acpi::machine() else {
            return Ok(Value::NULL);
        };
        let record = vm.host_record(&[
            ("cpus", machine.cpus.len() as f64),
            (
                "enabled",
                machine.cpus.iter().filter(|c| c.enabled).count() as f64,
            ),
            ("localApic", machine.local_apic as f64),
            ("ioApics", machine.io_apics.len() as f64),
            ("overrides", machine.overrides.len() as f64),
        ]);
        vm.host_set(record, "apic", Value::bool(crate::apic::active()));
        vm.host_set(
            record,
            "started",
            Value::number(crate::smp::started() as f64),
        );
        Ok(record)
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
    let display = vm.host_child(kernel, "display");
    vm.host_function(display, "info", |vm, _, _| {
        Ok(match crate::framebuffer::size() {
            Some((width, height)) => {
                vm.host_record(&[("width", width as f64), ("height", height as f64)])
            }
            None => Value::NULL,
        })
    });
    install_device(vm, kernel);
    let irq = vm.host_child(kernel, "irq");
    vm.host_function(irq, "enable", |vm, _, a| {
        cpu::enable_irq(irq_number(vm, a)?);
        Ok(Value::UNDEFINED)
    });
    vm.host_function(irq, "disable", |vm, _, a| {
        cpu::disable_irq(irq_number(vm, a)?);
        Ok(Value::UNDEFINED)
    });
    install_msi(vm, kernel);
    install_process(vm, kernel);
}

/// Message signaled interrupts. A device writes a data word to an address and
/// the processor raises the vector that the word names, all raised on the
/// processor that runs the kernel JavaScript.
fn install_msi(vm: &mut Vm, kernel: Value) {
    let msi = vm.host_child(kernel, "msi");
    // The address a device writes to, or null when the interrupt controllers of the board do not run.
    vm.host_function(msi, "address", |_, _, _| {
        Ok(if crate::apic::active() {
            Value::number((0xFEE0_0000u32 | (crate::apic::local_id() << 12)) as f64)
        } else {
            Value::NULL
        })
    });
    // The data word for one of the 16 vectors.
    vm.host_function(msi, "data", |vm, _, a| {
        let index = number(vm, a, 0)? as usize;
        if index >= cpu::MSI_VECTORS {
            return Err(RuntimeError::Range("msi vector is out of range"));
        }
        Ok(Value::number((cpu::MSI_BASE + index) as f64))
    });
    vm.host_function(msi, "count", |vm, _, a| {
        Ok(Value::number(
            cpu::msi_count(number(vm, a, 0)? as usize) as f64
        ))
    });
    // Sleeps until the count of a vector moves past `seen` or `ms` milliseconds
    // pass, then returns the count.
    vm.host_function(msi, "wait", |vm, _, a| {
        let index = number(vm, a, 0)? as usize;
        let seen = number(vm, a, 1)? as u64;
        let deadline = cpu::uptime_ms() + number(vm, a, 2)?;
        while cpu::msi_count(index) == seen && cpu::uptime_ms() < deadline {
            cpu::wait_msi(index, seen);
        }
        Ok(Value::number(cpu::msi_count(index) as f64))
    });
}

fn report_object(vm: &mut Vm, pid: u32, report: &process::Report) -> Value {
    let object = vm.host_record(&[("pid", f64::from(pid))]);
    let state = vm.host_string(report.state.name());
    vm.host_set(object, "state", state);
    if let Some(error) = &report.error {
        let text = vm.host_string(error);
        vm.host_set(object, "error", text);
    }
    if let Some(wake) = report.wake_in {
        vm.host_set(object, "wake", Value::number(wake));
    }
    object
}

fn install_process(vm: &mut Vm, kernel: Value) {
    let table = vm.host_child(kernel, "process");
    vm.host_function(table, "spawn", |vm, _, a| {
        let name = vm.display(a.first().copied().unwrap_or(Value::UNDEFINED));
        let source = vm.display(a.get(1).copied().unwrap_or(Value::UNDEFINED));
        let mut memory = process::DEFAULT_MEMORY;
        let mut start_ms = process::DEFAULT_START_MS;
        let mut cpu_limit = None;
        if let Some(options) = a.get(2).copied().filter(|o| o.as_object().is_some()) {
            if let Ok(v) = vm.get_property(options, "memoryLimit") {
                if v.is_number() {
                    memory = vm.to_number(v)? as usize;
                }
            }
            if let Ok(v) = vm.get_property(options, "slice") {
                if v.is_number() {
                    start_ms = vm.to_number(v)? as u64;
                }
            }
            if let Ok(v) = vm.get_property(options, "cpuLimit") {
                if v.is_number() {
                    cpu_limit = Some(vm.to_number(v)? as u64);
                }
            }
        }
        match process::spawn(&name, &source, memory, start_ms, cpu_limit) {
            Ok(pid) => Ok(Value::number(f64::from(pid))),
            Err(_) => Err(RuntimeError::Type("the process could not start")),
        }
    });
    vm.host_function(table, "run", |vm, _, a| {
        let pid = number(vm, a, 0)? as u32;
        let ms = number(vm, a, 1).unwrap_or(4.0).max(1.0) as u64;
        match process::run(pid, ms) {
            Some(report) => Ok(report_object(vm, pid, &report)),
            None => Err(RuntimeError::Range("no such process")),
        }
    });
    // Runs turns of several processes at the same time, one per processor.
    vm.host_function(table, "runAll", |vm, _, a| {
        // The jobs come as text, "pid:milliseconds" separated by commas.
        let text = vm.display(a.first().copied().unwrap_or(Value::UNDEFINED));
        let mut jobs = alloc::vec::Vec::new();
        for part in text.split(',').filter(|p| !p.is_empty()) {
            let mut fields = part.split(':');
            let pid = fields.next().and_then(|f| f.trim().parse::<u32>().ok());
            let ms = fields.next().and_then(|f| f.trim().parse::<u64>().ok());
            let Some(pid) = pid else {
                return Err(RuntimeError::Type("every job needs a pid"));
            };
            jobs.push((pid, ms.unwrap_or(4).max(1)));
        }
        let answers = process::run_all(&jobs);
        let mut items = alloc::vec::Vec::new();
        for (i, answer) in answers.iter().enumerate() {
            items.push(match answer {
                Some(report) => report_object(vm, jobs[i].0, report),
                None => Value::NULL,
            });
        }
        Ok(vm.host_array(items))
    });
    // The messages that processes sent to the kernel, as arrays of the sender and the text.
    vm.host_function(table, "takeMessages", |vm, _, _| {
        let mut list = alloc::vec::Vec::new();
        for (from, text) in process::take_kernel_mail() {
            let text = vm.host_string(&text);
            list.push(vm.host_array(alloc::vec![Value::number(f64::from(from)), text]));
        }
        Ok(vm.host_array(list))
    });
    // Script that runs in every new process before its own source.
    vm.host_function(table, "setPrelude", |vm, _, a| {
        let text = vm.display(a.first().copied().unwrap_or(Value::UNDEFINED));
        process::set_prelude(&text);
        Ok(Value::UNDEFINED)
    });
    vm.host_function(table, "send", |vm, _, a| {
        let to = number(vm, a, 0)? as u32;
        let value = a.get(1).copied().unwrap_or(Value::UNDEFINED);
        let Ok(Some(text)) = vm.host_json_stringify(value) else {
            return Err(RuntimeError::Type("the message cannot be sent"));
        };
        process::send(0, to, text).map_err(RuntimeError::Range)?;
        Ok(Value::UNDEFINED)
    });
    vm.host_function(table, "stackUsed", |vm, _, a| {
        let pid = number(vm, a, 0)? as u32;
        Ok(process::stack_used(pid).map_or(Value::NULL, |n| Value::number(n as f64)))
    });
    // Swapping, the contents of a process go to the swap area in pieces of one page.
    // swapKinds gives a byte per page, 0 zero, 1 untouched stack, 2 data.
    vm.host_function(table, "swapKinds", |vm, _, a| {
        let pid = number(vm, a, 0)? as u32;
        Ok(match process::swap_kinds(pid) {
            Some(kinds) => vm.host_uint8_array(&kinds).unwrap_or(Value::NULL),
            None => Value::NULL,
        })
    });
    vm.host_function(table, "swapPage", |vm, _, a| {
        let (pid, index) = (number(vm, a, 0)? as u32, number(vm, a, 1)? as usize);
        Ok(match process::swap_page(pid, index) {
            Some(bytes) => vm.host_uint8_array(&bytes).unwrap_or(Value::NULL),
            None => Value::NULL,
        })
    });
    vm.host_function(table, "swapOut", |vm, _, a| {
        Ok(Value::bool(process::swap_out(number(vm, a, 0)? as u32)))
    });
    vm.host_function(table, "swapIn", |vm, _, a| {
        let pid = number(vm, a, 0)? as u32;
        let kinds = a.get(1).copied().unwrap_or(Value::UNDEFINED);
        let Some(kinds) = vm.host_bytes_mut(kinds) else {
            return Err(RuntimeError::Type("the kinds must be a Uint8Array"));
        };
        let kinds = kinds.to_vec();
        Ok(Value::bool(process::swap_in(pid, &kinds)))
    });
    vm.host_function(table, "swapWrite", |vm, _, a| {
        let (pid, index) = (number(vm, a, 0)? as u32, number(vm, a, 1)? as usize);
        let data = a.get(2).copied().unwrap_or(Value::UNDEFINED);
        let Some(bytes) = vm.host_bytes_mut(data) else {
            return Err(RuntimeError::Type("the page must be a Uint8Array"));
        };
        let bytes = bytes.to_vec();
        Ok(Value::bool(process::swap_write(pid, index, &bytes)))
    });
    vm.host_function(table, "kill", |vm, _, a| {
        let pid = number(vm, a, 0)? as u32;
        Ok(Value::bool(process::kill(pid)))
    });
    vm.host_function(table, "list", |vm, _, _| {
        let mut items = alloc::vec::Vec::new();
        for info in process::list() {
            let object = vm.host_record(&[
                ("pid", f64::from(info.pid)),
                ("mail", info.mail as f64),
                ("heapBytes", info.heap_bytes as f64),
                ("cpu", info.cpu as f64),
            ]);
            vm.host_set(object, "swapped", Value::bool(info.swapped));
            vm.host_set(object, "pages", Value::number(info.resident_pages as f64));
            let name = vm.host_string(&info.name);
            vm.host_set(object, "name", name);
            let state = vm.host_string(info.state.name());
            vm.host_set(object, "state", state);
            if let Some(wake) = info.wake_in {
                vm.host_set(object, "wake", Value::number(wake));
            }
            items.push(object);
        }
        Ok(vm.host_array(items))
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
        // Processes that wrote to the kernel are answered by the system.
        if process::kernel_mail_pending() {
            dispatch(
                vm,
                events::Event {
                    vector: MAIL_VECTOR,
                    data: 0,
                },
            );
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
        if events::is_empty() && !vm.has_jobs() && !process::kernel_mail_pending() {
            cpu::idle();
        }
    }
}

/// An address from a script, a number below 2 to the 53rd power.
fn address(vm: &mut Vm, args: &[Value], index: usize) -> RResult<usize> {
    let n = number(vm, args, index)?;
    if (0.0..9_007_199_254_740_992.0).contains(&n) {
        Ok(n as usize)
    } else {
        Err(RuntimeError::Range("address is out of range"))
    }
}

/// `Kernel.device`, the register and DMA access for drivers.
fn install_device(vm: &mut Vm, kernel: Value) {
    let device = vm.host_child(kernel, "device");
    vm.host_function(device, "mapRegisters", |vm, _, a| {
        let (start, bytes) = (address(vm, a, 0)?, address(vm, a, 1)?);
        Ok(Value::bool(crate::device::map_registers(start, bytes)))
    });
    vm.host_function(device, "dmaAlloc", |vm, _, a| {
        let pages = address(vm, a, 0)?;
        Ok(match crate::device::dma_alloc(pages) {
            Some(start) => Value::number(start as f64),
            None => Value::NULL,
        })
    });
    vm.host_function(device, "dmaFree", |vm, _, a| {
        Ok(Value::bool(crate::device::dma_free(address(vm, a, 0)?)))
    });
    vm.host_function(device, "read8", |vm, _, a| read_register(vm, a, 1));
    vm.host_function(device, "read16", |vm, _, a| read_register(vm, a, 2));
    vm.host_function(device, "read32", |vm, _, a| read_register(vm, a, 4));
    vm.host_function(device, "write8", |vm, _, a| write_register(vm, a, 1));
    vm.host_function(device, "write16", |vm, _, a| write_register(vm, a, 2));
    vm.host_function(device, "write32", |vm, _, a| write_register(vm, a, 4));
    vm.host_function(device, "copyOut", |vm, _, a| {
        let (start, bytes) = (address(vm, a, 0)?, address(vm, a, 1)?);
        if bytes > (1 << 20) {
            return Err(RuntimeError::Range("copy is too long"));
        }
        let mut data = alloc::vec![0u8; bytes];
        if !crate::device::copy_out(start, &mut data) {
            return Err(RuntimeError::Range("address is not in a device region"));
        }
        vm.host_uint8_array(&data)
            .ok_or(RuntimeError::Type("no Uint8Array"))
    });
    vm.host_function(device, "copyIn", |vm, _, a| {
        let start = address(vm, a, 0)?;
        let source = a.get(1).copied().unwrap_or(Value::UNDEFINED);
        let data = match vm.host_bytes_mut(source) {
            Some(bytes) => bytes.to_vec(),
            None => return Err(RuntimeError::Type("copyIn needs a typed array")),
        };
        if !crate::device::copy_in(start, &data) {
            return Err(RuntimeError::Range("address is not in a device region"));
        }
        Ok(Value::UNDEFINED)
    });
}

fn read_register(vm: &mut Vm, args: &[Value], width: usize) -> RResult<Value> {
    let at = address(vm, args, 0)?;
    crate::device::read(at, width)
        .map(|v| Value::number(f64::from(v)))
        .ok_or(RuntimeError::Range("address is not in a device region"))
}

fn write_register(vm: &mut Vm, args: &[Value], width: usize) -> RResult<Value> {
    let at = address(vm, args, 0)?;
    let value = number(vm, args, 1)?;
    if crate::device::write(at, width, value as u32) {
        Ok(Value::UNDEFINED)
    } else {
        Err(RuntimeError::Range("address is not in a device region"))
    }
}
