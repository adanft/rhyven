//! Every capability this shell has, one directory per behaviour.
//!
//! A feature is model, policy, and pure layout for one thing a person can point at — a bar, a
//! launcher, a pairing dialog. Which process hosts it is not its business and not this
//! directory's: the resident service hosts `bar`, `notifications` and `pairing` (its D-Bus and
//! Wayland connections are their lifeline), the overlay session hosts the rest one process per
//! invocation, and both of those live under `runtime`. Before this split the resident features
//! sat at the crate root, so "what does this shell do" had two answers in two places and finding
//! the bar's code meant knowing the process model first.
//!
//! Named for the behaviour, never the technology: the pairing dialog is `pairing`, not
//! "bluetooth" — the protocol underneath is `platform`'s concern.

pub(crate) mod authentication;
pub(crate) mod bar;
pub(crate) mod notifications;
pub(crate) mod pairing;

pub(crate) mod calendar;
pub(crate) mod controlcenter;
pub(crate) mod files;
pub(crate) mod launcher;
pub(crate) mod lockscreen;
pub(crate) mod media;
pub(crate) mod powermenu;
pub(crate) mod screenshot;
pub(crate) mod settings;
pub(crate) mod themeselector;
pub(crate) mod traymenu;
pub(crate) mod wallpaper;
