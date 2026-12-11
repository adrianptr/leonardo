//! The native glue that hosts Mantis on bare metal.
//!
//! Everything above this crate is JavaScript. The crate provides the memory
//! allocator, text output, the clock and the entry point that runs the boot
//! script. Boot code (UEFI today, MBR later) prepares a block of memory and
//! then calls `start`.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(target_arch = "x86_64", feature(abi_x86_interrupt))]

extern crate alloc;

#[cfg(target_arch = "x86_64")]
pub mod cpu;
pub mod events;
pub mod framebuffer;
pub mod heap;
pub mod host;
#[cfg(target_arch = "x86_64")]
pub mod runtime;

#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: heap::Heap = heap::Heap::new();

/// Hands the allocator its memory. Must be called once, before anything allocates.
///
/// # Safety
///
/// `base` must point to `size` bytes of writable memory that nothing else uses.
#[cfg(not(test))]
pub unsafe fn init_heap(base: *mut u8, size: usize) {
    // SAFETY: forwarded from the caller contract.
    unsafe { ALLOCATOR.init(base, size) };
}

/// Runs the boot script inside a fresh Mantis machine and then serves events
/// for ever, interrupts, timers and promise jobs.
///
/// Errors never stop the kernel. They are written to the output and the loop goes on.
#[cfg(target_arch = "x86_64")]
pub fn start(script: &str) -> ! {
    host::serial_init();
    cpu::init();
    let mut vm = mantis::vm::Vm::new();
    vm.set_output(host::print);
    vm.set_clock(host::clock_ms);
    vm.set_monotonic(cpu::uptime_ms);
    vm.seed_random(host::entropy());
    runtime::install(&mut vm);
    cpu::enable_interrupts();
    if let Err(e) = vm.eval(script) {
        host::print(&alloc::format!("boot script failed, {e}\n"));
    }
    runtime::run(&mut vm)
}
