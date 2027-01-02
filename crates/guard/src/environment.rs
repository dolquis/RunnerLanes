//! Allowlist for the variables that reach a worker.
//!
//! Nothing is passed on unless a rule names it. Checks on names catch common
//! mistakes in the policy. They cannot recognize every path of the management
//! account, or a credential stored under a harmless name unless its value is
//! registered with the [`Redactor`].

use crate::secrecy::Redactor;
use crate::{Destination, Os};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::process::Command;

/// Where an allowed variable gets its value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source<'a> {
    /// Copy the management process's value. An absent variable stays absent.
    Inherit,
    Fixed(&'a str),
}

/// Why a rule was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    InvalidName,
    DuplicateName,
    /// The name is reserved for management or suggests a credential.
    ManagementName,
    /// The value describes the management account, so it must be fixed.
    MustBeFixed,
    /// A guest inherits nothing. Every variable needs a fixed value.
    InheritedByGuest,
    /// The value has a NUL character.
    InvalidValue,
    /// The value contains a registered secret.
    SecretValue,
    /// The parent has several variables that match the rule.
    AmbiguousParent,
}

/// A refusal that identifies the rule by position, without its name or value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvironmentError {
    pub rule: usize,
    pub problem: Problem,
}

impl fmt::Display for EnvironmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "environment rule {}: {:?}", self.rule, self.problem)
    }
}

impl std::error::Error for EnvironmentError {}

/// Validated rules for one kind of worker.
pub struct Allowlist<'a> {
    os: Os,
    rules: Vec<(&'a str, Source<'a>)>,
}

impl<'a> Allowlist<'a> {
    pub fn new(
        os: Os,
        destination: Destination,
        rules: &[(&'a str, Source<'a>)],
    ) -> Result<Self, EnvironmentError> {
        for (rule, &(name, source)) in rules.iter().enumerate() {
            let inherits = source == Source::Inherit;
            let problem = if !is_valid(name) {
                Problem::InvalidName
            } else if rules[..rule].iter().any(|(other, _)| same(os, other, name)) {
                Problem::DuplicateName
            } else if is_management(name) {
                Problem::ManagementName
            } else if inherits && destination == Destination::Guest {
                Problem::InheritedByGuest
            } else if inherits && is_account(name) {
                Problem::MustBeFixed
            } else if matches!(source, Source::Fixed(value) if value.contains('\0')) {
                Problem::InvalidValue
            } else {
                continue;
            };
            return Err(EnvironmentError { rule, problem });
        }
        Ok(Self {
            os,
            rules: rules.to_vec(),
        })
    }

    /// Select the worker's variables from the parent's. No partial result is
    /// returned if any allowed value contains a registered secret.
    pub fn build(
        &self,
        parent: impl IntoIterator<Item = (OsString, OsString)>,
        redactor: &Redactor,
    ) -> Result<WorkerEnvironment, EnvironmentError> {
        let parent: Vec<_> = parent.into_iter().collect();
        let mut variables = Vec::new();
        for (rule, &(name, source)) in self.rules.iter().enumerate() {
            let fail = |problem| Err(EnvironmentError { rule, problem });
            let value = match source {
                Source::Fixed(value) => OsString::from(value),
                Source::Inherit => {
                    let mut found = parent.iter().filter(|(key, _)| {
                        key.to_str().is_some_and(|key| same(self.os, key, name))
                    });
                    let Some((_, value)) = found.next() else {
                        continue;
                    };
                    if found.next().is_some() {
                        return fail(Problem::AmbiguousParent);
                    }
                    value.clone()
                }
            };
            if redactor.find(value.as_encoded_bytes()).is_some() {
                return fail(Problem::SecretValue);
            }
            variables.push((name.to_owned(), value));
        }
        Ok(WorkerEnvironment { variables })
    }
}

/// The complete environment of a worker.
pub struct WorkerEnvironment {
    variables: Vec<(String, OsString)>,
}

impl WorkerEnvironment {
    pub fn iter(&self) -> impl Iterator<Item = (&str, &OsStr)> {
        self.variables
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_os_str()))
    }

    /// Replace everything the command would inherit or was given earlier.
    pub fn apply(&self, command: &mut Command) {
        command.env_clear().envs(self.iter());
    }
}

/// Shows names only.
impl fmt::Debug for WorkerEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|(name, _)| name))
            .finish()
    }
}

// Common names for the management account's files, tools or identity.
const ACCOUNT_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USER",
    "LOGNAME",
    "USERNAME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "SHELL",
    "PWD",
    "OLDPWD",
];

fn is_account(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ACCOUNT_NAMES.contains(&name.as_str()) || name.starts_with("XDG_") || name.ends_with("_HOME")
}

fn is_valid(name: &str) -> bool {
    // Windows defines names such as ProgramFiles(x86).
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"_()".contains(&byte);
    name.bytes().all(allowed) && name.bytes().next().is_some_and(|b| !b.is_ascii_digit())
}

fn is_management(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["ACTIONS_", "GITHUB_", "RUNNERLANES_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || name == "SSH_AUTH_SOCK"
        || name.split('_').any(|word| {
            matches!(
                word,
                "TOKEN"
                    | "TOKENS"
                    | "SECRET"
                    | "SECRETS"
                    | "PASSWORD"
                    | "PASSWD"
                    | "CREDENTIAL"
                    | "CREDENTIALS"
                    | "KEY"
            )
        })
}

fn same(os: Os, left: &str, right: &str) -> bool {
    match os {
        Os::Windows => left.eq_ignore_ascii_case(right),
        Os::MacOs | Os::Linux => left == right,
    }
}
