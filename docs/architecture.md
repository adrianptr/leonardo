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
- Preemption: every process runs in a kernel thread with its own stack and the timer interrupt switches threads, so a process can be interrupted at any instruction, also inside a native function. The native layer only switches. The scheduler policy runs in JavaScript in the kernel thread, which asks for a process to run with a time slice. Short native sections that share state (allocator, process table, console, page allocator) hold a preemption guard, and the switch waits until they end.
- Page tables: the kernel builds its own after leaving the firmware (kernel/native/src/paging.rs). Memory is identity mapped in 2 MiB pages and not executable, the image gets per section rules read from its PE header (code executable, read only data and headers read only), the first page is unmapped, and CR0.WP and EFER.NXE are on. A 2 MiB page splits into 4 KiB pages when a single page needs its own rules. Each process stack has an unmapped guard page below it, and the page fault runs on its own IST stack so that an overflow can be handled, it stops the process and returns to the kernel thread. Any other page fault in the kernel is reported and halts.
- Ring 3: process threads run in ring 3 (user segments in the GDT) and every kernel service they need is a system call through `int 0x80` (docs/reference/system-calls.md). Each thread has a kernel stack with its own guard page, and the TSS stack pointer follows the running thread. An exception raised in ring 3 ends only that process. Every process has its own page tables (paging::AddressSpace). The kernel part is shared and closed to ring 3 except the engine code, and the stack and the heap of a process live in a private region. The machine of a process, a Mantis VM, is created in ring 3 by the process thread, so the kernel never holds a pointer into it. 
- Bytecode: register based virtual machine.
- Values: 64 bit NaN boxing. Heap references are 32 bit handles (indices into the heap) rather than raw pointers, so the value layer needs no unsafe code. The garbage collector will be a mark and sweep collector over this heap.
- Efficiency: Mantis must be optimal in resources and in execution speed, since the whole system runs on it. The design favors compact values (8 bytes), compact instructions (8 bytes), small heap cells and work that is done once at compile time rather than on every run. Changes are checked against the benchmarks.
- Resilience: a script error must never stop or crash the engine, because Mantis runs inside the kernel. Errors become catchable JavaScript exceptions, an uncaught one is returned to the host as a value and the machine stays usable. Mantis must not panic on any script input. Hosts can bound a script with an instruction budget (fuel), and exhausting it ends the script in a way the script cannot catch.
- Graphics model: Leonardo draws its interface as if the operating system were one large browser. An HTML parser and a CSS parser, with layout and rendering on top of them, must be available as soon as the graphical part starts, and applications and system interfaces are described with HTML and CSS and scripted with JavaScript.
- Two stage start: the efi file is kept to the minimum that can read the system partition, so the files that are not needed to start live on that partition and are loaded once it is mounted. Stage one is the efi file with the boot code, the native kernel, Mantis and the core JavaScript modules (main, boot, bytes, interrupts, input, pci, storage and its disk drivers, partitions, vfs, the ext driver, disks, modules, filesystems) and the fallback keyboard layout. Stage two is `/kernel/startup.js` on the system partition, which loads the other file system drivers, the scheduler, the services, swap and the checks, and the layouts of `/system/layouts`. The boot image modules have absolute names such as `/kernel/vfs.js`, the same path the file has on the system partition, so modules loaded from the disk import the ones in the image by their relative names and the engine never loads a module twice. A file on the partition with the name of a module in the image is ignored. Anything that can change after install and does not run in the boot phase, such as drivers, layouts and language packs, belongs on the system partition, so installing or updating needs no compiler, only files copied from the setup. Messages the boot files print are in English only, to keep them small. The system partition is ext4 for now, read only, because the host tools can fill it at build time and the boot image only needs to read it.
- Data that describes and does not run, such as keyboard layouts, is JSON and independent from other files. Code is JavaScript.
- Build and run: cargo xtask (for example cargo xtask build and cargo xtask run), written in Rust with no external dependencies.
- Emulator for tests: QEMU with OVMF firmware.
- Native code and JavaScript never share a folder. A folder that holds JavaScript keeps it directly and puts its native code in a `native` subfolder, as `kernel` does (kernel for the JavaScript, kernel/native for the Rust). A folder that holds only native code, such as boot, mantis and xtask, needs no `native` subfolder. The engine prelude is JavaScript in system/prelude. `cargo xtask check` fails when a Rust file sits beside or below JavaScript without going through a `native` folder, or when JavaScript sits inside a `native` folder. The crates reach the JavaScript only through `include_str!` from the host that embeds it, or from tests.

