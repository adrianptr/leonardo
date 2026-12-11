//! System calls.
//!
//! Process code runs in ring 3 and reaches the kernel only through `int 0x80`.
//! The number goes in rax and up to three arguments in rdi, rsi and rdx. The
//! result comes back in rax. The kernel side lives in `process.rs`, next to
//! the table it works on.
//!
//! For now a process shares its memory with the kernel, so pointers in the
//! arguments are used as they are. When processes get address spaces of their
//! own, the kernel side will copy data in and out and check every pointer.

use core::arch::asm;

/// The interrupt vector of the system call.
pub const VECTOR: usize = 0x80;

/// Writes text to the console, prefixed with the process. Arguments are the
/// address and the length of the text.
pub const PRINT: u64 = 1;
/// Puts a message in a mailbox. Arguments are the target, the address and the
/// length of the text. Returns 0, or 1 when there is no such process, 2 when
/// it ended and 3 when its mailbox is full.
pub const SEND: u64 = 2;
/// The number of messages waiting for the process in the first argument.
pub const MAIL_COUNT: u64 = 3;
/// Takes the oldest message of the process in the first argument. Returns a
/// boxed pair of the sender and the text, or 0 when there is none.
pub const MAIL_TAKE: u64 = 4;
/// Asks for the end of the process in the first argument.
pub const EXIT: u64 = 5;
/// Hands in what a turn found out. Arguments are the process and a boxed
/// result.
pub const REPORT: u64 = 6;
/// Returns the machine of the process in the first argument, which its thread
/// runs, or 0 when it is gone.
pub const BEGIN: u64 = 7;
/// Takes the script that the next turn runs, as a boxed option of text.
pub const SOURCE: u64 = 8;
/// The wall clock in milliseconds, as the bits of a float.
pub const CLOCK: u64 = 9;

/// Makes a system call.
#[inline]
pub fn call(number: u64, a: u64, b: u64, c: u64) -> u64 {
    let result: u64;
    // SAFETY: the entry code of the kernel saves every register and gives the
    // result back in rax, memory may change meanwhile.
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            options(nostack),
        );
    }
    result
}

/// The kernel side, called with the registers of the caller.
pub(crate) fn dispatch(number: u64, a: u64, b: u64, c: u64) -> u64 {
    #[cfg(not(test))]
    return crate::process::syscall(number, a, b, c);
    #[cfg(test)]
    {
        let _ = (number, a, b, c);
        u64::MAX
    }
}
