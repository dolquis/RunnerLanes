//! Offline building blocks for the management side of a host.
//!
//! [`trust`] decides whether a request or a registration may reach the
//! management credential.
//! [`workspace`] names the directories that an admitted request may use.
//! [`environment`] and [`handoff`] control what a worker receives.
//! [`secrecy`] removes known secrets from text before it leaves the process.
//!
//! This library never opens a vault, contacts GitHub, creates a directory or
//! starts a service. The caller supplies facts and acts on the results.

pub mod environment;
pub mod handoff;
pub mod secrecy;
pub mod trust;
pub mod workspace;

/// Operating system that runs the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    Linux,
}

/// Where the worker runs on a physical host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Native,
    Guest,
}
