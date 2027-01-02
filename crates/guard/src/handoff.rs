//! Delivery of a just-in-time runner configuration to a worker or guest.
//!
//! The configuration registers one runner for at most one job. It is the only
//! registration material a worker receives. A registration token could add more
//! runners, so this type refuses text that does not start like an encoded JSON object.
//!
//! The supervisor writes it to a launcher's standard input. The launcher starts
//! the runner process with it and keeps no copy in its own environment. The job
//! can still read it there, because the runner and the job share an account.

use crate::secrecy::Secret;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Child, Command};

// Windows limits one variable to 32,767 characters.
const MAX_LEN: usize = 30_000;
const VARIABLE: &str = "ACTIONS_RUNNER_INPUT_JITCONFIG";
const HOOK_VARIABLE: &str = "ACTIONS_RUNNER_HOOK_JOB_STARTED";

/// The text does not look like a base64-encoded JSON object, or is too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotJitConfig;

impl fmt::Display for NotJitConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not_jit_config")
    }
}

impl std::error::Error for NotJitConfig {}

/// The script that checks an assigned job before its steps run.
///
/// The runner fails the job if the script ends with an error. A `.env` file in
/// the runner's directory overrides the variable that names the script, and a
/// writable script or PowerShell profile can change what it does. The caller
/// has to keep all of them out of the worker account's reach.
#[derive(Clone, PartialEq, Eq)]
pub struct JobHook(PathBuf);

impl fmt::Debug for JobHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The path is a private detail of the machine.
        f.write_str("JobHook(..)")
    }
}

/// The path is relative, contains `..`, is not a `.sh` or `.ps1` file, or does not
/// start with a drive letter on Windows. A letter can also stand for a network
/// drive, which this check does not find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidHook;

impl fmt::Display for InvalidHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid_hook")
    }
}

impl std::error::Error for InvalidHook {}

impl JobHook {
    pub fn new(script: &Path) -> Result<Self, InvalidHook> {
        let supported = script
            .extension()
            .is_some_and(|extension| extension == "sh" || extension == "ps1");
        // `Prefix` occurs only on Windows. Only a drive letter is accepted.
        let direct = script.components().all(|part| match part {
            Component::Prefix(prefix) => matches!(prefix.kind(), Prefix::Disk(_)),
            Component::ParentDir => false,
            _ => true,
        });
        if !script.is_absolute() || !direct || !supported {
            return Err(InvalidHook);
        }
        Ok(Self(script.to_owned()))
    }
}

/// An encoded just-in-time configuration, as returned by GitHub.
#[derive(Debug)]
pub struct JitConfig(Secret);

impl JitConfig {
    pub fn new(encoded: &str) -> Result<Self, NotJitConfig> {
        let body = encoded.trim_end_matches('=');
        let base64 = |b: u8| b.is_ascii_alphanumeric() || b"+/".contains(&b);
        // `{` followed by a space or quote, or by a tab, line feed or return.
        let object = matches!(
            body.as_bytes(),
            [b'e', b'y', b'A'..=b'D' | b'I'..=b'L', ..]
                | [b'e', b'w', b'k'..=b'r' | b'0'..=b'3', ..]
        );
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

    /// The value to register with a redactor. A redactor does not find the
    /// decoded content, which includes the runner's own credentials.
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

    /// Start the runner process with the configuration in its environment.
    /// Call [`WorkerEnvironment::apply`](crate::environment::WorkerEnvironment::apply)
    /// on the command first, because it clears earlier variables.
    ///
    /// Nothing checks the job here. If the runner was registered before its job
    /// was known, a job from a bot or a fork could run. Use
    /// [`start_with_hook`](Self::start_with_hook) for such a runner.
    ///
    /// The command is consumed. On Unix its `Debug` output shows variables with
    /// their values, so it must not remain after the configuration is set.
    pub fn start(self, mut runner: Command) -> io::Result<Child> {
        // `new` accepts ASCII only, so the conversion cannot lose data.
        runner.env(VARIABLE, &*String::from_utf8_lossy(self.0.expose()));
        runner.spawn()
    }

    /// Like [`start`](Self::start), with a check of the assigned job. An
    /// [`Allowlist`](crate::environment::Allowlist) refuses the hook's variable,
    /// so this is the only way to set it.
    pub fn start_with_hook(self, mut runner: Command, hook: &JobHook) -> io::Result<Child> {
        runner.env(HOOK_VARIABLE, &hook.0);
        self.start(runner)
    }
}
