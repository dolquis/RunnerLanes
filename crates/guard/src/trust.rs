//! Trust decision that precedes any use of the management credential.
//!
//! A request is admitted only if every fact is present and allowed. A missing
//! or unknown fact refuses it. The mode can only narrow the result. A refusal
//! says nothing about a hosted route, which the selector chooses.
//!
//! Everyone who can push a branch to an allowed repository is trusted. Control
//! of that repository's write access is therefore part of the boundary. Facts
//! must come from GitHub, not from a checkout or from the workflow under test.

use crate::secrecy::Secret;
use crate::workspace::is_label;
use std::collections::BTreeSet;
use std::fmt;

/// A repository that may use local machines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedRepository {
    /// GitHub's numeric ID. Names can be transferred or reused.
    pub id: u64,
    /// Work and caches are never shared between trust domains.
    pub trust_domain: String,
}

/// Validated management policy. Keep its source outside pull request control.
#[derive(Debug)]
pub struct Policy {
    api_origin: String,
    repositories: Vec<AllowedRepository>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyError {
    /// The origin is not `https://` followed by a lowercase host name.
    InvalidOrigin,
    /// The repository ID is zero, which GitHub never assigns.
    InvalidRepository,
    InvalidTrustDomain,
    DuplicateRepository,
}

impl Policy {
    pub fn new(
        api_origin: &str,
        repositories: Vec<AllowedRepository>,
    ) -> Result<Self, PolicyError> {
        if !is_origin(api_origin) {
            return Err(PolicyError::InvalidOrigin);
        }
        let mut ids = BTreeSet::new();
        for repository in &repositories {
            if repository.id == 0 {
                return Err(PolicyError::InvalidRepository);
            }
            if !is_label(&repository.trust_domain) {
                return Err(PolicyError::InvalidTrustDomain);
            }
            if !ids.insert(repository.id) {
                return Err(PolicyError::DuplicateRepository);
            }
        }
        Ok(Self {
            api_origin: api_origin.to_owned(),
            repositories,
        })
    }
}

/// Facts about one request, as GitHub spells them. `None` means unknown.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// `auto`, `local_only` or `hosted_only`.
    pub mode: &'a str,
    /// Origin of the API that the caller intends to contact.
    pub api_origin: &'a str,
    pub event: &'a str,
    pub repository: Option<u64>,
    pub visibility: Option<&'a str>,
    /// Repository that holds the revision to run. Equal to `repository` unless
    /// the revision comes from a fork.
    pub head_repository: Option<u64>,
    /// Account type of the pull request's author. Required for pull requests.
    pub author: Option<&'a str>,
    /// Account type of whoever caused the first attempt.
    pub actor: Option<&'a str>,
    /// Account type of whoever started this attempt, such as by a rerun.
    pub triggering_actor: Option<&'a str>,
}

/// Why a request may not use the management credential or a local machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    UnknownMode,
    HostedOnly,
    EndpointNotAllowed,
    EventNotAllowed,
    RepositoryNotAllowed,
    NotPrivate,
    ForeignHead,
    Automation,
    UnknownActor,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownMode => "unknown_mode",
            Self::HostedOnly => "hosted_only",
            Self::EndpointNotAllowed => "endpoint_not_allowed",
            Self::EventNotAllowed => "event_not_allowed",
            Self::RepositoryNotAllowed => "repository_not_allowed",
            Self::NotPrivate => "not_private",
            Self::ForeignHead => "foreign_head",
            Self::Automation => "automation",
            Self::UnknownActor => "unknown_actor",
        })
    }
}

impl std::error::Error for Refusal {}

/// Proof that [`evaluate`] accepted a request. It cannot be built elsewhere.
#[derive(Debug)]
pub struct Admitted<'a> {
    policy: &'a Policy,
    repository: &'a AllowedRepository,
}

impl Admitted<'_> {
    pub fn repository(&self) -> u64 {
        self.repository.id
    }

    pub fn trust_domain(&self) -> &str {
        &self.repository.trust_domain
    }

    pub fn api_origin(&self) -> &str {
        &self.policy.api_origin
    }
}

/// Decide whether a request may continue on the management side.
pub fn evaluate<'a>(policy: &'a Policy, request: &Request<'_>) -> Result<Admitted<'a>, Refusal> {
    match request.mode {
        "auto" | "local_only" => {}
        "hosted_only" => return Err(Refusal::HostedOnly),
        _ => return Err(Refusal::UnknownMode),
    }
    if request.api_origin != policy.api_origin {
        return Err(Refusal::EndpointNotAllowed);
    }
    let pull_request = request.event == "pull_request";
    if !pull_request && !matches!(request.event, "push" | "workflow_dispatch") {
        return Err(Refusal::EventNotAllowed);
    }
    let repository = policy
        .repositories
        .iter()
        .find(|allowed| Some(allowed.id) == request.repository)
        .ok_or(Refusal::RepositoryNotAllowed)?;
    if request.visibility != Some("private") {
        return Err(Refusal::NotPrivate);
    }
    if request.head_repository != Some(repository.id) {
        return Err(Refusal::ForeignHead);
    }
    // A person can rerun a bot's pull request, and a bot can push to a
    // person's. Check every account that is involved.
    let accounts = [request.author, request.actor, request.triggering_actor];
    if accounts.contains(&Some("Bot")) {
        return Err(Refusal::Automation);
    }
    let first = if pull_request || request.author.is_some() {
        0
    } else {
        1
    };
    if accounts[first..].iter().any(|kind| *kind != Some("User")) {
        return Err(Refusal::UnknownActor);
    }
    Ok(Admitted { policy, repository })
}

/// Storage for the management credential.
///
/// Reading needs an [`Admitted`] value, so it cannot happen before some request
/// for the repository was accepted. The value is not tied to one request. Call
/// [`open_credential`] for each request and do not keep the result for another.
pub trait Vault {
    type Error;

    fn read(&self, admitted: &Admitted<'_>) -> Result<Secret, Self::Error>;
}

/// Why no credential was returned.
#[derive(Debug, PartialEq, Eq)]
pub enum AccessError<E> {
    Refused(Refusal),
    Vault(E),
}

/// Evaluate a request and read the credential only if it is admitted.
pub fn open_credential<'a, V: Vault>(
    policy: &'a Policy,
    request: &Request<'_>,
    vault: &V,
) -> Result<(Admitted<'a>, Secret), AccessError<V::Error>> {
    let admitted = evaluate(policy, request).map_err(AccessError::Refused)?;
    let secret = vault.read(&admitted).map_err(AccessError::Vault)?;
    Ok((admitted, secret))
}

// Requests are compared with this exact text. User information, ports, paths
// and alternative spellings never match, so no URL parser is needed.
fn is_origin(text: &str) -> bool {
    text.strip_prefix("https://").is_some_and(|host| {
        host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
    })
}
