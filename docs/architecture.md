# Architecture and repository layout

## Decisions

- Native layer: Rust (no_std) and assembly, used only for the boot phase, the JavaScript engine and the minimal kernel glue.
- JavaScript engine: named Mantis, written from scratch, no external engines or crates.
- Everything above Mantis is JavaScript: drivers, scheduler and all other core components.
- Boot: UEFI first (x64, later ARM64), then MBR/BIOS for backward compatibility.
- Mantis design: parser, bytecode compiler and a fast bytecode virtual machine, built for performance and with a later JIT in mind, since the whole system depends on it.
- Mantis is multipurpose. It runs the kernel, runs applications, and later ships as a standalone executable with a CLI shell for Windows, macOS and Linux, once it is stable. For this reason the Mantis core is no_std and talks to the outside world only through a small host interface, so the bare metal kernel and the standalone runtime are two hosts of the same core.
- Language support: a growing subset of ES2015 and later (variables, functions, objects, classes, modules), then completion toward the ECMAScript standard, driven by conformance tests.
- Process isolation: one realm per process, each with its own heap and context. Processes communicate by messages and the small native kernel acts as arbiter. Details are refined in Phase 2.
- Bytecode: register based virtual machine.
- Values: 64 bit NaN boxing. Heap references are 32 bit handles (indices into the heap) rather than raw pointers, so the value layer needs no unsafe code. The garbage collector will be a mark and sweep collector over this heap.
- Efficiency: Mantis must be optimal in resources and in execution speed, since the whole system runs on it. The design favors compact values (8 bytes), compact instructions (8 bytes), small heap cells and work that is done once at compile time rather than on every run. Changes are checked against the benchmarks.
- Resilience: a script error must never stop or crash the engine, because Mantis runs inside the kernel. Errors become catchable JavaScript exceptions, an uncaught one is returned to the host as a value and the machine stays usable. Mantis must not panic on any script input. Hosts can bound a script with an instruction budget (fuel), and exhausting it ends the script in a way the script cannot catch.
- Graphics model: Leonardo draws its interface as if the operating system were one large browser. An HTML parser and a CSS parser, with layout and rendering on top of them, must be available as soon as the graphical part starts, and applications and system interfaces are described with HTML and CSS and scripted with JavaScript.
- Build and run: cargo xtask (for example cargo xtask build and cargo xtask run), written in Rust with no external dependencies.
- Emulator for tests: QEMU with OVMF firmware.

## Layout

| Folder | Content |
| --- | --- |
| boot | Boot code (UEFI first, MBR later) |
| mantis | Mantis, the JavaScript engine (Rust) |
| kernel/native | The native layer of the kernel, in Rust. It gives JavaScript the hardware (CPU setup, interrupts, memory, framebuffer, clock) and hosts Mantis on bare metal. Scheduling policy, drivers and system calls belong to the JavaScript layer in system |
| system | The operating system itself, written in JavaScript |
| tools | Build and run scripts |
| docs | Documentation |
| assets | Logo and other static resources |
