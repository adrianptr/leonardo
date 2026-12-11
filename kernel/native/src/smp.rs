//! Starting the other processors.
//!
//! A processor that wakes up runs in 16 bit real mode at an address the
//! starter chooses. The code that takes it to 64 bit mode, with the page
//! tables of the kernel, is the trampoline below. It is copied to a free
//! page of low memory, given the data it needs, and run by an INIT and two
//! startup interrupts. The processors start one after the other, each with
//! its own stack. For now they only report that they are alive and halt.

use crate::{acpi, apic, cpu, memory, paging};
use core::arch::global_asm;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

// The trampoline. Everything is addressed relative to its first byte, so the
// page it is copied to can be any page below 1 MiB. Segment register based
// code in real mode and the base kept in rbx in the later modes give it its
// place. The places the start needs filled in are the offsets of the
// protected mode and long mode entries, the page tables, a stack, the entry
// function and the number of the processor.
global_asm!(
    r#"
    .global leonardo_ap_start
    .global leonardo_ap_end
    .global leonardo_ap_protected_offset
    .global leonardo_ap_protected
    .global leonardo_ap_long_offset
    .global leonardo_ap_long

    .code16
    leonardo_ap_start:
        cli
        cld
        mov ax, cs
        mov ds, ax
        movzx ebx, ax
        shl ebx, 4
        lgdt [0x820]
        mov eax, cr0
        or eax, 1
        mov cr0, eax
        .byte 0x66, 0xEA
    leonardo_ap_protected_offset:
        .long 0
        .word 0x08

    .code32
    leonardo_ap_protected:
        mov ax, 0x10
        mov ds, ax
        mov es, ax
        mov ss, ax
        mov eax, cr4
        or eax, 0x20
        mov cr4, eax
        mov eax, [ebx + 0x800]
        mov cr3, eax
        mov ecx, 0xC0000080
        rdmsr
        or eax, 0x900
        wrmsr
        mov eax, cr0
        or eax, 0x80010000
        mov cr0, eax
        .byte 0xEA
    leonardo_ap_long_offset:
        .long 0
        .word 0x18

    .code64
    leonardo_ap_long:
        mov ax, 0x10
        mov ds, ax
        mov es, ax
        mov ss, ax
        mov rsp, [rbx + 0x808]
        mov edi, [rbx + 0x818]
        mov rsi, [rbx + 0x830]
        mov rax, [rbx + 0x810]
        xor ebp, ebp
        call rax
    1:
        hlt
        jmp 1b

    leonardo_ap_end:
    "#
);

extern "C" {
    static leonardo_ap_start: u8;
    static leonardo_ap_end: u8;
    static leonardo_ap_protected_offset: u8;
    static leonardo_ap_protected: u8;
    static leonardo_ap_long_offset: u8;
    static leonardo_ap_long: u8;
}

// The data area of the trampoline page. The code reads it at these places.
const DATA: usize = 0x800;
const TABLES: usize = 0x00;
const STACK: usize = 0x08;
const ENTRY: usize = 0x10;
const ID: usize = 0x18;
const GDT_POINTER: usize = 0x20;
const GDT: usize = 0x40;
const ARGUMENT: usize = 0x30;

/// Processors that reached the entry function.
static ALIVE: AtomicU32 = AtomicU32::new(0);
/// Processors the starter brought up, the one that runs the kernel not counted.
static STARTED: AtomicUsize = AtomicUsize::new(0);

/// How many other processors are running.
pub fn started() -> usize {
    STARTED.load(Ordering::Relaxed)
}

/// What a processor needs from the one that starts it.
struct CoreStart {
    segments: alloc::boxed::Box<cpu::CoreSegments>,
}

/// The vector of the timer of the other processors, and the vector that asks
/// them to drop their cached translations.
pub const TIMER_VECTOR: usize = 0x30;
pub const FLUSH_VECTOR: usize = 0x31;

/// Ticks of the timer of every other processor, by identity of its local
/// controller. Identities above the table are not counted.
static CORE_TICKS: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
/// Processors that answered the last request to flush.
static FLUSHED: AtomicU32 = AtomicU32::new(0);

/// How many ticks the timer of a processor has counted, for the others, since
/// the first processor counts in `cpu::ticks`.
pub fn core_ticks(apic_id: u32) -> u64 {
    CORE_TICKS
        .get(apic_id as usize)
        .map_or(0, |t| t.load(Ordering::Relaxed))
}

/// Counts a tick of the timer of this processor and acknowledges it.
pub(crate) fn count_core_tick() {
    if let Some(ticks) = CORE_TICKS.get(apic::local_id() as usize) {
        ticks.fetch_add(1, Ordering::Relaxed);
    }
    apic::end_of_interrupt();
}

