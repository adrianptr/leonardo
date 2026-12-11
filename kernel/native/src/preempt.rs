//! Sections of kernel code that must not be switched away from.
//!
//! A process thread can be interrupted by the timer at any instruction, so
//! code that changes state shared with the kernel thread (the allocator, the
//! process table, the console) holds a guard. While a guard is alive the timer
//! only notes that a switch is due, and the switch happens when the last guard
//! goes away.
//!
//! On targets without threads, and in the host tests, a guard does nothing.

/// Keeps the current thread from being switched away while it is alive.
pub struct Guard {
    _private: (),
}

impl Guard {
    #[inline]
    pub fn new() -> Guard {
        #[cfg(all(target_arch = "x86_64", not(test)))]
        crate::thread::enter();
        Guard { _private: () }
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
        crate::thread::leave();
    }
}
