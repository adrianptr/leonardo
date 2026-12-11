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
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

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

/// Processors that reached the entry function.
static ALIVE: AtomicU32 = AtomicU32::new(0);
/// Processors the starter brought up, the one that runs the kernel not counted.
static STARTED: AtomicUsize = AtomicUsize::new(0);

/// How many other processors are running.
pub fn started() -> usize {
    STARTED.load(Ordering::Relaxed)
}

/// Where a processor lands once it runs 64 bit code on its own stack.
extern "sysv64" fn core_main(_id: u32) -> ! {
    cpu::load_core_segments();
    ALIVE.fetch_add(1, Ordering::SeqCst);
    loop {
        // SAFETY: halting is always allowed, interrupts are off.
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) };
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
            ((base + DATA + ID) as *mut u64).write_volatile(u64::from(cpu.apic_id));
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
