//! The kernel lock.
//!
//! Shared kernel state (the allocators, the process table, the console, page
//! tables) is protected by one lock that a processor takes with a `Guard`.
//! While a guard is alive interrupts stay off on that processor, so the timer
//! cannot switch to another thread that would want the same lock, and no
//! other processor gets in. A processor may take it again while it holds it.
//!
//! A processor that waits for the lock keeps its interrupts on, so it still
//! answers the requests of the others, for example to flush its cached
//! translations, which the holder of the lock may be waiting for.
//!
//! On targets without threads, and in the host tests, a guard does nothing.

/// Holds the kernel lock while it is alive.
pub struct Guard {
    #[cfg(all(target_arch = "x86_64", not(test)))]
    held: bool,
    #[cfg(all(target_arch = "x86_64", not(test)))]
    interrupts: bool,
}

#[cfg(all(target_arch = "x86_64", not(test)))]
mod lock {
    use crate::percpu;
    use core::arch::asm;
    use core::sync::atomic::{AtomicBool, Ordering};

    static LOCKED: AtomicBool = AtomicBool::new(false);

    fn flags() -> u64 {
        let flags: u64;
        // SAFETY: reading the flags has no side effects.
        unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
        flags
    }

    /// Takes the lock with interrupts off. Returns whether they were on.
    pub fn acquire() -> bool {
        loop {
            let on = flags() & (1 << 9) != 0;
            // SAFETY: masking interrupts is always allowed.
            unsafe { asm!("cli", options(nomem, nostack)) };
            let core = percpu::core();
            let depth = core.lock_depth.load(Ordering::Relaxed);
            if depth > 0 {
                core.lock_depth.store(depth + 1, Ordering::Relaxed);
                return on;
            }
            if LOCKED
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                core.lock_depth.store(1, Ordering::Relaxed);
                return on;
            }
            if on {
                // SAFETY: the interrupts were on when we came.
                unsafe { asm!("sti", options(nomem, nostack)) };
            }
            core::hint::spin_loop();
        }
    }

    pub fn release(interrupts: bool) {
        let core = percpu::core();
        let depth = core.lock_depth.load(Ordering::Relaxed) - 1;
        core.lock_depth.store(depth, Ordering::Relaxed);
        if depth == 0 {
            LOCKED.store(false, Ordering::Release);
        }
        if interrupts {
            // SAFETY: the interrupts were on when the guard was made.
            unsafe { asm!("sti", options(nomem, nostack)) };
        }
    }
}

impl Guard {
    #[inline]
    pub fn new() -> Guard {
        #[cfg(all(target_arch = "x86_64", not(test)))]
        {
            if !crate::percpu::ready() {
                return Guard {
                    held: false,
                    interrupts: false,
                };
            }
            Guard {
                held: true,
                interrupts: lock::acquire(),
            }
        }
        #[cfg(not(all(target_arch = "x86_64", not(test))))]
        Guard {}
    }
}

impl Default for Guard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Guard {
    #[inline]
    fn drop(&mut self) {
        #[cfg(all(target_arch = "x86_64", not(test)))]
        if self.held {
            lock::release(self.interrupts);
        }
    }
}
