/// How tight memory is, by what the system itself says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warning,
    Critical,
}

/// The memory of this machine. On Linux it is that of the control group this program is in, if the
/// group may have less than the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    /// Bytes in all.
    pub total: u64,
    /// Bytes that could still be had, by an estimate, and never more than `total`. `None` when the
    /// system does not say.
    pub available: Option<u64>,
    /// `None` when the system does not say.
    pub pressure: Option<Pressure>,
}

#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    total_bytes: u64,
    available_bytes: u64,
    has_available: i32,
    pressure: i32,
}

// The native library fills all of its own struct, so it would write past the end of a smaller one here.
const _: () = assert!(std::mem::size_of::<MemoryInfo>() == 24);

unsafe extern "C" {
    fn rcn_memory(out: *mut MemoryInfo) -> i32;
}

/// How much memory there is and how tight it is, at this moment. `None` when the system does not
/// even say how much there is.
///
/// # Limits
/// On macOS `available` is a rough sum and more likely too high than too low. See `rcn_memory` in
/// `native/include/recode_native.h` for what each system measures.
pub fn memory() -> Option<Memory> {
    let mut info = MemoryInfo::default();
    // SAFETY: info is a writable struct with the layout that the C API fills.
    let status = unsafe { rcn_memory(&mut info) };
    (status == 0).then(|| Memory {
        total: info.total_bytes,
        available: (info.has_available != 0).then_some(info.available_bytes),
        pressure: match info.pressure {
            1 => Some(Pressure::Normal),
            2 => Some(Pressure::Warning),
            3 => Some(Pressure::Critical),
            _ => None,
        },
    })
}
