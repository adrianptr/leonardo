//! Kernel threads and the context switch.
//!
//! Every process runs in a thread of its own with its own stack, so the timer
//! can take the processor away from it at any instruction, even in the middle
//! of a native function such as a regular expression or a sort. This is the
//! mechanism only. Which process runs and for how long is decided by the
//! scheduler written in JavaScript, which runs in the kernel thread and calls
//! `run` with a time slice.
//!
//! Only one process thread runs at a time and the kernel thread waits while it
//! does. A thread stops running in one of two ways, it parks itself because
//! its turn is done, or the timer finds that its slice is over.
//!
//! The switch is an interrupt that saves every register on the stack of the
//! thread, picks the next one and returns into it. The timer uses it, and so
//! does `int 0x81` for the switches a thread asks for itself.

use crate::cpu;
use crate::percpu::core;
use alloc::boxed::Box;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicPtr, Ordering};

/// Bytes of stack of a process thread, 512 KiB.
pub const STACK_BYTES: usize = 512 * 1024;
const STACK_PAGES: usize = STACK_BYTES / crate::memory::PAGE_SIZE;
const PAGE: usize = crate::memory::PAGE_SIZE;
/// Pages of the kernel stack that serves a thread while it is in the kernel,
/// 64 KiB.
const KERNEL_STACK_PAGES: usize = 16;
/// Where the user stack starts in the memory of a process, after a guard page.
const STACK_BASE: usize = crate::paging::PRIVATE_BASE + PAGE;
/// What the stack is filled with, to see how deep a thread went.
const PAINT: u64 = 0xA5A5_A5A5_A5A5_A5A5;
/// The vector of the software interrupt that switches threads.
pub const SWITCH_VECTOR: usize = 0x81;

/// The registers of a thread that is not running, as the switch pushes them,
/// followed by the frame the processor pushed on the interrupt.
#[repr(C)]
pub(crate) struct Context {
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    r11: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdi: u64,
    rsi: u64,
    rbp: u64,
    rbx: u64,
    rdx: u64,
    rcx: u64,
    rax: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

pub struct Thread {
    /// Where the registers of the thread are saved while it does not run.
    saved: AtomicPtr<Context>,
    /// Where the user stack is in physical memory, for measuring its use.
    stack: usize,
    /// The first byte of the block of the kernel stack, a guard page.
    kernel_guard: usize,
    /// The top of the kernel stack.
    kernel_top: usize,
    /// The memory of the process, which this thread runs in.
    space: Option<crate::paging::AddressSpace>,
}

// SAFETY: the saved pointer is atomic and the rest is only read while the thread lives.
unsafe impl Sync for Thread {}

/// Why a thread stopped running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The thread finished its turn and waits for the next one.
    Parked,
    /// Its slice was over and it still has work.
    Preempted,
    /// It touched the guard page under a stack and cannot go on.
    Overflowed,
    /// It caused an exception in ring 3 that the kernel does not repair.
    Faulted,
}

/// The process thread that runs on this processor, None for its kernel thread.
impl Exit {
    /// The value that was stored with `as u8`.
    pub fn from_code(code: u8) -> Exit {
        match code {
            c if c == Exit::Parked as u8 => Exit::Parked,
            c if c == Exit::Overflowed as u8 => Exit::Overflowed,
            c if c == Exit::Faulted as u8 => Exit::Faulted,
            _ => Exit::Preempted,
        }
    }
}

fn current_thread() -> Option<&'static Thread> {
    // SAFETY: the pointer is a live thread that `run` made current.
    unsafe { core().current.load(Ordering::Relaxed).as_ref() }
}

fn is_kernel() -> bool {
    core().current.load(Ordering::Relaxed).is_null()
}

fn switch() {
    // SAFETY: the handler saves and restores every register.
    unsafe { asm!("int 0x81") };
}

