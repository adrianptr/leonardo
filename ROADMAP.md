# ROADMAP

Phases are completed in order. Mark each item with [x] when done. Items that need real hardware or field tests are collected in the last phases.

## Phase 0 - Initialization

- [x] Translate AGENTS.md into English
- [x] Add GPL 3.0 license
- [x] Create README, MEMORY, ROADMAP and .gitignore
- [x] Add logo assets, motto and docs folder
- [x] Choose repository layout and toolchain decisions
- [x] Install Rust toolchain and verify the dev environment (QEMU, OVMF)

## Phase 1 - Boot and Mantis engine

- [x] Choose the JavaScript engine approach (written from scratch)
- [x] Cargo workspace and xtask build and run commands
- [x] Minimal UEFI boot application for x64 with console and serial output
- [ ] MBR boot for backward compatibility
- [x] Mantis crate (no_std) with lexer and unit tests
- [x] Parser and AST for the ES2015+ subset (statements, destructuring, arrows, classes, optional chaining)
- [ ] Lexer and parser gaps to close later (template literals, regular expressions, generators, async, private class fields, getters in classes edge cases)
- [x] Value representation (NaN boxing)
- [x] Register bytecode, compiler and VM, first slice (expressions, local variables, blocks, if, loops, break, continue, labels)
- [x] Functions, arrows, default and rest parameters, closures (boxed captured variables, per iteration loop bindings), calls on an explicit frame stack
- [x] Objects and arrays (literals, spread, getters and setters), member access, method calls and this, optional chaining, new with prototypes, instanceof, in, delete, global object, call and apply, native function support
- [x] Exceptions: throw, try, catch, finally (including return, break and continue through finally), Error types as catchable objects, uncaught errors returned to the host, instruction budget (fuel) that ends runaway scripts uncatchably, limits on string and array sizes, fuzz test with random programs
- [x] Heap memory quota with a catchable out of memory error, and optional engine modules loaded on demand (`Mantis.require`), starting with the `memory` module (stats, limit, gc)
- [x] Debug module, first part (source positions on calls, new, throw and member reads, `Error.stack`, `debug.stack()`, stack limit, script names), loaded on demand
- [ ] Debug module, second part (inspector protocol for a future devtool, breakpoints and stepping, variable inspection, heap snapshots, positions for assignments and every statement)
- [ ] Resilience follow ups: stack traces in errors, structured fuzzing of valid programs, auditing the remaining internal invariants that can still panic
- [x] Classes (constructors, methods, getters and setters, static members, fields, extends, super calls and super member access, class constructors need new) and spread in calls
- [x] Class gaps closed: private fields, methods and accessors (including static and the `#x in o` check), static blocks, named class expression inner binding, subclassing native Array and Map, field initializers no longer see constructor parameters, function name and length
- [ ] Class details left for later: computed field keys are evaluated per instance, `this` inside static field initializers, private names are also found through the prototype chain, double initialization of a private field is not rejected
- [x] Switch statements, template literals and tagged templates (String.raw included; the strings array is built on every evaluation and is not frozen or cached per call site)
- [x] Destructuring (declarations, assignments, parameters, nested, defaults, rest) and for-in and for-of over arrays and strings
- [x] Symbols (Symbol(), Symbol.iterator), the iterator protocol for for-of, spread and destructuring, and the arguments object
- [x] Closing iterators on early exit (for of and array destructuring), destructuring in catch clauses
- [x] Well known symbols toPrimitive, toStringTag and hasInstance (Object.prototype.toString reports tags)
- [x] ArrayBuffer, typed arrays (Int8 to Float64, Uint8Clamped), DataView, console output for them
- [x] Symbols match, matchAll, replace, search, split (string methods hand over to objects that define them), species, unscopables and isConcatSpreadable, Reflect, Object.getOwnPropertySymbols, name of native functions, constants of finished scripts are released by the collector
- [x] Proxy (get, set, has, deleteProperty, ownKeys, apply and construct traps, Proxy.revocable) and BigInt (literals, operators, BigInt function, asIntN and asUintN, mixed comparisons, Map and Set keys)
- [ ] Absent still, by choice for now: Intl (needs locale data, decide with the system language) and Atomics with SharedArrayBuffer (only useful once there are several cores or threads)
- [ ] Still open here: closing an iterator when a destructuring default throws, species is defined but only promise subclasses use the kind of the receiver, unscopables has no effect
- [x] Generators (function*, yield, yield*, generator methods, next, return and throw)
- [x] Generator gaps closed: return runs finally blocks, yield* passes sent values, closes the inner iterator and yields its return value
- [x] throw is forwarded to the inner iterator of yield* (an iterator without throw is closed and a TypeError follows)
- [x] Promises (constructor, then, catch, finally, resolve, reject, all, allSettled, race), queueMicrotask, async functions and await. The host runs the job queue with run_jobs
- [x] Promise gaps closed: Promise.any, unhandled rejection reporting to the host (Vm::take_unhandled_rejections), async generators with a request queue, for await over async and plain iterables, Symbol.asyncIterator
- [x] Top level await (a script that uses it runs as an async function and evaluates to a promise), subclassing Promise, yield* inside async generators
- [ ] Promise details left: throw is not forwarded by yield* in async generators, awaiting the return value of an async generator, closing an async iterator waits for its return promise
- [x] Standard library: Math, Number, Boolean, String, Array, Object statics, JSON, Map, Set, WeakMap, WeakSet, Date, RegExp
- [x] Standard library gaps closed: real iterators for arrays, strings and matchAll, wrapper objects, Symbol.for, keyFor and description, Promise.any
- [ ] Library details left for later: time zones in Date, JSON for wrapper objects, indexed access on String objects
- [ ] Standard library (written in Rust or in JavaScript): Object, Function, Array methods, String, Number, Boolean, Math, JSON, Error types, Map, Set, Date, RegExp
- [ ] Missing semantics noted so far: top level let, const, var and functions of a script stay local to it like in a module so scripts use globalThis to share names (by design), index keys on plain objects are stored as strings, native code must not keep unrooted heap values across calls into scripts, WeakRef (strong), FinalizationRegistry (never calls back) and structuredClone exist
- [ ] Math library written in house (no_std): pow with fractional exponents, exp, log, trigonometry
- [ ] Correctly rounded decimal parsing for extreme literals (1e308, 5e-324) and many digit literals
- [ ] Performance work (speed pass 1 done: fib(30) about 0.3 s and 10M iteration loop about 0.3 s on a loaded machine; remaining ideas are hoisting constants, skipping completion moves, chunk verification and inline caches): specialized instructions, inline caches, hidden classes, benchmarks
- [x] Heap with UTF-16 strings, interning, objects, arrays and mark and sweep collector
- [x] Host interface and console output from Mantis on bare metal (console object, Vm::set_output, clock, entropy), kernel crate with its own allocator, boot script kernel/boot.js running at boot, cargo xtask smoke and screenshot
- [ ] Host interface details left: fuel for the boot script, a way for scripts to read input, a real time source beyond the RTC
- [x] Run in an emulator (QEMU) with a reproducible script

