extern crate std;
use super::*;

#[test]
fn heap_cells_stay_small() {
    let cell = core::mem::size_of::<Cell>();
    let object = core::mem::size_of::<Object>();
    std::println!("size_of Cell = {cell}, Object = {object}");
    assert!(cell <= 96, "Cell grew to {cell} bytes");
}
