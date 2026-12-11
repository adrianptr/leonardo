//! The local and I/O interrupt controllers.
//!
//! They replace the legacy controller and the legacy timer. The local
//! controller of each processor takes the timer and acknowledges interrupts,
//! the I/O controller of the board routes the interrupts of devices to a
//! processor. The vectors stay the ones of the legacy scheme (`IRQ_BASE` plus
//! the interrupt number), so nothing above this module notices the change.
//! When the tables of the machine are missing the kernel keeps the legacy
//! controller and the legacy timer.

use crate::acpi;
use crate::cpu::{self, IRQ_BASE};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const IA32_APIC_BASE: u32 = 0x1B;
const ID: usize = 0x20;
const EOI: usize = 0xB0;
const SPURIOUS: usize = 0xF0;
const LVT_TIMER: usize = 0x320;
const TIMER_INITIAL: usize = 0x380;
const TIMER_CURRENT: usize = 0x390;
const TIMER_DIVIDE: usize = 0xE0 + 0x300;
const SPURIOUS_VECTOR: u32 = 0xFF;
const MASKED: u32 = 1 << 16;
const PERIODIC: u32 = 1 << 17;

/// Set once the controllers run, from then on the legacy one stays silent.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Address of the registers of the local controller.
static LOCAL: AtomicUsize = AtomicUsize::new(0);
/// Ticks of the local timer in a millisecond, measured at start.
static PER_MS: AtomicUsize = AtomicUsize::new(0);

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn local(register: usize) -> *mut u32 {
    (LOCAL.load(Ordering::Relaxed) + register) as *mut u32
}

fn read_local(register: usize) -> u32 {
    // SAFETY: the registers are mapped at this address, uncached, by `init`.
    unsafe { local(register).read_volatile() }
}

fn write_local(register: usize, value: u32) {
    // SAFETY: as above.
    unsafe { local(register).write_volatile(value) };
}

/// Tells the local controller that the interrupt is served.
pub(crate) fn end_of_interrupt() {
    write_local(EOI, 0);
}

fn read_io(base: usize, register: u32) -> u32 {
    // SAFETY: the registers of the controller are mapped, uncached, by `init`.
    unsafe {
        (base as *mut u32).write_volatile(register);
        ((base + 0x10) as *const u32).read_volatile()
    }
}

fn write_io(base: usize, register: u32, value: u32) {
    // SAFETY: as above.
    unsafe {
        (base as *mut u32).write_volatile(register);
        ((base + 0x10) as *mut u32).write_volatile(value);
    }
}

/// The controller and input that serve a legacy interrupt, and the way the
/// board wires it.
fn find_input(irq: u8) -> Option<(usize, u32, u32)> {
    let machine = acpi::machine()?;
    let (mut gsi, mut flags) = (u32::from(irq), 0u16);
    if let Some(o) = machine.overrides.iter().find(|o| o.source == irq) {
        gsi = o.gsi;
        flags = o.flags;
    }
    for controller in &machine.io_apics {
        let base = controller.address as usize;
        let inputs = ((read_io(base, 1) >> 16) & 0xFF) + 1;
        if gsi >= controller.gsi_base && gsi < controller.gsi_base + inputs {
            // Bits 0 and 1 are the polarity, 2 and 3 the trigger, 0 means the
            // bus default, which is high and edge for the legacy bus.
            let low = u32::from(flags & 3 == 3);
            let level = u32::from((flags >> 2) & 3 == 3);
            let entry = 0x10 + 2 * (gsi - controller.gsi_base);
            return Some((base, entry, low << 13 | level << 15));
        }
    }
    None
}

/// Lets the interrupt of a device reach the processor that runs now.
pub fn enable_irq(irq: u8) {
    let Some((base, entry, wiring)) = find_input(irq) else {
        return;
    };
    let target = read_local(ID) >> 24;
    write_io(base, entry + 1, target << 24);
    write_io(base, entry, u32::from(IRQ_BASE + irq) | wiring);
}

/// Stops the interrupt of a device.
pub fn disable_irq(irq: u8) {
    let Some((base, entry, _)) = find_input(irq) else {
        return;
    };
    write_io(base, entry, read_io(base, entry) | MASKED);
}

