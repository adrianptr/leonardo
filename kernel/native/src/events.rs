//! A small queue that carries events from interrupt handlers to the main loop.
//!
//! Handlers only record what happened. The main loop turns the events into
//! calls to JavaScript, so scripts never run inside an interrupt.

use core::sync::atomic::{AtomicU16, AtomicUsize, Ordering};

const SLOTS: usize = 128;

/// One event, the interrupt vector and a byte of data that goes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub vector: u8,
    pub data: u8,
}

static QUEUE: [AtomicU16; SLOTS] = [const { AtomicU16::new(0) }; SLOTS];
static HEAD: AtomicUsize = AtomicUsize::new(0);
static TAIL: AtomicUsize = AtomicUsize::new(0);

/// Adds an event. Called from interrupt handlers, which are the only producer.
/// When the queue is full the event is dropped.
pub fn push(event: Event) {
    let head = HEAD.load(Ordering::Relaxed);
    let next = (head + 1) % SLOTS;
    if next == TAIL.load(Ordering::Acquire) {
        return;
    }
    QUEUE[head].store(
        u16::from(event.vector) << 8 | u16::from(event.data),
        Ordering::Relaxed,
    );
    HEAD.store(next, Ordering::Release);
}

/// Takes the oldest event. Called from the main loop, the only consumer.
pub fn pop() -> Option<Event> {
    let tail = TAIL.load(Ordering::Relaxed);
    if tail == HEAD.load(Ordering::Acquire) {
        return None;
    }
    let word = QUEUE[tail].load(Ordering::Relaxed);
    TAIL.store((tail + 1) % SLOTS, Ordering::Release);
    Some(Event {
        vector: (word >> 8) as u8,
        data: word as u8,
    })
}

pub fn is_empty() -> bool {
    TAIL.load(Ordering::Acquire) == HEAD.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_come_out_in_order_and_overflow_is_dropped() {
        assert!(is_empty());
        for i in 0..200u32 {
            push(Event {
                vector: 33,
                data: i as u8,
            });
        }
        let mut count = 0;
        while let Some(e) = pop() {
            assert_eq!(e.vector, 33);
            assert_eq!(e.data, count as u8);
            count += 1;
        }
        assert_eq!(count, SLOTS - 1);
        assert!(is_empty());
    }
}