## Phase 2 - Kernel core in JavaScript

- [x] Memory management, first part (UEFI memory map handed to the kernel, bitmap physical page allocator, kernel heap that grows from it, Kernel.memory.stats() for scripts)
- [x] Memory management, second part, kernel page tables (identity map in 2 MiB pages, no execute everywhere except the image code, image code and read only data write protected, null page unmapped, 4 KiB guard page under every process stack that stops only that process)
- [ ] Memory management, third part (memory map for ARM, per process limits seen from JavaScript, memory shared between processes)
- [x] Interrupts and timers (leave the firmware services, own GDT, TSS and IDT, exception reports, remapped PIC, PIT at 1 kHz, keyboard interrupt, event queue, JavaScript dispatch through Kernel.dispatch, setTimeout and setInterval in Mantis, event loop with idle)
- [ ] Interrupt details left: tickless idle, MSI and MSI-X, floating point and SSE state (the UEFI target is soft float, a custom target with SSE2 will speed Mantis up and needs state saving on context switches), ARM interrupt controller
- [x] Scheduler and multitasking, first slice: isolated processes (own Mantis heap, memory limit, mailbox with JSON messages), round robin with priorities in kernel/scheduler.js
- [x] Preemption by the timer: every process has a kernel thread with its own stack (kernel/native/src/thread.rs), the timer interrupt switches threads at any instruction, also inside native functions, the scheduler in JavaScript chooses who runs and for how many milliseconds. The pausable Mantis machine (Vm::set_preemptible, resume) stays for hosts without threads and for the host tests
- [ ] Preemption details left: saving SSE and floating point state at a switch once the target has SSE2
- [x] Ring 3 and system calls, first step: process threads run in ring 3 with a kernel stack each (TSS rsp0 switched with the thread), all kernel services for processes go through int 0x80 (kernel/native/src/syscall.rs), exceptions in ring 3 end only that process
- [x] Per process address spaces: own page tables per process, kernel memory supervisor only (except the engine code and read only data), the machine of a process is made in ring 3 inside its own heap, system calls copy data and check pointers, ending a process returns all its pages
- [x] Multicore, first step: the boot code hands over the ACPI root pointer, kernel/native/src/acpi.rs reads the MADT (processors, controllers, interrupt overrides), Kernel.cpu.info() and Kernel.cpu.list(), the smoke test boots QEMU with 4 processors
- [x] Multicore, second step: local APIC and IOAPIC replace the PIC and the PIT (local timer calibrated against the legacy timer, device interrupts routed by the IOAPIC with the overrides of the MADT, registers mapped uncached), the legacy controllers stay as fallback when the tables are missing
- [x] Multicore, fifth step: the preemption guard became a recursive kernel lock that keeps interrupts off while held (waiting processors keep them on so they still answer flush requests), per processor state through the GS base (kernel/native/src/percpu.rs), process threads run on any processor, the other processors wait for jobs, Kernel.process.runAll runs one turn per processor at the same time and the JavaScript scheduler uses it. Smoke expects "Cores that ran processes 4"
- [ ] Multicore (SMP), the rest: finer locks than the one kernel lock (allocator, process table, console), idle cores that stop their timer, a queue per processor with work stealing, processes that stay on a processor between turns, start of the other cores from the ACPI tables, per core data and timer, locks that mask interrupts in place of the single core preemption guard, a thread run queue per core, processes assigned to cores by the JavaScript scheduler, TLB handling with the page tables, Atomics and SharedArrayBuffer in Mantis, the ARM equivalent with the GIC and PSCI. Planned after memory management part 2 and the system calls, so the locking rules are designed once

