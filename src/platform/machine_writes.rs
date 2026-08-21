//! What the test build does instead of changing the machine.
//!
//! The reducers a unit test exercises are the same ones the desktop runs, and several of them end
//! in a command — `pactl`, `brightnessctl`, `nmcli`. Run for real, a test that drags a volume
//! slider to 100 drags the developer's actual volume to 100. So under `cfg(test)` every mutating
//! command records itself here as the line it would have run, and a test that cares can read back
//! exactly what went out.
//!
//! Only writes land here. The listings stay real everywhere, because the live probes exist
//! precisely to run them against whatever machine the tests are on — reading a machine changes
//! nothing about it.

use std::cell::RefCell;

thread_local! {
    static WRITTEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Records one command that would have changed the machine.
pub(crate) fn record(line: String) {
    WRITTEN.with(|written| written.borrow_mut().push(line));
}

/// Everything recorded on this thread, leaving the log empty.
///
/// Per thread is per test: the harness runs each `#[test]` on its own thread, so one test's
/// writes never show up in another's reading.
pub(crate) fn taken() -> Vec<String> {
    WRITTEN.with(RefCell::take)
}
