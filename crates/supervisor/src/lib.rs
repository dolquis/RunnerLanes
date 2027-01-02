//! Admission and lifecycle for the one shared slot of a physical machine.
//!
//! [`state`] is a pure state machine. It names one action at a time and never
//! performs it. [`ports`] are the interfaces to GitHub, the operating system,
//! storage and time. [`service`] performs the actions in order and saves the
//! record before the next one. [`record`] stores it in a file, and [`lock`] keeps
//! a second supervisor out.
//!
//! No adapter for GitHub or an operating system is included. The GitHub client is
//! in a workspace of its own, `services/github`. Nothing here ends a process. A
//! worker or registration whose owner cannot be proved is left alone, and the
//! slot stays closed.

pub mod lock;
pub mod ports;
pub mod record;
pub mod service;
pub mod state;
