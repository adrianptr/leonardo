use super::*;

#[test]
fn regions_limit_access() {
    let mut r = Regions::new();
    assert!(r.add(0x1000, 0x2000, true));
    assert!(r.contains(0x1000, 4));
    assert!(r.contains(0x2ffc, 4));
    assert!(!r.contains(0x2ffd, 4));
    assert!(!r.contains(0xfff, 2));
    assert!(!r.contains(usize::MAX, 2));
}

#[test]
fn dma_regions_can_be_removed() {
    let mut r = Regions::new();
    assert!(r.add(0x1000, 0x1000, true));
    assert!(r.add(0x9000, 0x1000, false));
    assert_eq!(r.remove_dma(0x9000), None);
    assert_eq!(r.remove_dma(0x1000), Some(0x1000));
    assert!(!r.contains(0x1000, 1));
}

#[test]
fn table_fills_up() {
    let mut r = Regions::new();
    for i in 0..SLOTS {
        assert!(r.add(i * 0x1000, 0x1000, true));
    }
    assert!(!r.add(0x100000, 0x1000, true));
}
