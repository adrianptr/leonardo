//! What Mantis sees of the machine: text output, the clock and entropy.

use core::fmt::Write;
use core::sync::atomic::{AtomicUsize, Ordering};

/// The console that replaces the serial port for text, when there is one.
static CONSOLE: AtomicUsize = AtomicUsize::new(0);

/// Sends everything that is printed to `console` instead of the serial port.
/// A firmware console is usually mirrored to the serial port by the firmware
/// itself, so writing to both would show every line twice.
pub fn set_console(console: fn(&str)) {
    CONSOLE.store(console as usize, Ordering::Relaxed);
}

/// Goes back to the serial port, for when the firmware console is gone.
pub fn clear_console() {
    CONSOLE.store(0, Ordering::Relaxed);
}

/// Prints text on the console, or on the serial port and the screen when there is no console.
pub fn print(text: &str) {
    // A line is written whole, the other thread may print right after it.
    let _guard = crate::preempt::Guard::new();
    let console = CONSOLE.load(Ordering::Relaxed);
    if console == 0 {
        serial_print(text);
        crate::framebuffer::print(text);
    } else {
        // SAFETY: the value was stored from a `fn(&str)` by `set_console`.
        let console: fn(&str) = unsafe { core::mem::transmute(console) };
        console(text);
    }
}

/// A `core::fmt` writer for the serial port, used for panic messages.
pub struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        serial_print(text);
        Ok(())
    }
}

#[cfg(target_arch = "x86_64")]
use crate::cpu::{inb, outb};

/// Sets COM1 to 115200 baud, 8 data bits, no parity, one stop bit, with the FIFO on.
pub fn serial_init() {
    #[cfg(target_arch = "x86_64")]
    {
        outb(0x3F9, 0x00);
        outb(0x3FB, 0x80);
        outb(0x3F8, 0x01);
        outb(0x3F9, 0x00);
        outb(0x3FB, 0x03);
        outb(0x3FA, 0xC7);
        outb(0x3FC, 0x0B);
    }
}

#[cfg(target_arch = "x86_64")]
fn serial_byte(byte: u8) {
    // Wait for room in the transmitter, but not forever when no port is there.
    let mut spins = 0;
    while inb(0x3FD) & 0x20 == 0 && spins < 100_000 {
        spins += 1;
    }
    outb(0x3F8, byte);
}

/// Writes text to COM1, turning each line feed into a carriage return and a line feed.
pub fn serial_print(text: &str) {
    #[cfg(target_arch = "x86_64")]
    for byte in text.bytes() {
        if byte == b'\n' {
            serial_byte(b'\r');
        }
        serial_byte(byte);
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = text;
}

#[cfg(target_arch = "x86_64")]
fn cmos(register: u8) -> u8 {
    outb(0x70, register);
    inb(0x71)
}

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Milliseconds since the epoch, read from the real time clock.
pub fn clock_ms() -> f64 {
    #[cfg(target_arch = "x86_64")]
    {
        // Wait until the clock is not in the middle of an update.
        let mut guard = 0;
        while cmos(0x0A) & 0x80 != 0 && guard < 100_000 {
            guard += 1;
        }
        let mode = cmos(0x0B);
        let decode = |v: u8| -> i64 {
            if mode & 0x04 != 0 {
                i64::from(v)
            } else {
                i64::from((v & 0x0F) + (v >> 4) * 10)
            }
        };
        let (second, minute) = (decode(cmos(0x00)), decode(cmos(0x02)));
        let raw_hour = cmos(0x04);
        let mut hour = decode(raw_hour & 0x7F);
        if mode & 0x02 == 0 && raw_hour & 0x80 != 0 {
            hour = (hour % 12) + 12;
        }
        let (day, month) = (decode(cmos(0x07)), decode(cmos(0x08)));
        let year = 2000 + decode(cmos(0x09));
        let days = days_from_civil(year, month, day);
        ((days * 86_400 + hour * 3_600 + minute * 60 + second) * 1000) as f64
    }
    #[cfg(not(target_arch = "x86_64"))]
    0.0
}

/// A seed for `Math.random` taken from the cycle counter.
pub fn entropy() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let (low, high): (u32, u32);
        // SAFETY: reading the time stamp counter has no side effects.
        unsafe {
            core::arch::asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack));
        }
        (u64::from(high) << 32) | u64::from(low)
    }
    #[cfg(not(target_arch = "x86_64"))]
    0x9E37_79B9_7F4A_7C15
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        assert_eq!(days_from_civil(2026, 12, 11), 20798);
    }
}
