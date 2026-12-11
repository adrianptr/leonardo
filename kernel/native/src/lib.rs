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
pub mod acpi;
#[cfg(target_arch = "x86_64")]
pub mod apic;
pub mod cpu;
pub mod device;
pub mod events;
pub mod framebuffer;
pub mod heap;
pub mod host;
pub mod memory;
#[cfg(target_arch = "x86_64")]
pub mod paging;
#[cfg(target_arch = "x86_64")]
pub mod percpu;
pub mod preempt;
pub mod process;
#[cfg(target_arch = "x86_64")]
pub mod runtime;
#[cfg(target_arch = "x86_64")]
pub mod smp;
#[cfg(target_arch = "x86_64")]
pub mod syscall;
#[cfg(target_arch = "x86_64")]
pub mod thread;

/// The allocator of the whole image. Kernel code uses the kernel heap. Code
/// that runs in ring 3 uses the heap of its own process, which lives in the
/// private memory of the process and grows with a system call.
#[cfg(not(test))]
struct Allocator {
    kernel: heap::Heap,
}

#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator {
    kernel: heap::Heap::new(),
};

#[cfg(not(test))]
impl Allocator {
    fn in_ring3() -> bool {
        let cs: u16;
        // SAFETY: reading the code segment has no side effects.
        unsafe {
            core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags))
        };
        cs & 3 == 3
    }

    /// The heap of the process that is running, in its own memory.
    fn process_heap() -> &'static heap::Heap {
        // SAFETY: the kernel maps a zeroed page for it at this address before
        // the process starts, and all zeros is a heap with no memory yet.
        let heap = unsafe { &*(paging::HEAP_BASE as *const heap::Heap) };
        heap.ensure_grow(grow_process_heap);
        heap
    }
}

// SAFETY: both heaps follow the GlobalAlloc contract, and a block is given
// back to the heap that its address says it came from.
#[cfg(not(test))]
unsafe impl core::alloc::GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        // SAFETY: forwarded from the caller contract.
        unsafe {
            if Self::in_ring3() {
                Self::process_heap().alloc(layout)
            } else {
                self.kernel.alloc(layout)
            }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: core::alloc::Layout) {
        // SAFETY: forwarded from the caller contract.
        unsafe {
            if ptr as usize >= paging::PRIVATE_BASE {
                Self::process_heap().dealloc(ptr, layout)
            } else {
                self.kernel.dealloc(ptr, layout)
            }
        }
    }
}

/// Smallest chunk a process heap asks for, 256 KiB.
#[cfg(not(test))]
const PROCESS_GROW_BYTES: usize = 256 * 1024;

/// Asks the kernel for more memory for the heap of the running process.
#[cfg(not(test))]
fn grow_process_heap(size: usize) -> Option<(usize, usize)> {
    let bytes = size.max(PROCESS_GROW_BYTES).div_ceil(memory::PAGE_SIZE) * memory::PAGE_SIZE;
    let base = syscall::call(syscall::GROW, bytes as u64, 0, 0) as usize;
    (base != 0).then_some((base, bytes))
}

/// Hands the allocator its memory. Must be called once, before anything allocates.
///
/// # Safety
///
/// `base` must point to `size` bytes of writable memory that nothing else uses.
#[cfg(not(test))]
pub unsafe fn init_heap(base: *mut u8, size: usize) {
    // SAFETY: forwarded from the caller contract.
    unsafe { ALLOCATOR.kernel.init(base, size) };
    ALLOCATOR.kernel.set_grow(grow_heap);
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
    (ALLOCATOR.kernel.capacity(), ALLOCATOR.kernel.free_bytes())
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
pub fn start(
    entry: &str,
    modules: &[(&str, &str)],
    files: &'static [(&'static str, &'static str)],
) -> ! {
    runtime::set_files(files);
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
    #[cfg(target_arch = "x86_64")]
    smp::start();
    for (name, source) in modules {
        vm.add_module(name, source);
    }
    if let Err(e) = vm.run_module(entry) {
        host::print(&alloc::format!("{entry} failed, {e}\n"));
    }
    runtime::run(&mut vm)
}
