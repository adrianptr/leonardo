//! Minimal UEFI boot application for Leonardo.
//!
//! It prints a banner on the firmware console and on the first serial port,
//! then halts. It has no dependencies on purpose.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;

const BANNER: &str = "Leonardo 0.0.0 - Beyond Imagination\r\nBoot via UEFI OK\r\n";

pub type Handle = *mut c_void;

#[repr(C)]
pub struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
pub struct SimpleTextOutput {
    reset: usize,
    output_string: extern "efiapi" fn(this: *mut SimpleTextOutput, string: *const u16) -> usize,
}

#[repr(C)]
pub struct SystemTable {
    header: TableHeader,
    firmware_vendor: *const u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    con_in: *mut c_void,
    console_out_handle: Handle,
    con_out: *mut SimpleTextOutput,
}

/// Writes one byte to the COM1 serial port.
fn serial_write(byte: u8) {
    // SAFETY: port 0x3F8 is the standard COM1 data register on x86_64.
    unsafe {
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") byte, options(nomem, nostack));
    }
}

fn serial_print(text: &str) {
    for byte in text.bytes() {
        serial_write(byte);
    }
}

/// Prints text on the firmware console, converting ASCII to UCS-2 in chunks.
fn console_print(table: &SystemTable, text: &str) {
    let mut buffer = [0u16; 64];
    let mut len = 0;
    for byte in text.bytes() {
        buffer[len] = byte as u16;
        len += 1;
        if len == buffer.len() - 1 {
            flush(table, &mut buffer, len);
            len = 0;
        }
    }
    flush(table, &mut buffer, len);
}

fn flush(table: &SystemTable, buffer: &mut [u16; 64], len: usize) {
    if len == 0 {
        return;
    }
    buffer[len] = 0;
    // SAFETY: con_out is provided by the firmware and the buffer is NUL terminated.
    unsafe {
        let out = table.con_out;
        ((*out).output_string)(out, buffer.as_ptr());
    }
}

#[no_mangle]
/// # Safety
///
/// Must be called only by the UEFI firmware with a valid system table pointer.
pub unsafe extern "efiapi" fn efi_main(_image: Handle, table: *mut SystemTable) -> usize {
    // SAFETY: guaranteed by the caller contract above.
    let table = unsafe { &*table };
    console_print(table, BANNER);
    serial_print(BANNER);
    loop {
        // SAFETY: halting the CPU is always safe here.
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    serial_print("panic\r\n");
    loop {}
}
