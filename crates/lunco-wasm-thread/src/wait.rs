//! Where every wait of the linked module ends.

use std::cell::Cell;

thread_local! {
    /// Set by a spawned thread. The page, and the module's start before it has
    /// a thread, must not sleep.
    static MAY_SLEEP: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn allow_sleep() {
    MAY_SLEEP.set(true);
}

/// Wait for a change of the word at `address + offset`, as the instruction
/// `memory.atomic.wait32` does. `page_thread_waits` replaces every such
/// instruction of the module by a call of this function.
///
/// The page returns at once, as if it had been woken. Every waiter of the
/// standard library checks its condition again after a wake-up, because
/// a wake-up may also be spurious, so the page spins until the word changes.
///
/// # Safety
///
/// `address + offset` is an aligned word of the shared memory.
#[unsafe(no_mangle)]
unsafe extern "C" fn lunco_thread_wait32(
    address: *mut i32,
    expected: i32,
    timeout_ns: i64,
    offset: usize,
) -> i32 {
    if MAY_SLEEP.get() {
        // SAFETY: the caller passes the operands of the instruction.
        unsafe {
            std::arch::wasm32::memory_atomic_wait32(address.byte_add(offset), expected, timeout_ns)
        }
    } else {
        std::hint::spin_loop();
        0
    }
}
