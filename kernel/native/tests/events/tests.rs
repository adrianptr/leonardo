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