## Native or JavaScript

Every builtin and every piece of the system is placed with these questions, in order.

| Question | If yes |
| --- | --- |
| Does it run in a hot loop or work on bytes? | Native |
| Does the kernel or a process need it to work at all? | Native |
| Does it depend on large data or data that changes over time? | JavaScript module with data files, loaded on demand |
| Is it a high level method that mostly calls code from the script? | Candidate for the JavaScript prelude, measure first |

Decisions so far:

| Item | Where | Why |
| --- | --- | --- |
| JSON, RegExp, typed arrays, BigInt, Math, base String | Native | Hot paths, and JSON carries the messages between processes |
| Intl | JavaScript module with locale data files | Mostly data, which changes with time |
| Date | Value and clock native, calendar, parsing and formatting later in JavaScript | The value is read by JSON and the console, the rest is cold arithmetic |
| Array map, filter, forEach, reduce, find | Native for now | Measured in JavaScript at 2 to 3.5 times slower with a callback on every element, see `benchmark_prelude` in mantis |
| Rare high level methods (Promise combinators, Object.fromEntries, flat) | First candidates for the prelude | Cold, and a JavaScript version cannot get the garbage collector rooting wrong |

## Layout

| Folder | Content |
| --- | --- |
| boot | Boot code (UEFI first, MBR later) |
| mantis | Mantis, the JavaScript engine (Rust) |
| kernel | The JavaScript layer of the kernel (the core modules in the boot image and the rest on the system partition, started by main.js and startup.js, drivers and the scheduler, later system calls). The native layer lives in its own subfolder |
| kernel/native | The native layer of the kernel, in Rust. It gives JavaScript the hardware (CPU setup, interrupts, memory, framebuffer, clock) and hosts Mantis on bare metal. Scheduling policy, drivers and system calls belong to the JavaScript layer in kernel |
| system | The rest of the operating system, written in JavaScript (shell, services, interface), data files such as the layouts in system/layouts, and the engine prelude in system/prelude. The test build copies kernel and system to the system partition |
| tools | Build and run scripts |
| docs | Documentation |
| assets | Logo and other static resources |

## Diagrams

The files are in [diagrams](diagrams). They follow the light and dark theme of the viewer.

### From power on to processes

The firmware loads one efi file that holds the boot code, the native kernel, Mantis and only the core JavaScript, the modules that find the disks and read the system partition. The kernel stays in memory after the firmware is gone and hosts Mantis, which runs `main.js`. That module mounts the system partition on the root and loads the rest of the kernel from it (see Two stage start), then the scheduler starts the processes.

![Boot chain](diagrams/boot.svg)

### Kernel layers

Every layer of ring 0 talks only to the one below it. Processes in ring 3 reach the native kernel with system calls and messages and never see the kernel JavaScript.

![Kernel layers](diagrams/layers.svg)

### How a driver works

A driver is a JavaScript class that extends a common interface and touches the hardware only through `Kernel.device`, which checks every access against the regions registered for that device. The disk answers with a message signaled interrupt and the driver sleeps until it arrives, the caller still waits for the result.

![A file read through the drivers](diagrams/drivers.svg)

### Threads, cores and the scheduler

Every process is a kernel thread. The scheduler is JavaScript and runs on the boot core. It groups the ready processes as wide as the core count and the timer of each core ends the slice.

![Threads, cores and the scheduler](diagrams/scheduling.svg)
