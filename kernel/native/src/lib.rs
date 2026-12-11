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
pub mod memory;
#[cfg(target_arch = "x86_64")]
pub mod paging;
pub mod preempt;
pub mod process;
#[cfg(target_arch = "x86_64")]
pub mod runtime;
#[cfg(target_arch = "x86_64")]
pub mod syscall;
#[cfg(target_arch = "x86_64")]
pub mod thread;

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
    ALLOCATOR.set_grow(grow_heap);
}

/// Smallest chunk the heap takes from the page allocator, 4 MiB.
#[cfg(not(test))]
const GROW_PAGES: usize = 1024;

/// Gives the heap another chunk of pages when it runs out.
#[cfg(not(test))]
fn grow_heap(size: usize) -> Option<(usize, usize)> {
    let pages = size.div_ceil(memory::PAGE_SIZE).max(GROW_PAGES);
    let base = memory::alloc_pages(pages)?;
    Some((base, pages * memory::PAGE_SIZE))
}

/// Bytes the kernel heap manages and bytes of it that were never handed out.
#[cfg(not(test))]
pub fn heap_usage() -> (usize, usize) {
    (ALLOCATOR.capacity(), ALLOCATOR.free_bytes())
}

/// The host tests use the system allocator, so there is nothing to report.
#[cfg(test)]
pub fn heap_usage() -> (usize, usize) {
    (0, 0)
}

/// Runs the boot script inside a fresh Mantis machine and then serves events
/// for ever, interrupts, timers and promise jobs.
///
/// Errors never stop the kernel. They are written to the output and the loop goes on.
#[cfg(target_arch = "x86_64")]
pub fn start(scripts: &[(&str, &str)]) -> ! {
    host::serial_init();
    cpu::init();
    let mut vm = mantis::vm::Vm::new();
    vm.set_output(host::print);
    vm.set_clock(host::clock_ms);
    vm.set_monotonic(cpu::uptime_ms);
    vm.seed_random(host::entropy());
    runtime::install(&mut vm);
    process::init(process::Environment {
        print: host::print,
        clock: host::clock_ms,
        monotonic: cpu::uptime_ms,
        entropy: host::entropy,
    });
    cpu::enable_interrupts();
    for (name, script) in scripts {
        vm.set_script_name(name);
        if let Err(e) = vm.eval(script) {
            host::print(&alloc::format!("{name} failed, {e}\n"));
        }
    }
    runtime::run(&mut vm)
}