/// The vector that wakes a processor that waits for a job.
pub const WAKE_VECTOR: usize = 0x32;

/// Only there to end the wait of a processor, the work is found by looking at its job.
pub(crate) extern "x86-interrupt" fn wake_interrupt(_frame: cpu::InterruptFrame) {
    apic::end_of_interrupt();
}

/// Identity of the local controller of every processor, by index. The first
/// processor has index 0 and the others follow in the order they started.
static CORE_APIC: [AtomicU32; crate::percpu::MAX_CORES] =
    [const { AtomicU32::new(0) }; crate::percpu::MAX_CORES];

/// How many turns of processes the processor with this identity ran.
pub fn core_turns(apic_id: u32) -> u64 {
    (0..cores())
        .find(|&i| {
            CORE_APIC[i].load(Ordering::Relaxed) == apic_id
                || (i == 0 && apic_id == apic::local_id())
        })
        .map_or(0, |i| {
            crate::percpu::core_at(i).turns.load(Ordering::Relaxed)
        })
}

/// The number of processors that run turns, the first one included.
pub fn cores() -> usize {
    1 + started().min(crate::percpu::MAX_CORES - 1)
}

/// Wakes the processor with this index so that it looks at its job.
pub fn wake(index: usize) {
    apic::send_ipi(
        CORE_APIC[index].load(Ordering::Relaxed),
        0x4000 | WAKE_VECTOR as u32,
    );
}

pub(crate) extern "x86-interrupt" fn flush_interrupt(_frame: cpu::InterruptFrame) {
    // Loading the tables again drops every cached translation.
    // SAFETY: the same value goes back into cr3.
    unsafe { core::arch::asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _, options(nostack)) };
    FLUSHED.fetch_add(1, Ordering::SeqCst);
    apic::end_of_interrupt();
}

/// Makes the other processors forget what they cached about the page tables.
/// Called when a mapping of the kernel changes.
pub fn flush_others() {
    let others = STARTED.load(Ordering::Relaxed) as u32;
    if others == 0 {
        return;
    }
    let before = FLUSHED.load(Ordering::SeqCst);
    apic::broadcast(FLUSH_VECTOR as u8);
    let mut spins = 0u64;
    while FLUSHED.load(Ordering::SeqCst).wrapping_sub(before) < others && spins < 100_000_000 {
        spins += 1;
        core::hint::spin_loop();
    }
}

/// Where a processor lands once it runs 64 bit code on its own stack.
extern "sysv64" fn core_main(index: u32, start: *mut CoreStart) -> ! {
    // SAFETY: the starter leaked the value for this processor alone.
    let slot = unsafe { (*start).segments.install() };
    crate::percpu::init(index as usize);
    crate::percpu::core()
        .kernel_stack_slot
        .store(slot, Ordering::Relaxed);
    cpu::load_idt();
    apic::enable_local();
    apic::start_core_timer(TIMER_VECTOR as u8, cpu::TIMER_HZ);
    ALIVE.fetch_add(1, Ordering::SeqCst);
    wait_for_jobs()
}

/// The kernel thread of every other processor. It waits for a turn that the
/// first processor hands over, runs it and says it is done.
fn wait_for_jobs() -> ! {
    use crate::percpu::{core, JOB_DONE, JOB_PENDING};
    let state = core();
    loop {
        // SAFETY: masking interrupts is always allowed.
        unsafe { core::arch::asm!("cli", options(nomem, nostack)) };
        if state.job_state.load(Ordering::Acquire) == JOB_PENDING {
            // SAFETY: as above.
            unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
            let thread = state.job_thread.load(Ordering::Relaxed);
            state
                .pid
                .store(state.job_pid.load(Ordering::Relaxed), Ordering::Relaxed);
            let start = cpu::ticks();
            // SAFETY: the first processor keeps the thread alive until it sees the job done.
            let exit =
                crate::thread::run(unsafe { &*thread }, state.job_ms.load(Ordering::Relaxed));
            state
                .job_ticks
                .store(cpu::ticks() - start, Ordering::Relaxed);
            state.pid.store(0, Ordering::Relaxed);
            state.job_exit.store(exit as u8, Ordering::Relaxed);
            state.turns.fetch_add(1, Ordering::Relaxed);
            state.job_state.store(JOB_DONE, Ordering::Release);
            continue;
        }
        // The instruction after `sti` runs before an interrupt can come in, so
        // one that arrived meanwhile ends the wait at once.
        // SAFETY: waiting for an interrupt is always allowed.
        unsafe { core::arch::asm!("sti", "hlt", options(nomem, nostack)) };
    }
}

