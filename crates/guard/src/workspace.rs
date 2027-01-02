//! Names for work areas and caches that keep unrelated jobs apart.
//!
//! The result is a relative path. The caller joins it to a root owned by the
//! right account, sets permissions and refuses links. Distinct keys always
//! produce distinct paths, including on file systems that ignore case, because
//! unusual labels are refused instead of being rewritten.

use crate::trust::{Admitted, Eligible};
use crate::{Destination, Os};
use std::fmt;
use std::path::PathBuf;

const MAX_LABEL: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

/// The place that runs the job. Labels come from the host's own configuration.
#[derive(Debug, Clone, Copy)]
pub struct Placement<'a> {
    /// The physical capacity unit, shared by native and guest workers.
    pub slot: &'a str,
    pub destination: Destination,
    pub os: Os,
    pub arch: Arch,
    /// Exact toolchain version, such as a compiler release and target.
    pub toolchain: &'a str,
}

/// Relative directories for one worker.
#[derive(Debug, PartialEq, Eq)]
pub struct Areas {
    /// Shared by later jobs only if every part of the key is equal.
    pub cache: PathBuf,
    /// Used by one worker. The caller must create it and fail if it already
    /// exists.
    pub work: PathBuf,
}

/// A label that is empty, too long or unsafe as a directory name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidLabel {
    Slot,
    Toolchain,
}

impl fmt::Display for InvalidLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Slot => "invalid_slot",
            Self::Toolchain => "invalid_toolchain",
        })
    }
}

impl std::error::Error for InvalidLabel {}

/// Choose the directories for an admitted request. The repository and trust
/// domain come from the policy, never from the request.
///
/// The caller picks `work_number` and never reuses it on the host. It is not
/// GitHub's runner ID. GitHub assigns that ID in the same call that takes the
/// work directory, so the directory must be chosen first.
pub fn areas(
    admitted: &Admitted<'_>,
    placement: &Placement<'_>,
    work_number: u64,
) -> Result<Areas, InvalidLabel> {
    let (repository, trust_domain) = (admitted.repository(), admitted.trust_domain());
    paths(repository, trust_domain, placement, work_number)
}

/// Choose the directories for a runner that is registered before its job is
/// known. The result equals that of [`areas`] for a request from the same
/// repository.
pub fn registration_areas(
    eligible: &Eligible<'_>,
    placement: &Placement<'_>,
    work_number: u64,
) -> Result<Areas, InvalidLabel> {
    let (repository, trust_domain) = (eligible.repository(), eligible.trust_domain());
    paths(repository, trust_domain, placement, work_number)
}

fn paths(
    repository: u64,
    trust_domain: &str,
    placement: &Placement<'_>,
    work_number: u64,
) -> Result<Areas, InvalidLabel> {
    if !is_label(placement.slot) {
        return Err(InvalidLabel::Slot);
    }
    if !is_label(placement.toolchain) {
        return Err(InvalidLabel::Toolchain);
    }
    let destination = match placement.destination {
        Destination::Native => "native",
        Destination::Guest => "guest",
    };
    let os = match placement.os {
        Os::Windows => "windows",
        Os::MacOs => "macos",
        Os::Linux => "linux",
    };
    let arch = match placement.arch {
        Arch::X64 => "x64",
        Arch::Arm64 => "arm64",
    };
    let repository = repository.to_string();
    let key: PathBuf = [
        "v1",
        &repository,
        trust_domain,
        placement.slot,
        destination,
        os,
        arch,
        placement.toolchain,
    ]
    .iter()
    .collect();
    Ok(Areas {
        cache: PathBuf::from("cache").join(&key),
        work: PathBuf::from("work")
            .join(&key)
            .join(work_number.to_string()),
    })
}

/// Accept lowercase names that mean the same directory on every platform. A
/// slot name has to pass this before it is saved anywhere.
pub fn is_label(text: &str) -> bool {
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b);
    let stem = text.split('.').next().unwrap_or_default();
    let device = matches!(stem, "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    (1..=MAX_LABEL).contains(&text.len())
        && text.bytes().all(allowed)
        && !text.starts_with('.')
        && !text.ends_with('.')
        && !device
}
