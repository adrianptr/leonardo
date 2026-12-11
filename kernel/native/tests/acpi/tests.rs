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
