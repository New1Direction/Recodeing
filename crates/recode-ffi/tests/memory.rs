//! How much memory there is, and how tight it is.
#![cfg(unix)]

use recode_ffi::memory;

#[test]
fn this_machine_says_how_much_memory_it_has() {
    let memory = memory().unwrap();
    assert!(memory.total > 0);
    let available = memory.available.unwrap();
    assert!(available > 0 && available <= memory.total, "{memory:?}");
    assert!(memory.pressure.is_some());
}
