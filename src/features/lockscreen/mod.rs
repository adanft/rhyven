//! The screen that stands in for the desktop while the session is locked.
//!
//! The wallpaper the shell last applied, through a veil in the theme's floor, with the clock and
//! the date in one corner, the keyboard layout's name in the other, and in the middle the person
//! whose session it is: their portrait, the field their password goes in, and the line under it
//! that says what the checker said. Every output shows this at its own size.
//!
//! Model, placement and drawing only. The lock itself — the protocol that covers the outputs,
//! the checker the password goes to, the clock that ticks — is the lock session's, under
//! `runtime`, and reaches this feature only as events.

pub(crate) mod config;
pub(crate) mod layout;
pub(crate) mod model;
pub(crate) mod scene;