fn offset(symbol: *const u8) -> usize {
    symbol as usize - core::ptr::addr_of!(leonardo_ap_start) as usize
}

/// Waits for the given number of timer ticks, which needs interrupts on.
fn wait_ms(ms: u64) {
    let until = cpu::ticks() + ms;
    while cpu::ticks() < until {
        core::hint::spin_loop();
    }
}

/// Starts every other enabled processor. Returns how many came up. Needs the
/// local controller and the timer running.
pub fn start() -> usize {
    let Some(machine) = acpi::machine() else {
        return 0;
    };
    let base = memory::low_page();
    let tables = paging::kernel_root();
    // The trampoline loads the tables with a 32 bit move.
    if !apic::active() || base == 0 || tables == 0 || tables > u32::MAX as usize {
        return 0;
    }
    let me = apic::local_id();
    let (start, end) = (
        core::ptr::addr_of!(leonardo_ap_start),
        core::ptr::addr_of!(leonardo_ap_end),
    );
    let size = end as usize - start as usize;
    if size > memory::PAGE_SIZE {
        return 0;
    }
    paging::set_executable(base, true);
    // SAFETY: the page is free low memory that nothing else uses, the symbols
    // delimit the trampoline, and the offsets patched lie inside it.
    unsafe {
        core::ptr::copy_nonoverlapping(start, base as *mut u8, size);
        let at = |symbol: *const u8| base + offset(symbol);
        let put32 = |symbol: *const u8, value: u32| (at(symbol) as *mut u32).write_unaligned(value);
        put32(
            core::ptr::addr_of!(leonardo_ap_protected_offset),
            (base + offset(core::ptr::addr_of!(leonardo_ap_protected))) as u32,
        );
        put32(
            core::ptr::addr_of!(leonardo_ap_long_offset),
            (base + offset(core::ptr::addr_of!(leonardo_ap_long))) as u32,
        );
        // The data area, at fixed places the code knows. Null, a 32 bit code
        // segment, a data segment and a 64 bit code segment make the table.
        let data = base + DATA;
        ((data + GDT) as *mut [u64; 4]).write_unaligned([
            0,
            0x00CF_9A00_0000_FFFF,
            0x00CF_9200_0000_FFFF,
            0x00AF_9A00_0000_FFFF,
        ]);
        ((data + GDT_POINTER) as *mut u16).write_unaligned(31);
        ((data + GDT_POINTER + 2) as *mut u32).write_unaligned((data + GDT) as u32);
        ((data + TABLES) as *mut u64).write_unaligned(tables as u64);
        ((data + ENTRY) as *mut u64).write_unaligned(core_main as *const () as usize as u64);
    }
    let mut count = 0;
    for cpu in machine.cpus.iter().filter(|c| c.enabled && c.apic_id != me) {
        let Some(stack) = memory::alloc_pages(STACK_PAGES) else {
            break;
        };
        let alive = ALIVE.load(Ordering::SeqCst);
        // SAFETY: as above, the data fields lie inside the copied page.
        unsafe {
            ((base + DATA + STACK) as *mut u64)
                .write_volatile((stack + STACK_PAGES * memory::PAGE_SIZE) as u64);
            // The processor learns its index, the first one is 0.
            ((base + DATA + ID) as *mut u64).write_volatile((count + 1) as u64);
            CORE_APIC[count + 1].store(cpu.apic_id, Ordering::Relaxed);
            let start = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(CoreStart {
                segments: cpu::CoreSegments::new(),
            }));
            ((base + DATA + ARGUMENT) as *mut u64).write_volatile(start as u64);
        }
        // INIT, then two startup interrupts that carry the page of the code.
        apic::send_ipi(cpu.apic_id, 0x4500);
        wait_ms(10);
        let vector = (base >> 12) as u32;
        for _ in 0..2 {
            apic::send_ipi(cpu.apic_id, 0x4600 | vector);
            wait_ms(1);
        }
        let deadline = cpu::ticks() + 200;
        while ALIVE.load(Ordering::SeqCst) == alive && cpu::ticks() < deadline {
            core::hint::spin_loop();
        }
        if ALIVE.load(Ordering::SeqCst) != alive {
            count += 1;
        } else {
            memory::free_pages(stack, STACK_PAGES);
        }
    }
    paging::set_executable(base, false);
    STARTED.store(count, Ordering::Relaxed);
    count
}

/// Pages of the stack of another processor, 64 KiB.
const STACK_PAGES: usize = 16;
