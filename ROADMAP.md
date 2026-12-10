# ROADMAP

Phases are completed in order. Mark each item with [x] when done. Items that need real hardware or field tests are collected in the last phases.

## Phase 0 - Initialization

- [x] Translate AGENTS.md into English
- [x] Add GPL 3.0 license
- [x] Create README, MEMORY, ROADMAP and .gitignore
- [x] Add logo assets, motto and docs folder
- [x] Choose repository layout and toolchain decisions
- [ ] Install Rust toolchain and verify the dev environment (QEMU, OVMF)

## Phase 1 - Boot and engine

- [x] Choose the JavaScript engine approach (written from scratch)
- [ ] Cargo workspace and xtask build and run commands
- [ ] Minimal bootloader for x64 (UEFI first, then MBR)
- [ ] Serial console output from the engine
- [ ] Run in an emulator (QEMU) with a reproducible script

## Phase 2 - Kernel core in JavaScript

- [ ] Memory management
- [ ] Interrupts and timers
- [ ] Scheduler and multitasking
- [ ] Process isolation and system calls

## Phase 3 - Drivers

- [ ] Keyboard and mouse
- [ ] Storage
- [ ] Framebuffer display
- [ ] Network
- [ ] GPU

## Phase 4 - Graphics

- [ ] Lightweight software renderer (fallback mode)
- [ ] GPU accelerated renderer
- [ ] Windowing and input
- [ ] Graphical model and design system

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

- [ ] Standalone engine executable with CLI shell for Windows, macOS and Linux, once the engine is stable

## Phase 9 - Distribution and release

- [ ] Propose distribution method for each platform
- [ ] Release 1.0.0-beta
