//! The processor side of the kernel on x86_64: segments, interrupts, the
//! legacy interrupt controller and the timer.
//!
//! This module only does what has to be native. It sets up the tables, hands
//! every interrupt to the event queue and counts timer ticks. Everything that
//! decides what to do with an event is JavaScript.

use crate::events::{self, Event};
use crate::host;
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

/// First interrupt vector of the remapped legacy controller.
pub const IRQ_BASE: u8 = 0x20;
/// Timer ticks per second.
pub const TIMER_HZ: u32 = 1000;
const PIT_FREQUENCY: u32 = 1_193_182;
const PIT_DIVISOR: u32 = PIT_FREQUENCY / TIMER_HZ;

static TICKS: AtomicU64 = AtomicU64::new(0);

pub fn outb(port: u16, value: u8) {
    // SAFETY: port output has no memory effects.
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) };
}

pub fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: port input has no memory effects.
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack)) };
    value
}

pub fn outw(port: u16, value: u16) {
    // SAFETY: port output has no memory effects.
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack)) };
}

pub fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: port input has no memory effects.
    unsafe { asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack)) };
    value
}

pub fn outl(port: u16, value: u32) {
    // SAFETY: port output has no memory effects.
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack)) };
}

pub fn inl(port: u16) -> u32 {
    let value: u32;
    // SAFETY: port input has no memory effects.
    unsafe { asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack)) };
    value
}

pub(crate) fn rdmsr(msr: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: the callers read model specific registers that exist on x86_64.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nomem, nostack))
    };
    (u64::from(high) << 32) | u64::from(low)
}

pub(crate) fn wrmsr(msr: u32, value: u64) {
    // SAFETY: the callers write registers that exist on x86_64.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nomem, nostack));
    }
}

/// Milliseconds since the timer started, from the tick count.
pub fn uptime_ms() -> f64 {
    TICKS.load(Ordering::Relaxed) as f64 * 1000.0 / f64::from(TIMER_HZ)
}

pub fn disable_interrupts() {
    // SAFETY: masking interrupts is always allowed.
    unsafe { asm!("cli", options(nomem, nostack)) };
}

