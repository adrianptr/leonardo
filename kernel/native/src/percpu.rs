//! Data that belongs to one processor.
//!
//! Each processor has a `CoreState` and keeps its address in the GS base, so
//! any code can find the state of the processor it runs on with one read. The
//! state holds what the thread switch needs (the thread that runs, the one
//! that was asked for, the context of the kernel thread of that processor),
//! the depth of the kernel lock and the job that another processor handed it.
//! Nothing here is meant for ring 3, which never changes the GS base.

use crate::thread::{Context, Thread};
use core::arch::asm;
use core::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering,
};

/// The most processors the kernel keeps state for.
pub const MAX_CORES: usize = 64;

const IA32_GS_BASE: u32 = 0xC000_0101;

/// Job states of a processor that runs turns for the first one.
pub const JOB_IDLE: u8 = 0;
pub const JOB_PENDING: u8 = 1;
pub const JOB_DONE: u8 = 2;

#[repr(C)]
pub(crate) struct CoreState {
    /// Address of this value, read through the GS base.
    this: AtomicUsize,
    pub index: AtomicUsize,
    /// The process thread that runs, null while the kernel thread does.
    pub current: AtomicPtr<Thread>,
    /// The thread that `run` asked for.
    pub next: AtomicPtr<Thread>,
    /// The tick at which the running process thread must give way.
    pub deadline: AtomicU64,
    /// Why the kernel thread got the processor back, an `Exit` value.
    pub reason: AtomicU8,
    /// Where the registers of the kernel thread of this processor are saved.
    pub kernel_saved: AtomicPtr<Context>,
    /// The process that runs on this processor, 0 for none.
    pub pid: AtomicU32,
    /// How deep this processor is in the kernel lock.
    pub lock_depth: AtomicU32,
    /// The stack pointer slot of the task state segment of this processor.
    pub kernel_stack_slot: AtomicPtr<u64>,
    /// The turn that another processor asked this one to run.
    pub job_thread: AtomicPtr<Thread>,
    pub job_pid: AtomicU32,
    pub job_ms: AtomicU64,
    /// Ticks the last job ran for.
    pub job_ticks: AtomicU64,
    pub job_state: AtomicU8,
    pub job_exit: AtomicU8,
    /// Turns of processes this processor ran.
    pub turns: AtomicU64,
}

impl CoreState {
    const fn new() -> CoreState {
        CoreState {
            this: AtomicUsize::new(0),
            index: AtomicUsize::new(0),
            current: AtomicPtr::new(core::ptr::null_mut()),
            next: AtomicPtr::new(core::ptr::null_mut()),
            deadline: AtomicU64::new(u64::MAX),
            reason: AtomicU8::new(0),
            kernel_saved: AtomicPtr::new(core::ptr::null_mut()),
            pid: AtomicU32::new(0),
            lock_depth: AtomicU32::new(0),
            kernel_stack_slot: AtomicPtr::new(core::ptr::null_mut()),
            job_thread: AtomicPtr::new(core::ptr::null_mut()),
            job_pid: AtomicU32::new(0),
            job_ms: AtomicU64::new(0),
            job_ticks: AtomicU64::new(0),
            job_state: AtomicU8::new(JOB_IDLE),
            job_exit: AtomicU8::new(0),
            turns: AtomicU64::new(0),
        }
    }
}

static CORES: [CoreState; MAX_CORES] = [const { CoreState::new() }; MAX_CORES];

/// Set once the first processor has its state, before that there is one
/// processor and nothing to look up.
static READY: AtomicBool = AtomicBool::new(false);

pub fn ready() -> bool {
    READY.load(Ordering::Relaxed)
}

/// Gives the processor that runs now the state with this index. Call it after
/// the segments are loaded, since loading them clears the GS base.
pub fn init(index: usize) {
    let state = &CORES[index.min(MAX_CORES - 1)];
    state
        .this
        .store(state as *const CoreState as usize, Ordering::Relaxed);
    state.index.store(index, Ordering::Relaxed);
    let address = state as *const CoreState as u64;
    // SAFETY: the register exists on every processor the kernel runs on.
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") IA32_GS_BASE,
            in("eax") address as u32,
            in("edx") (address >> 32) as u32,
            options(nomem, nostack)
        )
    };
    READY.store(true, Ordering::Release);
}

/// The state of the processor that runs now. Only call it after `init`.
#[inline]
pub(crate) fn core() -> &'static CoreState {
    let address: usize;
    // SAFETY: the first word of the state is its own address, and the GS base
    // points at it once `init` ran on this processor.
    unsafe {
        asm!("mov {}, gs:[0]", out(reg) address, options(nostack, preserves_flags, readonly))
    };
    // SAFETY: as above.
    unsafe { &*(address as *const CoreState) }
}

/// The state of the processor with the given index.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn core_at(index: usize) -> &'static CoreState {
    &CORES[index.min(MAX_CORES - 1)]
}