impl Thread {
    /// Makes a thread that starts in `entry` with `arg` as its argument. The
    /// function must never return, it parks when it has nothing to do.
    pub fn new(
        entry: extern "sysv64" fn(usize) -> !,
        arg: usize,
        memory_limit: usize,
    ) -> Option<Box<Thread>> {
        // The kernel stack has a guard page under it, unmapped so that running
        // off the end faults instead of damaging memory.
        let kernel_guard = crate::memory::alloc_pages(1 + KERNEL_STACK_PAGES)?;
        let kernel_top = kernel_guard + PAGE + KERNEL_STACK_PAGES * PAGE;
        crate::paging::unmap_page(kernel_guard);
        // The user stack lives in the memory of the process, with a page left
        // unmapped under it as the guard.
        let mut space = crate::paging::AddressSpace::new()?;
        let base = space.allocate(STACK_BASE, STACK_PAGES)?;
        space.set_stack(STACK_BASE, STACK_BYTES);
        let state = space.start_heap(memory_limit)?;
        // SAFETY: the page is ours, the number of the process goes after the state.
        unsafe { ((state + 2048) as *mut u64).write(arg as u64) };
        // SAFETY: the pages are ours and the size is the stack size.
        unsafe {
            let words = base as *mut u64;
            for i in 0..STACK_BYTES / 8 {
                words.add(i).write_volatile(PAINT);
            }
        }
        // The thread starts as if it had been called, so the stack pointer is
        // 8 bytes below a multiple of 16.
        let sp = STACK_BASE + STACK_BYTES - 16 + 8;
        let context = (kernel_top - 16 - core::mem::size_of::<Context>()) & !15;
        let initial = Context {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: arg as u64,
            rsi: 0,
            rbp: 0,
            rbx: 0,
            rdx: 0,
            rcx: 0,
            rax: 0,
            rip: entry as usize as u64,
            cs: u64::from(cpu::USER_CODE),
            rflags: 0x202,
            rsp: sp as u64,
            ss: u64::from(cpu::USER_DATA),
        };
        // SAFETY: the context lies inside the kernel stack that was just taken.
        unsafe { (context as *mut Context).write(initial) };
        Some(Box::new(Thread {
            saved: AtomicPtr::new(context as *mut Context),
            stack: base,
            kernel_guard,
            kernel_top,
            space: Some(space),
        }))
    }

    /// True when the range lies in memory that this thread's process owns.
    pub fn owns(&self, address: usize, bytes: usize) -> bool {
        self.space.as_ref().is_some_and(|s| s.owns(address, bytes))
    }

    /// Adds memory to the heap of the process, see `AddressSpace::grow_heap`.
    pub fn grow_heap(&mut self, bytes: usize) -> Option<usize> {
        self.space.as_mut()?.grow_heap(bytes)
    }

    /// What every page of the memory of the process holds, see `AddressSpace::page_kinds`.
    pub fn page_kinds(&self) -> Option<alloc::vec::Vec<u8>> {
        let space = self.space.as_ref()?;
        (!space.is_swapped()).then(|| space.page_kinds(PAINT))
    }

    pub fn read_page(&self, index: usize) -> Option<&[u8]> {
        self.space.as_ref()?.read_page(index)
    }

    /// Gives the memory of the process back to the machine, the caller kept the contents.
    pub fn swap_out(&mut self) {
        if let Some(space) = self.space.as_mut() {
            space.discard();
            self.stack = 0;
        }
    }

    /// Takes memory again for a swapped process, see `AddressSpace::restore`.
    pub fn swap_in(&mut self, kinds: &[u8]) -> bool {
        let Some(space) = self.space.as_mut() else {
            return false;
        };
        if !space.restore(kinds, PAINT) {
            return false;
        }
        self.stack = space.first_block();
        true
    }

    pub fn write_page(&mut self, index: usize, data: &[u8]) -> bool {
        self.space
            .as_mut()
            .is_some_and(|s| s.write_page(index, data))
    }

    pub fn is_swapped(&self) -> bool {
        self.space.as_ref().is_some_and(|s| s.is_swapped())
    }

    pub fn resident_pages(&self) -> usize {
        self.space.as_ref().map_or(0, |s| s.resident_pages())
    }

    /// Bytes of the stack that the thread has used so far.
    pub fn stack_used(&self) -> usize {
        if self.stack == 0 {
            return 0;
        }
        let words = self.stack as *const u64;
        let mut untouched = 0;
        // SAFETY: the stack belongs to the thread until it is dropped.
        while untouched < STACK_BYTES / 8
            && unsafe { words.add(untouched).read_volatile() } == PAINT
        {
            untouched += 1;
        }
        STACK_BYTES - untouched * 8
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        if self.kernel_guard != 0 {
            crate::paging::remap_page(self.kernel_guard);
            crate::memory::free_pages(self.kernel_guard, 1 + KERNEL_STACK_PAGES);
        }
    }
}

