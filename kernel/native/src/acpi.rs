//! What the firmware tables say about the processors and interrupt controllers.
//!
//! The boot code passes the address of the ACPI root pointer. From it this
//! module reads the MADT, which lists every processor with the identity of its
//! local interrupt controller, the interrupt controllers of the board and the
//! remapped legacy interrupts. Nothing is started here, it only describes the
//! machine so that the code that starts the other cores knows what to start.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

/// One processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cpu {
    /// The identity of its local interrupt controller.
    pub apic_id: u32,
    /// The firmware allows it to run.
    pub enabled: bool,
}

/// An interrupt controller of the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApic {
    pub id: u8,
    pub address: u32,
    /// The first system interrupt it serves.
    pub gsi_base: u32,
}

/// A legacy interrupt that the board wires to another system interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Override {
    pub source: u8,
    pub gsi: u32,
    pub flags: u16,
}

/// The machine as the tables describe it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Machine {
    pub cpus: Vec<Cpu>,
    pub local_apic: u64,
    pub io_apics: Vec<IoApic>,
    pub overrides: Vec<Override>,
}

static MACHINE: AtomicUsize = AtomicUsize::new(0);

fn read<T: Copy>(address: usize) -> T {
    // SAFETY: the callers read inside tables the firmware reported, the read is unaligned safe.
    unsafe { (address as *const T).read_unaligned() }
}

fn signature(address: usize) -> [u8; 4] {
    read(address)
}

/// Reads the tables behind a root pointer. Returns None when they are not
/// there or not valid.
///
/// # Safety
///
/// `rsdp` must be the address of an ACPI root pointer and the tables it leads
/// to must be mapped and readable.
pub unsafe fn parse(rsdp: usize) -> Option<Machine> {
    if rsdp == 0 || read::<[u8; 8]>(rsdp) != *b"RSD PTR " {
        return None;
    }
    let revision: u8 = read(rsdp + 15);
    let (root, width) = if revision >= 2 && read::<u64>(rsdp + 24) != 0 {
        (read::<u64>(rsdp + 24) as usize, 8)
    } else {
        (read::<u32>(rsdp + 16) as usize, 4)
    };
    let length: u32 = read(root + 4);
    if length < 36 {
        return None;
    }
    let count = (length as usize - 36) / width;
    for i in 0..count {
        let at = root + 36 + i * width;
        let table = if width == 8 {
            read::<u64>(at) as usize
        } else {
            read::<u32>(at) as usize
        };
        if table != 0 && signature(table) == *b"APIC" {
            return parse_madt(table);
        }
    }
    None
}

fn parse_madt(table: usize) -> Option<Machine> {
    let length: u32 = read(table + 4);
    if length < 44 {
        return None;
    }
    let end = table + length as usize;
    let mut machine = Machine {
        local_apic: u64::from(read::<u32>(table + 36)),
        ..Machine::default()
    };
    let mut at = table + 44;
    while at + 2 <= end {
        let kind: u8 = read(at);
        let size = read::<u8>(at + 1) as usize;
        if size < 2 || at + size > end {
            break;
        }
        match kind {
            // A processor with an 8 bit identity.
            0 if size >= 8 => {
                let flags: u32 = read(at + 4);
                machine.cpus.push(Cpu {
                    apic_id: u32::from(read::<u8>(at + 3)),
                    enabled: flags & 1 != 0,
                });
            }
            1 if size >= 12 => machine.io_apics.push(IoApic {
                id: read(at + 2),
                address: read(at + 4),
                gsi_base: read(at + 8),
            }),
            2 if size >= 10 => machine.overrides.push(Override {
                source: read(at + 3),
                gsi: read(at + 4),
                flags: read(at + 8),
            }),
            // A new address for the local controllers.
            5 if size >= 12 => machine.local_apic = read(at + 4),
            // A processor with a 32 bit identity.
            9 if size >= 16 => {
                let flags: u32 = read(at + 8);
                machine.cpus.push(Cpu {
                    apic_id: read(at + 4),
                    enabled: flags & 1 != 0,
                });
            }
            _ => {}
        }
        at += size;
    }
    Some(machine)
}

