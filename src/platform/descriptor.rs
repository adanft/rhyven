//! The two flags every descriptor this shell opens is created with.
//!
//! `eventfd`, `timerfd_create`, `inotify_init1` and `socket` each document these under their own
//! prefix — `EFD_`, `TFD_`, `IN_`, `SOCK_` — and each of the five modules using them had written
//! the octal out again. They are not four facts. Linux defines all four pairs as the same `open(2)`
//! flags, so what the four prefixes name is one kernel behaviour wearing four labels.
//!
//! Written by hand five times, in octal, nothing would have caught a digit. Here they are one
//! pair, and a test holds them against the values the man pages give in decimal — which is the
//! form a typo in the octal cannot survive.

use std::ffi::c_int;

/// `O_CLOEXEC`, spelled `EFD_CLOEXEC`, `TFD_CLOEXEC`, `IN_CLOEXEC` and `SOCK_CLOEXEC` by the four
/// calls that take it. The descriptor does not survive an `exec`, so a process this shell spawns cannot inherit
/// one it has no business holding.
pub(super) const CLOEXEC: c_int = 0o2000000;

/// `O_NONBLOCK`, spelled `EFD_NONBLOCK`, `TFD_NONBLOCK`, `IN_NONBLOCK` and `SOCK_NONBLOCK` by the
/// same four.
/// Reading an empty descriptor returns rather than parking the loop on an answer that is not
/// coming.
pub(super) const NONBLOCK: c_int = 0o4000;

#[cfg(test)]
mod tests {
    use super::*;

    /// Held against the decimal the man pages give, because octal is the form a typo survives.
    ///
    /// A wrong digit in `0o2000000` is still a plausible-looking constant and would leave every
    /// descriptor this shell opens inheritable across an exec, or every read blocking the loop —
    /// neither of which fails loudly, and both of which are the kind of thing found much later.
    #[test]
    fn the_flags_are_the_ones_the_kernel_documents() {
        assert_eq!(CLOEXEC, 524_288, "O_CLOEXEC");
        assert_eq!(NONBLOCK, 2_048, "O_NONBLOCK");
        assert_eq!(CLOEXEC & NONBLOCK, 0, "they are separate bits");
    }
}