/// Runs a thread until it parks or `ms` milliseconds pass. Called by the
/// kernel thread, which waits meanwhile.
pub fn run(thread: &Thread, ms: u64) -> Exit {
    let state = core();
    state
        .next
        .store(thread as *const Thread as *mut Thread, Ordering::Relaxed);
    state
        .deadline
        .store(cpu::ticks() + ms.max(1), Ordering::Relaxed);
    switch();
    state.deadline.store(u64::MAX, Ordering::Relaxed);
    Exit::from_code(state.reason.load(Ordering::Relaxed))
}

/// True when the code that calls this runs in a process thread.
pub fn in_process() -> bool {
    !is_kernel()
}

// The switch. Both entries save the registers, call into Rust with a pointer to
// them and continue with the registers that Rust points at, which are the same
// ones unless another thread was picked.
global_asm!(
    r#"
    .macro SWITCH_ENTRY name, target
    .global \name
    \name:
        push rax
        push rcx
        push rdx
        push rbx
        push rbp
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
        push r12
        push r13
        push r14
        push r15
        mov rdi, rsp
        cld
        call \target
        mov rsp, rax
        pop r15
        pop r14
        pop r13
        pop r12
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rbp
        pop rbx
        pop rdx
        pop rcx
        pop rax
        iretq
    .endm

    SWITCH_ENTRY leonardo_timer_entry, leonardo_timer_tick
    SWITCH_ENTRY leonardo_switch_entry, leonardo_switch_tick
    SWITCH_ENTRY leonardo_syscall_entry, leonardo_syscall_tick
    SWITCH_ENTRY leonardo_core_timer_entry, leonardo_core_timer_tick

    // The entries of exceptions. They give the Rust handler the vector, and
    // those that the processor pushes no error code for get a zero, so the
    // context looks the same for all. The stack is aligned before the call.
    .macro FAULT_ENTRY name, vector, has_code
    .global \name
    \name:
        .if \has_code == 0
        push 0
        .endif
        push rax
        push rcx
        push rdx
        push rbx
        push rbp
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
        push r12
        push r13
        push r14
        push r15
        mov rdi, rsp
        mov esi, \vector
        and rsp, -16
        cld
        call leonardo_fault_tick
        mov rsp, rax
        pop r15
        pop r14
        pop r13
        pop r12
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rbp
        pop rbx
        pop rdx
        pop rcx
        pop rax
        iretq
    .endm

    FAULT_ENTRY leonardo_fault_divide, 0, 0
    FAULT_ENTRY leonardo_fault_opcode, 6, 0
    FAULT_ENTRY leonardo_fault_protection, 13, 1
    FAULT_ENTRY leonardo_fault_page, 14, 1
    "#
);

extern "C" {
    pub fn leonardo_timer_entry();
    pub fn leonardo_switch_entry();
    pub fn leonardo_syscall_entry();
    pub fn leonardo_core_timer_entry();
    pub fn leonardo_fault_divide();
    pub fn leonardo_fault_opcode();
    pub fn leonardo_fault_protection();
    pub fn leonardo_fault_page();
}

/// Remembers where the registers of the thread that runs now are saved.
fn save_current(context: *mut Context) {
    match current_thread() {
        Some(thread) => thread.saved.store(context, Ordering::Relaxed),
        None => core().kernel_saved.store(context, Ordering::Relaxed),
    }
}

/// Makes the kernel thread of this processor the one that runs.
fn to_kernel() -> *mut Context {
    let state = core();
    state
        .current
        .store(core::ptr::null_mut(), Ordering::Relaxed);
    crate::paging::activate(crate::paging::kernel_root());
    state.kernel_saved.load(Ordering::Relaxed)
}

/// Takes the processor from a process thread whose slice is over.
fn preempt_if_due(context: *mut Context) -> *mut Context {
    let state = core();
    if is_kernel() || cpu::ticks() < state.deadline.load(Ordering::Relaxed) {
        return context;
    }
    save_current(context);
    state.reason.store(Exit::Preempted as u8, Ordering::Relaxed);
    to_kernel()
}