/// Reads the tables and keeps the result for `machine`. Returns the number of
/// processors found, 0 when the tables are missing.
///
/// # Safety
///
/// Same contract as `parse`, and it must be called once.
pub unsafe fn init(rsdp: usize) -> usize {
    // SAFETY: forwarded from the caller contract.
    let Some(machine) = (unsafe { parse(rsdp) }) else {
        return 0;
    };
    let count = machine.cpus.len();
    MACHINE.store(
        alloc::boxed::Box::into_raw(alloc::boxed::Box::new(machine)) as usize,
        Ordering::Relaxed,
    );
    count
}

/// What `init` found, None when there were no tables.
pub fn machine() -> Option<&'static Machine> {
    let pointer = MACHINE.load(Ordering::Relaxed) as *const Machine;
    // SAFETY: the pointer is a leaked box that stays alive for ever.
    unsafe { pointer.as_ref() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    fn table(signature: &[u8; 4], body: &[u8]) -> std::vec::Vec<u8> {
        let mut t = vec![0u8; 36];
        t[..4].copy_from_slice(signature);
        t.extend_from_slice(body);
        let length = t.len() as u32;
        t[4..8].copy_from_slice(&length.to_le_bytes());
        t
    }

    #[test]
    fn reads_processors_and_controllers() {
        let mut madt = vec![];
        madt.extend_from_slice(&0xFEE0_0000u32.to_le_bytes());
        madt.extend_from_slice(&1u32.to_le_bytes());
        // Two processors, the second one disabled.
        madt.extend_from_slice(&[0, 8, 0, 0, 1, 0, 0, 0]);
        madt.extend_from_slice(&[0, 8, 1, 1, 0, 0, 0, 0]);
        // An interrupt controller of the board.
        madt.extend_from_slice(&[1, 12, 2, 0]);
        madt.extend_from_slice(&0xFEC0_0000u32.to_le_bytes());
        madt.extend_from_slice(&0u32.to_le_bytes());
        // The timer interrupt that the board wires to input 2.
        madt.extend_from_slice(&[2, 10, 0, 0]);
        madt.extend_from_slice(&2u32.to_le_bytes());
        madt.extend_from_slice(&0u16.to_le_bytes());
        let madt = table(b"APIC", &madt);
        let mut xsdt_body = vec![];
        xsdt_body.extend_from_slice(&(madt.as_ptr() as u64).to_le_bytes());
        let xsdt = table(b"XSDT", &xsdt_body);
        let mut rsdp = [0u8; 36];
        rsdp[..8].copy_from_slice(b"RSD PTR ");
        rsdp[15] = 2;
        rsdp[24..32].copy_from_slice(&(xsdt.as_ptr() as u64).to_le_bytes());
        // SAFETY: the buffers outlive the call and hold valid tables.
        let machine = unsafe { parse(rsdp.as_ptr() as usize) }.unwrap();
        assert_eq!(machine.local_apic, 0xFEE0_0000);
        assert_eq!(
            machine.cpus,
            [
                Cpu {
                    apic_id: 0,
                    enabled: true
                },
                Cpu {
                    apic_id: 1,
                    enabled: false
                }
            ]
        );
        assert_eq!(machine.io_apics[0].address, 0xFEC0_0000);
        assert_eq!(
            machine.overrides[0],
            Override {
                source: 0,
                gsi: 2,
                flags: 0
            }
        );
    }

    #[test]
    fn refuses_a_bad_pointer() {
        let bytes = [0u8; 64];
        // SAFETY: the buffer is readable and has no signature.
        assert!(unsafe { parse(bytes.as_ptr() as usize) }.is_none());
        // SAFETY: zero is rejected before anything is read.
        assert!(unsafe { parse(0) }.is_none());
    }
}