## Phase 3 - Drivers

- [x] Keyboard and mouse (PS/2 drivers in JavaScript, layouts us and it, key and pointer events through Input)
- [x] Storage, first step: Kernel.device (checked register and DMA access, Uint8Array copies), PCI scan in JavaScript (kernel/pci.js) and a virtio-blk driver in JavaScript (kernel/storage.js), tested with a disk attached by the smoke test
- [x] Storage, second step: GUID partition tables (kernel/partitions.js, checksums verified, partitions work as devices with Storage.read and Storage.write, Leonardo system and swap types)
- [x] File systems, first step: virtual file system (kernel/vfs.js) and FAT32 with long names, read and write (kernel/fat.js), the smoke test builds a FAT32 data partition and the host checks it with fsck.fat
- [x] File systems, second step: ext2, ext3 and ext4 read only (kernel/ext.js, extents and block maps, 64 bit, big folders, symbolic links), the smoke test reads a volume made by the host with mke2fs
- [x] File systems, third step: exFAT read and write (kernel/exfat.js), checked by the host with fsck.exfat
- [x] File systems, fourth step: NTFS read only (kernel/ntfs.js, data runs, attribute lists, index trees), the smoke test reads a volume the host filled with ntfscp
- [x] ES modules in Mantis (import and export, live bindings, relative names, cycles, re-exports, host API add_module and run_module), the kernel is now a set of modules started by kernel/main.js, xtask check refuses globalThis sharing and lowercase constants. Left for later, import() expressions, top level await in modules, modules in processes
- [x] Files in processes: processes send requests to the kernel (process 0, event vector 0x40), kernel/services.js answers them and the prelude gives every process a promise based `fs` with per process path grants, Mantis got Uint8Array toBase64 and fromBase64, the smoke test checks a write, a read and a denied path
- [x] ES modules in processes: Mantis modules can pause and resume in the middle of a module, Vm::module_imports, the kernel packs a program from its imports (kernel/modules.js, scheduler.spawnModule) and the smoke test runs a three file program from the data volume
- [x] import() and top level await in modules: module bodies run as async functions when they await, importers wait, import() loads through a host defined $moduleLoader (the kernel reads the volume, processes ask the kernel and need read access), modules advance between jobs
- [x] Storage with interrupts: message signaled interrupts (Kernel.msi, PciDevice.enableMsix), the virtio disk sleeps until its answer arrives and the smoke test checks that interrupts were counted
- [x] Block cache: BlockCache in front of every disk (write through, 2048 sectors, read ahead of 8), the smoke test prints hits and misses and the file system tests got about 20 percent faster
- [x] Swap: idle processes leave their memory on the swap partition and come back when a message or timer makes them ready (kernel/swap.js, Kernel.process.swap calls), memory is reclaimed when less than a tenth is free, the smoke test swaps a process out and back and checks its data
- [ ] File systems, the rest: ext4 and NTFS write, Mantis file access through the virtual file system, moves between volumes, asynchronous requests that let other work run while the disk answers (the driver sleeps on the interrupt, but the caller still waits), the system partition may use ext4 or a native format, decided when the first ones work. Known limit, the scheduler timing checks fail under hardware virtualization because the long native call ends before the first heartbeat, to be looked at in the limits phase
- [ ] Storage, the rest: the backup partition table, a request queue with asynchronous calls, paging on faults for swap (today whole idle processes move), the ARM and mobile controllers
- [x] Keyboard layouts as packs outside the driver (independent JSON files system/layouts/us.json and it.json carried in the boot image and read through Kernel.resource, LayoutRegistry in kernel/input.js with load, install from a volume and a fallback, the smoke test installs a pack from the data volume). Still open, an installer for users and the fallback taken from the install language once the setup exists
- [x] NVMe and AHCI: storage.register() lets drivers add themselves (kernel/nvme.js, kernel/ahci.js), both sleep on message signaled interrupts and fall back to polling, the smoke test boots QEMU with a spare NVMe disk and a spare SATA disk and writes, reads and checks both. Real hardware is on the field test list
- [x] FAT12 and FAT16: the FAT driver handles all three kinds (12 bit entries, fixed root folder), the smoke test formats a FAT16 and a FAT12 partition, exercises them and the host checks both with fsck.fat
- [x] Two stage start: the efi file carries only the core modules (15, names like /kernel/vfs.js), main.js mounts the system partition (ext4, label LEOSYS in the test disk) on the root and loads /kernel/startup.js from it, which brings in the other file system drivers, the scheduler, swap, services, the checks and the layouts of /system/layouts. The efi file went from 2.0 to 1.9 MB with the demos moved out, boot messages stay in English. Still open, the installer that copies these files, packages with a manifest, hashes or signatures for the files on the system partition, moving more modules out of the image once startup works without them
- [ ] Language packs, en and it first (texts live in packs outside the code, a pack can be installed later, the fallback is the install language and en while there is no setup ISO)
- [x] Framebuffer text console (GOP framebuffer, 8 by 16 bitmap font, scrolling) used for kernel output after the firmware services end
- [ ] Framebuffer display (drawing primitives, modes, double buffering, a driver written in JavaScript on top of the native console)
- [ ] Network
- [ ] GPU

