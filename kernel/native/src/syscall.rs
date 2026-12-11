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
/// The number of messages waiting for the process.
pub const MAIL_COUNT: u64 = 3;
/// Describes the oldest message, with the sender in the high half and the
/// length of the text in the low half, or all ones when there is none.
pub const MAIL_PEEK: u64 = 4;
/// Takes the oldest message. Arguments are the address and the length of a
/// buffer for the text, which must be as long as `MAIL_PEEK` said.
pub const MAIL_TAKE: u64 = 5;
/// With 0 asks for the end of the process, with 1 returns whether it was
/// asked for and clears the request.
pub const EXIT: u64 = 6;
/// Hands in what a turn found out. The argument is the address of a `Wire`.
pub const REPORT: u64 = 7;
/// Describes the script of the next turn, by its length plus one, 0 for none.
pub const SOURCE_LENGTH: u64 = 8;
/// Takes the script. Arguments are the address and the length of a buffer.
pub const SOURCE_TAKE: u64 = 9;
/// The wall clock in milliseconds, as the bits of a float.
pub const CLOCK: u64 = 10;
/// The time since the kernel started in milliseconds, as the bits of a float.
pub const MONOTONIC: u64 = 11;
/// Gives the process more heap. The argument is the number of bytes, a
/// multiple of the page size. Returns where the new memory starts, or 0.
pub const GROW: u64 = 12;
/// Writes the memory limit and the name of the process to a buffer. The
/// argument is the address of an `Info`.
pub const INFO: u64 = 13;

/// Gives the processor back to the kernel until the process is called for its
/// next turn. Handled by the thread code, as it switches threads.
pub const PARK: u64 = 14;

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
