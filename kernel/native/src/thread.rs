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
use alloc::boxed::Box;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicU8, Ordering};

/// Bytes of stack of a process thread, 512 KiB.
pub const STACK_BYTES: usize = 512 * 1024;
const STACK_PAGES: usize = STACK_BYTES / crate::memory::PAGE_SIZE;
const PAGE: usize = crate::memory::PAGE_SIZE;
/// What the stack is filled with, to see how deep a thread went.
const PAINT: u64 = 0xA5A5_A5A5_A5A5_A5A5;
/// The vector of the software interrupt that switches threads.
pub const SWITCH_VECTOR: usize = 0x81;

/// The registers of a thread that is not running, as the switch pushes them,
/// followed by the frame the processor pushed on the interrupt.
#[repr(C)]
struct Context {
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
    /// While above zero the thread is not switched away from.
    preempt: AtomicU32,
    /// The lowest address of the stack. Below it lies the guard page.
    stack: usize,
}

// SAFETY: the kernel runs on one core, and the fields are atomics.
unsafe impl Sync for Thread {}

static KERNEL: Thread = Thread {
    saved: AtomicPtr::new(core::ptr::null_mut()),
    preempt: AtomicU32::new(0),
    stack: 0,
};

/// The thread that runs, null for the kernel thread.
static CURRENT: AtomicPtr<Thread> = AtomicPtr::new(core::ptr::null_mut());
/// The thread that `run` asked for.
static NEXT: AtomicPtr<Thread> = AtomicPtr::new(core::ptr::null_mut());
/// The tick at which the running process thread must give way.
static DEADLINE: AtomicU64 = AtomicU64::new(u64::MAX);
/// The timer found the slice over while a guard was held.
static DUE: AtomicBool = AtomicBool::new(false);
/// Why the kernel thread got the processor back.
static REASON: AtomicU8 = AtomicU8::new(0);

/// Why a thread stopped running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The thread finished its turn and waits for the next one.
    Parked,
    /// Its slice was over and it still has work.
    Preempted,
    /// It touched the guard page under its stack and cannot go on.
    Overflowed,
}

fn current() -> &'static Thread {
    let ptr = CURRENT.load(Ordering::Relaxed);
    if ptr.is_null() {
        &KERNEL
    } else {
        // SAFETY: the pointer is a live thread that `run` made current.
        unsafe { &*ptr }
    }
}

fn is_kernel() -> bool {
    CURRENT.load(Ordering::Relaxed).is_null()
}

/// Starts a section that must not be switched away from.
#[inline]
pub fn enter() {
    current().preempt.fetch_add(1, Ordering::Relaxed);
}

/// Ends the section, and switches if the timer wanted to while it lasted.
#[inline]
pub fn leave() {
    let thread = current();
    if thread.preempt.fetch_sub(1, Ordering::Relaxed) == 1
        && DUE.load(Ordering::Relaxed)
        && !is_kernel()
    {
        DUE.store(false, Ordering::Relaxed);
        REASON.store(Exit::Preempted as u8, Ordering::Relaxed);
        switch();
    }
}

fn switch() {
    // SAFETY: the handler saves and restores every register.
    unsafe { asm!("int 0x81") };
}

impl Thread {
    /// Makes a thread that starts in `entry` with `arg` as its argument. The
    /// function must never return, it parks when it has nothing to do.
    pub fn new(entry: extern "sysv64" fn(usize) -> !, arg: usize) -> Option<Box<Thread>> {
        // One more page at the bottom is the guard, unmapped so that running
        // off the end of the stack faults instead of damaging other memory.
        let guard = crate::memory::alloc_pages(STACK_PAGES + 1)?;
        let base = guard + PAGE;
        crate::paging::unmap_page(guard);
        // SAFETY: the pages are ours and the size is the stack size.
        unsafe {
            let words = base as *mut u64;
            for i in 0..STACK_BYTES / 8 {
                words.add(i).write_volatile(PAINT);
            }
        }
        let top = base + STACK_BYTES;
        // The thread starts as if it had been called, so the stack pointer is
        // 8 bytes below a multiple of 16.
        let sp = top - 16 + 8;
        let context = (top - 16 - core::mem::size_of::<Context>()) & !15;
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
            cs: u64::from(cpu::KERNEL_CODE),
            rflags: 0x202,
            rsp: sp as u64,
            ss: u64::from(cpu::KERNEL_DATA),
        };
        // SAFETY: the context lies inside the stack that was just taken.
        unsafe { (context as *mut Context).write(initial) };
        Some(Box::new(Thread {
            saved: AtomicPtr::new(context as *mut Context),
            preempt: AtomicU32::new(0),
            stack: base,
        }))
    }

    /// Bytes of the stack that the thread has used so far.
    pub fn stack_used(&self) -> usize {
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
        if self.stack != 0 {
            crate::paging::remap_page(self.stack - PAGE);
            crate::memory::free_pages(self.stack - PAGE, STACK_PAGES + 1);
        }
    }
}

