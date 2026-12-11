//! The native glue that hosts Mantis on bare metal.
//!
//! Everything above this crate is JavaScript. The crate provides the memory
//! allocator, text output, the clock and the entry point that runs the boot
//! script. Boot code (UEFI today, MBR later) prepares a block of memory and
//! then calls `start`.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod heap;
pub mod host;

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

/// Runs the boot script inside a fresh Mantis machine and keeps serving its jobs.
///
/// Errors never stop the kernel. They are written to the output and the
/// function returns, leaving the caller to halt or carry on.
pub fn start(script: &str) {
    let mut vm = mantis::vm::Vm::new();
    vm.set_output(host::print);
    vm.set_clock(host::clock_ms);
    vm.seed_random(host::entropy());
    match vm.eval(script) {
        Ok(_) => {}
        Err(e) => host::print(&alloc::format!("boot script failed, {e}\n")),
    }
    if let Err(e) = vm.run_jobs() {
        host::print(&alloc::format!("job queue stopped, {e}\n"));
    }
    for reason in vm.take_unhandled_rejections() {
        host::print(&alloc::format!("unhandled rejection, {reason}\n"));
    }
}
