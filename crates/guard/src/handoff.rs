//! Delivery of a just-in-time runner configuration to a worker or guest.
//!
//! The configuration registers one runner for at most one job. It is the only
//! registration material a worker receives. A registration token could add more
//! runners, so this type refuses text that does not start like an encoded JSON object.
//!
//! The supervisor writes it to a launcher's standard input. The launcher sets
//! it on the runner process only. The job can still read it there, because the
//! runner and the job share an account.

use crate::secrecy::Secret;
use std::fmt;
use std::io::{self, Read, Write};
use std::process::Command;

// Windows limits one variable to 32,767 characters.
const MAX_LEN: usize = 30_000;
const VARIABLE: &str = "ACTIONS_RUNNER_INPUT_JITCONFIG";

/// The text does not look like a base64-encoded JSON object, or is too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotJitConfig;

impl fmt::Display for NotJitConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not_jit_config")
    }
}

impl std::error::Error for NotJitConfig {}

/// An encoded just-in-time configuration, as returned by GitHub.
#[derive(Debug)]
pub struct JitConfig(Secret);

impl JitConfig {
    pub fn new(encoded: &str) -> Result<Self, NotJitConfig> {
        let body = encoded.trim_end_matches('=');
        let base64 = |b: u8| b.is_ascii_alphanumeric() || b"+/".contains(&b);
        // Text that starts with `{` and a quote or white space begins like this.
        let object = body.starts_with("ew") || body.starts_with("ey");
        if encoded.len() > MAX_LEN
            || !encoded.len().is_multiple_of(4)
            || encoded.len() - body.len() > 2
            || !object
            || !body.bytes().all(base64)
        {
            return Err(NotJitConfig);
        }
        Secret::new(encoded).map(Self).map_err(|_| NotJitConfig)
    }

    /// The value to register with a redactor.
    pub fn secret(&self) -> &Secret {
        &self.0
    }

    /// Send the configuration to a launcher. Consuming both values ends the
    /// stream, which is how the launcher knows that it is complete.
    pub fn send(self, mut input: impl Write) -> io::Result<()> {
        input.write_all(self.0.expose())?;
        input.flush()
    }

    /// Read a configuration in the launcher, up to the end of the stream.
    pub fn receive(input: impl Read) -> io::Result<Self> {
        let mut text = Vec::new();
        input.take(MAX_LEN as u64 + 1).read_to_end(&mut text)?;
        std::str::from_utf8(&text)
            .ok()
            .and_then(|text| Self::new(text).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, NotJitConfig))
    }

    /// Give the configuration to the runner process. Call this after
    /// [`WorkerEnvironment::apply`](crate::environment::WorkerEnvironment::apply),
    /// which clears earlier variables.
    pub fn set_on(&self, runner: &mut Command) {
        // `new` accepts ASCII only, so the conversion cannot lose data.
        runner.env(VARIABLE, &*String::from_utf8_lossy(self.0.expose()));
    }
}