/// Measures how many ticks of the local timer pass in a millisecond, against
/// the legacy timer, which runs at a known frequency.
fn calibrate() -> u32 {
    // Channel 2 of the legacy timer counts 10 ms once, its gate is bit 0 of port 0x61.
    const COUNT: u16 = 11932;
    let gate = cpu::inb(0x61);
    cpu::outb(0x61, (gate & !0x02) | 0x01);
    cpu::outb(0x43, 0xB0);
    cpu::outb(0x42, COUNT as u8);
    cpu::outb(0x42, (COUNT >> 8) as u8);
    // Restart the count by dropping and raising the gate.
    cpu::outb(0x61, gate & !0x03);
    cpu::outb(0x61, (gate & !0x02) | 0x01);
    write_local(TIMER_DIVIDE, 0x3);
    write_local(LVT_TIMER, MASKED);
    write_local(TIMER_INITIAL, u32::MAX);
    let mut guard = 0u32;
    while cpu::inb(0x61) & 0x20 == 0 && guard < 50_000_000 {
        guard += 1;
    }
    let left = read_local(TIMER_CURRENT);
    write_local(TIMER_INITIAL, 0);
    cpu::outb(0x61, gate);
    (u32::MAX - left) / 10
}

/// Starts the controllers when the tables of the machine describe them. The
/// local timer then ticks `hz` times a second on `IRQ_BASE`. Returns false
/// and changes nothing when they cannot be used.
pub fn init(hz: u32) -> bool {
    let Some(machine) = acpi::machine() else {
        return false;
    };
    if machine.io_apics.is_empty() || machine.local_apic == 0 {
        return false;
    }
    // Take the controller out of the mode the firmware may have left it in and
    // switch it on in the plain memory mapped mode.
    let base = cpu::rdmsr(IA32_APIC_BASE);
    cpu::wrmsr(IA32_APIC_BASE, base & !(3 << 10));
    cpu::wrmsr(IA32_APIC_BASE, (base & !(1 << 10)) | (1 << 11));
    let address = machine.local_apic as usize;
    if !crate::paging::map_device(address) {
        return false;
    }
    for controller in &machine.io_apics {
        if !crate::paging::map_device(controller.address as usize) {
            return false;
        }
    }
    LOCAL.store(address, Ordering::Relaxed);
    write_local(SPURIOUS, SPURIOUS_VECTOR | 0x100);
    let per_ms = calibrate();
    if per_ms == 0 {
        return false;
    }
    PER_MS.store(per_ms as usize, Ordering::Relaxed);
    write_local(TIMER_DIVIDE, 0x3);
    write_local(LVT_TIMER, PERIODIC | u32::from(IRQ_BASE));
    write_local(TIMER_INITIAL, per_ms * 1000 / hz);
    ACTIVE.store(true, Ordering::Relaxed);
    true
}

/// The identity of the local controller of the processor that runs now.
pub fn local_id() -> u32 {
    read_local(ID) >> 24
}

/// Sends an interrupt to another processor. `low` holds the vector, the
/// delivery mode and the flags, see the ICR of the local controller.
pub fn send_ipi(target: u32, low: u32) {
    const ICR_LOW: usize = 0x300;
    const ICR_HIGH: usize = 0x310;
    const PENDING: u32 = 1 << 12;
    while read_local(ICR_LOW) & PENDING != 0 {
        core::hint::spin_loop();
    }
    write_local(ICR_HIGH, target << 24);
    write_local(ICR_LOW, low);
    while read_local(ICR_LOW) & PENDING != 0 {
        core::hint::spin_loop();
    }
}

/// Switches on the local controller of the processor that runs now. The
/// registers sit at the same address for every processor.
pub fn enable_local() {
    write_local(SPURIOUS, SPURIOUS_VECTOR | 0x100);
}

/// Starts the timer of the processor that runs now, `hz` ticks a second on
/// `vector`, with the speed the first processor measured.
pub fn start_core_timer(vector: u8, hz: u32) {
    let per_ms = PER_MS.load(Ordering::Relaxed) as u32;
    write_local(TIMER_DIVIDE, 0x3);
    write_local(LVT_TIMER, PERIODIC | u32::from(vector));
    write_local(TIMER_INITIAL, per_ms * 1000 / hz);
}

/// Sends a fixed interrupt to every processor but this one.
pub fn broadcast(vector: u8) {
    const ALL_BUT_SELF: u32 = 3 << 18;
    const LEVEL_ASSERT: u32 = 1 << 14;
    const ICR_LOW: usize = 0x300;
    const PENDING: u32 = 1 << 12;
    while read_local(ICR_LOW) & PENDING != 0 {
        core::hint::spin_loop();
    }
    write_local(ICR_LOW, ALL_BUT_SELF | LEVEL_ASSERT | u32::from(vector));
}