/// Runs a thread until it parks or `ms` milliseconds pass. Called by the
/// kernel thread, which waits meanwhile.
pub fn run(thread: &Thread, ms: u64) -> Exit {
    NEXT.store(thread as *const Thread as *mut Thread, Ordering::Relaxed);
    DUE.store(false, Ordering::Relaxed);
    DEADLINE.store(cpu::ticks() + ms.max(1), Ordering::Relaxed);
    switch();
    DEADLINE.store(u64::MAX, Ordering::Relaxed);
    match REASON.load(Ordering::Relaxed) {
        r if r == Exit::Parked as u8 => Exit::Parked,
        r if r == Exit::Overflowed as u8 => Exit::Overflowed,
        _ => Exit::Preempted,
    }
}

/// Gives the processor back to the kernel thread until the next `run`.
/// Called by a process thread when its turn is done.
pub fn park() {
    REASON.store(Exit::Parked as u8, Ordering::Relaxed);
    switch();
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
    SWITCH_ENTRY leonardo_fault_entry, leonardo_fault_tick
    "#
);

extern "C" {
    pub fn leonardo_timer_entry();
    pub fn leonardo_switch_entry();
    pub fn leonardo_fault_entry();
}

fn save(thread: &Thread, context: *mut Context) {
    thread.saved.store(context, Ordering::Relaxed);
}

/// Makes the kernel thread the one that runs.
fn to_kernel() -> *mut Context {
    CURRENT.store(core::ptr::null_mut(), Ordering::Relaxed);
    KERNEL.saved.load(Ordering::Relaxed)
}

/// The timer interrupt. Counts the tick and takes the processor from a
/// process thread whose slice is over.
// The firmware target makes "C" the Windows convention, the switch code passes
// its argument the System V way, so the entry points say so.
#[no_mangle]
extern "sysv64" fn leonardo_timer_tick(context: *mut Context) -> *mut Context {
    cpu::count_tick();
    if is_kernel() || cpu::ticks() < DEADLINE.load(Ordering::Relaxed) {
        return context;
    }
    let thread = current();
    if thread.preempt.load(Ordering::Relaxed) > 0 {
        DUE.store(true, Ordering::Relaxed);
        return context;
    }
    save(thread, context);
    REASON.store(Exit::Preempted as u8, Ordering::Relaxed);
    to_kernel()
}

/// The software interrupt that a thread raises to hand the processor over.
#[no_mangle]
extern "sysv64" fn leonardo_switch_tick(context: *mut Context) -> *mut Context {
    let thread = current();
    save(thread, context);
    if is_kernel() {
        let next = NEXT.swap(core::ptr::null_mut(), Ordering::Relaxed);
        if next.is_null() {
            return context;
        }
        CURRENT.store(next, Ordering::Relaxed);
        // SAFETY: `run` got the pointer from a live thread.
        unsafe { (*next).saved.load(Ordering::Relaxed) }
    } else {
        to_kernel()
    }
}

/// What a page fault leaves on the stack, after the registers that the entry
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

/// The page fault. A thread that ran off its stack onto the guard page is
/// stopped and the kernel thread continues. Any other fault is a bug in the
/// kernel, which is reported before the machine halts.
#[no_mangle]
extern "sysv64" fn leonardo_fault_tick(context: *mut FaultContext) -> *mut Context {
    let address: u64;
    // SAFETY: reading cr2 has no side effects.
    unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack)) };
    // SAFETY: the entry code just pushed the context.
    let fault = unsafe { &*context };
    let thread = current();
    let guard = thread.stack.wrapping_sub(PAGE) as u64;
    if !is_kernel() && address >= guard && address < guard + PAGE as u64 {
        REASON.store(Exit::Overflowed as u8, Ordering::Relaxed);
        // The thread is not resumed, it is dropped by its owner.
        return to_kernel();
    }
    cpu::report_fault(14, fault.rip, fault.cs, fault.rflags, fault.rsp, fault.code);
    cpu::halt_forever()
}