## Phase 4 - Graphics

- [ ] Lightweight software renderer (fallback mode)
- [ ] GPU accelerated renderer
- [ ] Windowing and input
- [ ] HTML parser and CSS parser (the interface is built as if the operating system were one large browser)
- [ ] Layout engine, rendering of the document model and DOM bindings for Mantis
- [ ] Graphical model and design system
- [ ] Complete graphical shell (desktop, window manager, launcher, task and notification areas, settings, file browser, lock screen, theming from the design system), built on windowing, the layout engine and the design system, with versions for desktop and for touch devices

## Phase 5 - Platforms

- [ ] ARM 64-bit support
- [ ] Mobile support (smartphones and tablets), including touch input

## Phase 6 - Evaluation of limits

- [ ] Review limits found during development (performance, memory, hardware support)

## Phase 7 - Real hardware tests

- [ ] x64 real hardware
- [ ] ARM real hardware
- [ ] Mobile devices

## Phase 8 - Standalone runtime

- [ ] Standalone Mantis executable with CLI shell for Windows, macOS and Linux, once Mantis is stable

## Phase 9 - Distribution and release

- [ ] Setup ISO that installs the system, asks for the language and the keyboard layout and records them as the fallback of the kernel
- [ ] Propose distribution method for each platform
- [ ] Release 1.0.0-beta