pub fn enable_interrupts() {
    // SAFETY: the tables are loaded before this is called.
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Sleeps until the next interrupt unless something is already waiting.
pub fn idle() {
    disable_interrupts();
    if events::is_empty() {
        // SAFETY: `sti` takes effect after the next instruction, so no interrupt
        // can slip in between it and `hlt`.
        unsafe { asm!("sti", "hlt", options(nomem, nostack)) };
    } else {
        enable_interrupts();
    }
}

pub fn halt_forever() -> ! {
    disable_interrupts();
    loop {
        // SAFETY: halting the CPU is always safe.
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}

// Segments

#[repr(C, packed)]
struct Tss {
    reserved0: u32,
    rsp: [u64; 3],
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    io_map_base: u16,
}

#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    base: u64,
}

const STACK_SIZE: usize = 16 * 1024;

#[repr(align(16))]
struct Stack(#[allow(dead_code)] [u8; STACK_SIZE]);

static mut DOUBLE_FAULT_STACK: Stack = Stack([0; STACK_SIZE]);
static mut PAGE_FAULT_STACK: Stack = Stack([0; STACK_SIZE]);
static mut TSS: Tss = Tss {
    reserved0: 0,
    rsp: [0; 3],
    reserved1: 0,
    ist: [0; 7],
    reserved2: 0,
    reserved3: 0,
    io_map_base: core::mem::size_of::<Tss>() as u16,
};
// Null, kernel code, kernel data and the two slots of the task state segment.
// followed by the user data and user code segments.
static mut GDT: [u64; 7] = [0; 7];

pub(crate) const KERNEL_CODE: u16 = 0x08;
/// Selectors of ring 3, with the requested privilege level 3 in the low bits.
pub(crate) const USER_DATA: u16 = 0x28 | 3;
pub(crate) const USER_CODE: u16 = 0x30 | 3;
pub(crate) const KERNEL_DATA: u16 = 0x10;
const TSS_SELECTOR: u16 = 0x18;

/// The segment table, task state segment and interrupt stacks that one
/// processor needs. Every processor has its own, since the task state segment
/// is marked busy when it is loaded and holds the stacks of that processor.
pub(crate) struct CoreSegments {
    gdt: [u64; 7],
    tss: Tss,
    double_fault: Stack,
    page_fault: Stack,
}

impl CoreSegments {
    pub(crate) fn new() -> alloc::boxed::Box<CoreSegments> {
        alloc::boxed::Box::new(CoreSegments {
            gdt: [0; 7],
            tss: Tss {
                reserved0: 0,
                rsp: [0; 3],
                reserved1: 0,
                ist: [0; 7],
                reserved2: 0,
                reserved3: 0,
                io_map_base: core::mem::size_of::<Tss>() as u16,
            },
            double_fault: Stack([0; STACK_SIZE]),
            page_fault: Stack([0; STACK_SIZE]),
        })
    }

    /// Loads the tables on the processor that runs now.
    ///
    /// # Safety
    ///
    /// The value must stay where it is for as long as the processor runs, so
    /// it has to be leaked or static, and only this processor may use it.
    /// Loading the segments clears the GS base, so the caller sets up the
    /// state of the processor afterwards.
    pub(crate) unsafe fn install(&mut self) -> *mut u64 {
        let double_fault = core::ptr::addr_of!(self.double_fault) as u64 + STACK_SIZE as u64;
        let page_fault = core::ptr::addr_of!(self.page_fault) as u64 + STACK_SIZE as u64;
        // SAFETY: forwarded from the caller contract.
        unsafe {
            install_segments(&mut self.gdt, &mut self.tss, double_fault, page_fault);
        }
        // The place of the stack pointer for ring 3 in the task state segment,
        // which the caller records in the state of the processor.
        core::ptr::addr_of_mut!(self.tss.rsp[0])
    }
}

/// Fills a segment table and a task state segment and makes them the ones in use.
///
/// # Safety
///
/// The tables must stay alive and untouched by other code while loaded, and
/// the selectors match the descriptors built here.
unsafe fn install_segments(gdt: &mut [u64; 7], tss: &mut Tss, double_fault: u64, page_fault: u64) {
    tss.ist[0] = double_fault;
    tss.ist[1] = page_fault;
    let tss_base = tss as *mut Tss as u64;
    let tss_limit = core::mem::size_of::<Tss>() as u64 - 1;
    gdt[0] = 0;
    gdt[1] = 0x00AF_9A00_0000_FFFF;
    gdt[2] = 0x00CF_9200_0000_FFFF;
    gdt[3] = (tss_limit & 0xFFFF)
        | ((tss_base & 0xFF_FFFF) << 16)
        | (0x89u64 << 40)
        | (((tss_limit >> 16) & 0xF) << 48)
        | (((tss_base >> 24) & 0xFF) << 56);
    gdt[4] = tss_base >> 32;
    gdt[5] = 0x00CF_F200_0000_FFFF;
    gdt[6] = 0x00AF_FA00_0000_FFFF;
    let pointer = TablePointer {
        limit: (core::mem::size_of::<[u64; 7]>() - 1) as u16,
        base: gdt.as_ptr() as u64,
    };
    // SAFETY: forwarded from the caller contract.
    unsafe {
        asm!(
            "lgdt [{ptr}]",
            "push {code}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov ss, {data:x}",
            "xor {tmp:e}, {tmp:e}",
            "mov fs, {tmp:x}",
            "mov gs, {tmp:x}",
            "ltr {tss:x}",
            ptr = in(reg) &pointer,
            code = in(reg) u64::from(KERNEL_CODE),
            data = in(reg) u32::from(KERNEL_DATA),
            tss = in(reg) u32::from(TSS_SELECTOR),
            tmp = out(reg) _,
            options(preserves_flags),
        );
    }
}

fn load_segments() {
    // SAFETY: the tables are static, only this function touches them, once.
    unsafe {
        let double_fault = core::ptr::addr_of!(DOUBLE_FAULT_STACK) as u64 + STACK_SIZE as u64;
        let page_fault = core::ptr::addr_of!(PAGE_FAULT_STACK) as u64 + STACK_SIZE as u64;
        install_segments(
            &mut *core::ptr::addr_of_mut!(GDT),
            &mut *core::ptr::addr_of_mut!(TSS),
            double_fault,
            page_fault,
        );
    }
    // Loading the segments cleared the GS base, so the state of this
    // processor is set after it. It also tells where the task state segment is.
    crate::percpu::init(0);
    crate::percpu::core().kernel_stack_slot.store(
        // SAFETY: only the address of the field is taken.
        unsafe { core::ptr::addr_of_mut!(TSS.rsp[0]) },
        Ordering::Relaxed,
    );
}

// Interrupt descriptor table

#[derive(Clone, Copy)]
#[repr(C)]
struct Gate {
    offset_low: u16,
    selector: u16,
    ist: u8,
    attributes: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

const EMPTY_GATE: Gate = Gate {
    offset_low: 0,
    selector: 0,
    ist: 0,
    attributes: 0,
    offset_mid: 0,
    offset_high: 0,
    reserved: 0,
};

static mut IDT: [Gate; 256] = [EMPTY_GATE; 256];

fn set_gate(vector: usize, handler: usize, ist: u8) {
    set_gate_with(vector, handler, ist, 0x8E);
}

fn set_gate_with(vector: usize, handler: usize, ist: u8, attributes: u8) {
    let gate = Gate {
        offset_low: handler as u16,
        selector: KERNEL_CODE,
        ist,
        attributes,
        offset_mid: (handler >> 16) as u16,
        offset_high: (handler >> 32) as u32,
        reserved: 0,
    };
    // SAFETY: the table is only written during setup, before interrupts are enabled.
    unsafe { (*core::ptr::addr_of_mut!(IDT))[vector] = gate };
}

/// What the processor pushes when it enters a handler.
#[repr(C)]
pub struct InterruptFrame {
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

const EXCEPTION_NAMES: [&str; 32] = [
    "divide error",
    "debug",
    "non maskable interrupt",
    "breakpoint",
    "overflow",
    "bound range exceeded",
    "invalid opcode",
    "device not available",
    "double fault",
    "coprocessor segment overrun",
    "invalid tss",
    "segment not present",
    "stack fault",
    "general protection fault",
    "page fault",
    "reserved",
    "x87 floating point",
    "alignment check",
    "machine check",
    "simd floating point",
    "virtualization",
    "control protection",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "hypervisor injection",
    "vmm communication",
    "security",
    "reserved",
];

/// Counts the exceptions the kernel handled and returned from, which is only
/// breakpoints, so boot checks can see that the table works.
static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);

pub fn breakpoints_handled() -> u64 {
    BREAKPOINTS.load(Ordering::Relaxed)
}

fn report_exception(vector: usize, frame: &InterruptFrame, code: Option<u64>) {
    let (rip, cs, rflags, rsp) = (frame.rip, frame.cs, frame.rflags, frame.rsp);
    print_exception(vector, rip, cs, rflags, rsp, code);
}

/// Sets the stack that the processor switches to when an interrupt or a system
/// call comes from ring 3.
pub(crate) fn set_kernel_stack(top: u64) {
    let slot = crate::percpu::core()
        .kernel_stack_slot
        .load(Ordering::Relaxed);
    // SAFETY: the slot is the stack pointer field of the task state segment of
    // this processor, written only by it, and the processor reads it only when
    // it takes an interrupt from ring 3.
    unsafe { slot.write_unaligned(top) };
}

/// Reports a page fault that the entry code in the thread module found fatal.
pub(crate) fn report_fault(vector: usize, rip: u64, cs: u64, rflags: u64, rsp: u64, code: u64) {
    print_exception(vector, rip, cs, rflags, rsp, Some(code));
}

fn print_exception(vector: usize, rip: u64, cs: u64, rflags: u64, rsp: u64, code: Option<u64>) {
    let cr2: u64;
    // SAFETY: reading cr2 has no side effects.
    unsafe { asm!("mov {}, cr2", out(reg) cr2, options(nomem, nostack)) };
    let name = EXCEPTION_NAMES.get(vector).copied().unwrap_or("unknown");
    host::print(&alloc::format!(
        "\nEXCEPTION {vector} {name}\n  rip {rip:#x} cs {cs:#x} rflags {rflags:#x} rsp {rsp:#x}\n"
    ));
    if let Some(code) = code {
        host::print(&alloc::format!("  error code {code:#x}\n"));
    }
    if vector == 14 {
        host::print(&alloc::format!("  address {cr2:#x}\n"));
    }
}

macro_rules! exception {
    ($name:ident, $vector:expr) => {
        extern "x86-interrupt" fn $name(frame: InterruptFrame) {
            report_exception($vector, &frame, None);
            halt_forever();
        }
    };
}

macro_rules! exception_with_code {
    ($name:ident, $vector:expr) => {
        extern "x86-interrupt" fn $name(frame: InterruptFrame, code: u64) {
            report_exception($vector, &frame, Some(code));
            halt_forever();
        }
    };
}

exception!(debug, 1);
exception!(non_maskable, 2);
exception!(overflow, 4);
exception!(bound_range, 5);
exception!(device_not_available, 7);
exception_with_code!(invalid_tss, 10);
exception_with_code!(segment_not_present, 11);
exception_with_code!(stack_fault, 12);
exception!(x87_floating_point, 16);
exception_with_code!(alignment_check, 17);
exception!(simd_floating_point, 19);
exception!(virtualization, 20);

extern "x86-interrupt" fn double_fault(frame: InterruptFrame, code: u64) -> ! {
    report_exception(8, &frame, Some(code));
    halt_forever()
}

extern "x86-interrupt" fn machine_check(frame: InterruptFrame) -> ! {
    report_exception(18, &frame, None);
    halt_forever()
}

extern "x86-interrupt" fn breakpoint(frame: InterruptFrame) {
    BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
    let rip = frame.rip;
    host::print(&alloc::format!("breakpoint at {rip:#x}\n"));
}

extern "x86-interrupt" fn unexpected(_frame: InterruptFrame) {
    // An interrupt nobody asked for, such as one the firmware left armed.
}

// Legacy interrupt controller and timer

const PIC1_COMMAND: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_COMMAND: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;

pub(crate) fn end_of_interrupt(irq: u8) {
    if crate::apic::active() {
        crate::apic::end_of_interrupt();
        return;
    }
    if irq >= 8 {
        outb(PIC2_COMMAND, 0x20);
    }
    outb(PIC1_COMMAND, 0x20);
}

fn init_pic() {
    // Start the initialization, set the vector offsets, the cascade and 8086 mode.
    outb(PIC1_COMMAND, 0x11);
    outb(PIC2_COMMAND, 0x11);
    outb(PIC1_DATA, IRQ_BASE);
    outb(PIC2_DATA, IRQ_BASE + 8);
    outb(PIC1_DATA, 4);
    outb(PIC2_DATA, 2);
    outb(PIC1_DATA, 0x01);
    outb(PIC2_DATA, 0x01);
    // Everything is masked except the cascade line, devices are enabled on request.
    outb(PIC1_DATA, 0xFB);
    outb(PIC2_DATA, 0xFF);
}

/// Lets the interrupt of a legacy device reach the processor.
pub fn enable_irq(irq: u8) {
    if crate::apic::active() {
        crate::apic::enable_irq(irq);
        return;
    }
    let (port, bit) = if irq < 8 {
        (PIC1_DATA, irq)
    } else {
        (PIC2_DATA, irq - 8)
    };
    outb(port, inb(port) & !(1 << bit));
}

/// Stops the interrupt of a legacy device.
pub fn disable_irq(irq: u8) {
    if crate::apic::active() {
        crate::apic::disable_irq(irq);
        return;
    }
    let (port, bit) = if irq < 8 {
        (PIC1_DATA, irq)
    } else {
        (PIC2_DATA, irq - 8)
    };
    outb(port, inb(port) | (1 << bit));
}

fn init_timer() {
    outb(0x43, 0x34);
    outb(0x40, PIT_DIVISOR as u8);
    outb(0x40, (PIT_DIVISOR >> 8) as u8);
}

/// Counts a timer tick and acknowledges the interrupt. The timer entry of the
/// thread switch calls this, see `thread`.
pub(crate) fn count_tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    end_of_interrupt(0);
}

/// Timer ticks since the timer started.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

extern "x86-interrupt" fn keyboard_interrupt(_frame: InterruptFrame) {
    // The controller keeps the interrupt line up until the byte is read.
    let scancode = inb(0x60);
    events::push(Event {
        vector: IRQ_BASE + 1,
        data: scancode,
    });
    end_of_interrupt(1);
}

extern "x86-interrupt" fn mouse_interrupt(_frame: InterruptFrame) {
    // The controller keeps the interrupt line up until the byte is read.
    let byte = inb(0x60);
    events::push(Event {
        vector: IRQ_BASE + 12,
        data: byte,
    });
    end_of_interrupt(12);
}

extern "x86-interrupt" fn device_interrupt<const IRQ: u8>(_frame: InterruptFrame) {
    events::push(Event {
        vector: IRQ_BASE + IRQ,
        data: 0,
    });
    end_of_interrupt(IRQ);
}

/// First of the interrupt vectors that devices raise with message signaled
/// interrupts, and how many there are.
pub const MSI_BASE: usize = 0x50;
pub const MSI_VECTORS: usize = 16;

static MSI_COUNTS: [AtomicU64; MSI_VECTORS] = [const { AtomicU64::new(0) }; MSI_VECTORS];

extern "x86-interrupt" fn msi_interrupt<const INDEX: usize>(_frame: InterruptFrame) {
    MSI_COUNTS[INDEX].fetch_add(1, Ordering::Release);
    crate::apic::end_of_interrupt();
}

/// How many times a message signaled interrupt arrived.
pub fn msi_count(index: usize) -> u64 {
    MSI_COUNTS
        .get(index)
        .map_or(0, |count| count.load(Ordering::Acquire))
}

/// Sleeps the processor until an interrupt arrives, unless the count of an
/// interrupt already moved past `seen`. Any interrupt ends the sleep, so the
/// caller checks again.
pub fn wait_msi(index: usize, seen: u64) {
    disable_interrupts();
    if msi_count(index) == seen {
        // SAFETY: `sti` takes effect after the next instruction, so no interrupt
        // can slip in between it and `hlt`.
        unsafe { asm!("sti", "hlt", options(nomem, nostack)) };
    } else {
        enable_interrupts();
    }
}

/// Silences the local APIC timer that the firmware may have left running.
fn mask_firmware_timer() {
    const IA32_APIC_BASE: u32 = 0x1B;
    const X2APIC_LVT_TIMER: u32 = 0x832;
    let base = rdmsr(IA32_APIC_BASE);
    if base & (1 << 11) == 0 {
        return;
    }
    if base & (1 << 10) != 0 {
        let lvt = rdmsr(X2APIC_LVT_TIMER);
        wrmsr(X2APIC_LVT_TIMER, lvt | 0x10000);
    } else {
        let address = (base & 0xFFFF_F000) as usize + 0x320;
        // SAFETY: the local APIC registers are memory mapped at the base address
        // that the processor reports, and firmware maps them.
        unsafe {
            let register = address as *mut u32;
            register.write_volatile(register.read_volatile() | 0x10000);
        }
    }
}

macro_rules! msi_gates {
    ($($index:literal),*) => {
        $( set_gate(MSI_BASE + $index, msi_interrupt::<$index> as *const () as usize, 0); )*
    };
}

macro_rules! irq_gates {
    ($($irq:literal),*) => {
        $( set_gate((IRQ_BASE + $irq) as usize, device_interrupt::<$irq> as *const () as usize, 0); )*
    };
}

fn init_idt() {
    for vector in 0..256 {
        set_gate(vector, unexpected as *const () as usize, 0);
    }
    set_gate(
        0,
        crate::thread::leonardo_fault_divide as *const () as usize,
        0,
    );
    set_gate(1, debug as *const () as usize, 0);
    set_gate(2, non_maskable as *const () as usize, 0);
    set_gate(3, breakpoint as *const () as usize, 0);
    set_gate(4, overflow as *const () as usize, 0);
    set_gate(5, bound_range as *const () as usize, 0);
    set_gate(
        6,
        crate::thread::leonardo_fault_opcode as *const () as usize,
        0,
    );
    set_gate(7, device_not_available as *const () as usize, 0);
    set_gate(8, double_fault as *const () as usize, 1);
    set_gate(10, invalid_tss as *const () as usize, 0);
    set_gate(11, segment_not_present as *const () as usize, 0);
    set_gate(12, stack_fault as *const () as usize, 0);
    set_gate(
        13,
        crate::thread::leonardo_fault_protection as *const () as usize,
        0,
    );
    set_gate(
        14,
        crate::thread::leonardo_fault_page as *const () as usize,
        2,
    );
    set_gate(16, x87_floating_point as *const () as usize, 0);
    set_gate(17, alignment_check as *const () as usize, 0);
    set_gate(18, machine_check as *const () as usize, 0);
    set_gate(19, simd_floating_point as *const () as usize, 0);
    set_gate(20, virtualization as *const () as usize, 0);
    set_gate(
        IRQ_BASE as usize,
        crate::thread::leonardo_timer_entry as *const () as usize,
        0,
    );
    // Gates that ring 3 may raise on purpose, the switch and the system call.
    set_gate_with(
        crate::thread::SWITCH_VECTOR,
        crate::thread::leonardo_switch_entry as *const () as usize,
        0,
        0xEE,
    );
    set_gate_with(
        crate::syscall::VECTOR,
        crate::thread::leonardo_syscall_entry as *const () as usize,
        0,
        0xEF,
    );
    set_gate(
        (IRQ_BASE + 1) as usize,
        keyboard_interrupt as *const () as usize,
        0,
    );
    set_gate(
        crate::smp::TIMER_VECTOR,
        crate::thread::leonardo_core_timer_entry as *const () as usize,
        0,
    );
    set_gate(
        crate::smp::WAKE_VECTOR,
        crate::smp::wake_interrupt as *const () as usize,
        0,
    );
    set_gate(
        crate::smp::FLUSH_VECTOR,
        crate::smp::flush_interrupt as *const () as usize,
        0,
    );
    set_gate(
        (IRQ_BASE + 12) as usize,
        mouse_interrupt as *const () as usize,
        0,
    );
    irq_gates!(2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15);
    msi_gates!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
    load_idt();
}

/// Loads the interrupt table on the processor that runs now. The table is
/// shared by all processors.
pub(crate) fn load_idt() {
    // SAFETY: the table is static and complete once `init_idt` is done.
    unsafe {
        let pointer = TablePointer {
            limit: (core::mem::size_of::<[Gate; 256]>() - 1) as u16,
            base: core::ptr::addr_of!(IDT) as u64,
        };
        asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
    }
}

/// Takes the processor over from the firmware: own segments, own interrupt
/// table, the controller remapped and the timer running. Interrupts stay
/// disabled, the caller enables them when it is ready.
pub fn init() {
    disable_interrupts();
    mask_firmware_timer();
    load_segments();
    init_idt();
    init_pic();
    // The controllers of the board and their timer when the tables describe
    // them, the legacy ones otherwise.
    if !crate::apic::init(TIMER_HZ) {
        init_timer();
        enable_irq(0);
    }
}

/// Raises a breakpoint exception, which the kernel handles and returns from.
pub fn trigger_breakpoint() {
    // SAFETY: the breakpoint handler returns to the next instruction.
    unsafe { asm!("int3", options(nomem, nostack)) };
}