/// The timer interrupt of the first processor. Counts the tick and takes the
/// processor from a process thread whose slice is over.
// The firmware target makes "C" the Windows convention, the switch code passes
// its argument the System V way, so the entry points say so.
#[no_mangle]
extern "sysv64" fn leonardo_timer_tick(context: *mut Context) -> *mut Context {
    cpu::count_tick();
    preempt_if_due(context)
}

/// The timer interrupt of the other processors.
#[no_mangle]
extern "sysv64" fn leonardo_core_timer_tick(context: *mut Context) -> *mut Context {
    crate::smp::count_core_tick();
    preempt_if_due(context)
}

/// The software interrupt that a thread raises to hand the processor over.
#[no_mangle]
extern "sysv64" fn leonardo_switch_tick(context: *mut Context) -> *mut Context {
    save_current(context);
    if is_kernel() {
        let state = core();
        let next = state.next.swap(core::ptr::null_mut(), Ordering::Relaxed);
        if next.is_null() {
            return context;
        }
        state.current.store(next, Ordering::Relaxed);
        // SAFETY: `run` got the pointer from a live thread.
        unsafe {
            cpu::set_kernel_stack((*next).kernel_top as u64);
            if let Some(space) = &(*next).space {
                crate::paging::activate(space.root());
            }
            (*next).saved.load(Ordering::Relaxed)
        }
    } else {
        to_kernel()
    }
}

/// What an exception leaves on the stack, after the registers that the entry
/// code pushed.
#[repr(C)]
struct FaultContext {
    registers: [u64; 15],
    code: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
}

/// Every exception that a process can cause. One that came from ring 3 stops
/// the process, and so does a page fault on a guard page, a stack that ran
/// out. Anything else is a bug in the kernel, which is reported before the
/// machine halts.
#[no_mangle]
extern "sysv64" fn leonardo_fault_tick(context: *mut FaultContext, vector: u64) -> *mut Context {
    let address: u64;
    // SAFETY: reading cr2 has no side effects.
    unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack)) };
    // SAFETY: the entry code just pushed the context.
    let fault = unsafe { &*context };
    let kernel_guard = current_thread().map_or(0, |t| t.kernel_guard);
    if !is_kernel() && vector == 14 {
        let user = crate::paging::PRIVATE_BASE as u64;
        let kernel = kernel_guard as u64;
        let on = |start: u64| address >= start && address < start + PAGE as u64;
        if on(user) || on(kernel) {
            core()
                .reason
                .store(Exit::Overflowed as u8, Ordering::Relaxed);
            // The thread is not resumed, it is dropped by its owner.
            return to_kernel();
        }
    }
    if !is_kernel() && fault.cs & 3 == 3 {
        cpu::report_fault(
            vector as usize,
            fault.rip,
            fault.cs,
            fault.rflags,
            fault.rsp,
            fault.code,
        );
        core().reason.store(Exit::Faulted as u8, Ordering::Relaxed);
        return to_kernel();
    }
    cpu::report_fault(
        vector as usize,
        fault.rip,
        fault.cs,
        fault.rflags,
        fault.rsp,
        fault.code,
    );
    cpu::halt_forever()
}

/// The system call. The number is in rax and the arguments in rdi, rsi and
/// rdx, as the System V convention puts them, and the result goes back in rax.
#[no_mangle]
extern "sysv64" fn leonardo_syscall_tick(context: *mut Context) -> *mut Context {
    // SAFETY: the entry code just pushed the context.
    let c = unsafe { &mut *context };
    if c.rax == crate::syscall::PARK {
        // The turn is done, the thread waits here until it is called again.
        c.rax = 0;
        save_current(context);
        core().reason.store(Exit::Parked as u8, Ordering::Relaxed);
        return to_kernel();
    }
    // A call is never cut in half. Whoever ends the process finds the kernel
    // structures complete, with nothing taken and not yet recorded.
    let _guard = crate::preempt::Guard::new();
    c.rax = crate::syscall::dispatch(c.rax, c.rdi, c.rsi, c.rdx);
    context
}
