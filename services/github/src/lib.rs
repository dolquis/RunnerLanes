//! GitHub's runner registrations over HTTPS.
//!
//! [`GitHub`] implements the supervisor's [`Registrar`]. It sends every request
//! to one origin, without a proxy, a redirect or a second try, and with a limit
//! for time and size. Its answers hold no text from an error. The credential is
//! borrowed from the vault for each operation, and no part of this library can
//! print it or the name of a repository.

mod http;
#[cfg(test)]
mod tests;

use http::{Api, Call, Cause, Problem};
use reqwest::{Method, Url};
use runnerlanes_guard::handoff::JitConfig;
use runnerlanes_guard::secrecy::Secret;
use runnerlanes_guard::trust::{Eligible, Listed, RegistrationVault};
use runnerlanes_supervisor::ports::{
    LabelError, RegisterError, Registrar, Removal, Repository, Runner, Unavailable,
};
use runnerlanes_supervisor::state::Work;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// Time for one request.
const REQUEST: Duration = Duration::from_secs(30);
const LISTING: Duration = Duration::from_secs(120);
const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 100;
const MAX_PAGE: usize = 4 << 20;
const MAX_ANSWER: usize = 1 << 20;
/// A repository has only the default group.
const RUNNER_GROUP: u64 = 1;

/// The owner and the name of a repository, as they appear in a URL.
///
/// There is no `Debug` output, because the name of a private repository is not
/// for a log.
pub struct RepositoryName(String);

impl RepositoryName {
    /// Accept `owner/name` with the characters that GitHub allows in names.
    pub fn new(text: &str) -> Option<Self> {
        let (owner, name) = text.split_once('/')?;
        let valid = is_segment(owner, 39) && !owner.contains('.') && is_segment(name, 100);
        valid.then(|| Self(text.to_owned()))
    }
}

/// Whether the text is one part of a path that no URL rule changes.
fn is_segment(text: &str, longest: usize) -> bool {
    (1..=longest).contains(&text.len())
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupError {
    /// The origin is not `https://` followed by a host name.
    Origin,
    /// The TLS library of the system is not usable.
    Client,
}

/// Runner registrations at one GitHub API.
///
/// A request names a repository by its owner and name, but the supervisor knows
/// its ID. A repository that got the name later must not stand in for it. The
/// name is therefore read again before a listing and before a removal, and a
/// different ID ends the operation. A rename right after that is not noticed.
pub struct GitHub<V> {
    api: Api,
    origin: String,
    names: BTreeMap<u64, RepositoryName>,
    vault: V,
    /// Time for a whole listing.
    listing: Duration,
}

impl<V: RegistrationVault> GitHub<V> {
    /// `origin` has to be the text from the policy. A repository ID without a
    /// name is not available.
    pub fn new(
        origin: &str,
        names: BTreeMap<u64, RepositoryName>,
        vault: V,
    ) -> Result<Self, SetupError> {
        let url = Url::parse(origin).map_err(|_| SetupError::Origin)?;
        if url.scheme() != "https" || url.origin().ascii_serialization() != origin {
            return Err(SetupError::Origin);
        }
        Ok(Self {
            api: Api::new(origin).ok_or(SetupError::Client)?,
            origin: origin.to_owned(),
            names,
            vault,
            listing: LISTING,
        })
    }

    /// Get ready for requests about one repository.
    fn target(&self, listed: &Listed<'_>) -> Result<Target<'_>, Problem> {
        let name = self.names.get(&listed.repository());
        let name = name.filter(|_| listed.api_origin() == self.origin);
        let name = name.ok_or(Cause::NotSent)?;
        let credential = self.vault.read_for_registration(listed);
        Ok(Target {
            api: &self.api,
            path: format!("/repos/{}", name.0),
            id: listed.repository(),
            credential: credential.map_err(|_| Cause::NotSent)?,
        })
    }
}

struct Target<'a> {
    api: &'a Api,
    path: String,
    id: u64,
    credential: Secret,
}

impl Target<'_> {
    fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        (expected, limit): (u16, usize),
        time: Duration,
    ) -> Result<Vec<u8>, Problem> {
        self.api.send(Call {
            method,
            path: format!("{}{path}", self.path),
            body,
            expected,
            limit,
            time,
            credential: &self.credential,
        })
    }

    fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        limit: usize,
        time: Duration,
    ) -> Result<T, Problem> {
        let body = self.send(Method::GET, path, None, (200, limit), time)?;
        serde_json::from_slice(&body).map_err(|_| Cause::Unknown.into())
    }

    /// The same target, if its name still belongs to the ID. An answer to a later
    /// request, such as "not found", says something about the runner only then.
    fn confirmed(self) -> Result<Self, Problem> {
        let answer: RepositoryAnswer = self.get("", MAX_ANSWER, REQUEST)?;
        if answer.id != Some(self.id) {
            return Err(Cause::Unknown.into());
        }
        Ok(self)
    }
}

#[derive(Deserialize)]
struct RepositoryAnswer {
    id: Option<u64>,
    private: Option<bool>,
    visibility: Option<String>,
}

#[derive(Deserialize)]
struct RunnerAnswer {
    id: u64,
    name: String,
    status: Status,
    busy: bool,
}

/// Any other word is not understood, and the whole answer is not used.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Online,
    Offline,
}

#[derive(Deserialize)]
struct PageAnswer {
    total_count: usize,
    runners: Vec<RunnerAnswer>,
}

#[derive(Deserialize)]
struct RegistrationAnswer {
    runner: Registered,
    encoded_jit_config: String,
}

#[derive(Deserialize)]
struct Registered {
    id: u64,
    name: String,
}

impl From<RunnerAnswer> for Runner {
    fn from(answer: RunnerAnswer) -> Self {
        Self {
            id: answer.id,
            name: answer.name,
            online: matches!(answer.status, Status::Online),
            busy: answer.busy,
        }
    }
}

fn unavailable(problem: Problem) -> Unavailable {
    Unavailable {
        retry_after: problem.retry_after,
    }
}

fn label_error(problem: Problem) -> LabelError {
    match problem.settled() {
        Some(404 | 422) => LabelError::Refused,
        _ => LabelError::Unavailable(unavailable(problem)),
    }
}

/// GitHub's answers to a refused registration are not documented in detail. Each
/// of these statuses says that it created nothing. After any of them, the
/// supervisor lists the registrations before it tries another name.
fn register_error(problem: Problem) -> RegisterError {
    let retry_after = problem.retry_after;
    match problem.cause {
        Cause::Status(409) if retry_after.is_none() => RegisterError::NameTaken,
        Cause::NotSent | Cause::Status(300..=399 | 401 | 403 | 404 | 409 | 422 | 429) => {
            RegisterError::NotCreated { retry_after }
        }
        Cause::Unknown | Cause::Status(_) => RegisterError::Uncertain { retry_after },
    }
}

impl<V: RegistrationVault> Registrar for GitHub<V> {
    fn api_origin(&self) -> &str {
        &self.origin
    }

    fn repository(&mut self, listed: &Listed<'_>) -> Result<Repository, Unavailable> {
        let target = self.target(listed).map_err(unavailable)?;
        let answer: RepositoryAnswer = target.get("", MAX_ANSWER, REQUEST).map_err(unavailable)?;
        // Both fields have to agree, and no other word is passed on.
        let known = |word: &String| match word.as_str() {
            "private" | "internal" => answer.private == Some(true),
            "public" => answer.private == Some(false),
            _ => false,
        };
        Ok(Repository {
            api_origin: self.origin.clone(),
            id: answer.id,
            visibility: answer.visibility.filter(known),
        })
    }

    fn register(
        &mut self,
        listed: &Listed<'_>,
        _eligible: &Eligible<'_>,
        work: &Work,
    ) -> Result<(u64, JitConfig), RegisterError> {
        let target = self.target(listed).map_err(register_error)?;
        let body = json!({
            "name": work.runner_name,
            "runner_group_id": RUNNER_GROUP,
            "labels": [work.profile.purpose()],
        });
        let answer = target.send(
            Method::POST,
            "/actions/runners/generate-jitconfig",
            Some(body),
            (201, MAX_ANSWER),
            REQUEST,
        );
        // From here on, a registration may exist.
        let uncertain = RegisterError::Uncertain { retry_after: None };
        let answer: RegistrationAnswer =
            serde_json::from_slice(&answer.map_err(register_error)?).map_err(|_| uncertain)?;
        let config = JitConfig::new(&answer.encoded_jit_config).map_err(|_| uncertain)?;
        if answer.runner.id == 0 || answer.runner.name != work.runner_name {
            return Err(uncertain);
        }
        Ok((answer.runner.id, config))
    }

    fn open(
        &mut self,
        listed: &Listed<'_>,
        _eligible: &Eligible<'_>,
        runner: u64,
        label: &str,
    ) -> Result<(), LabelError> {
        let target = self.target(listed).map_err(label_error)?;
        let path = format!("/actions/runners/{runner}/labels");
        let body = Some(json!({ "labels": [label] }));
        let answer = target.send(Method::POST, &path, body, (200, 0), REQUEST);
        answer.map(drop).map_err(label_error)
    }

    fn inspect(&mut self, listed: &Listed<'_>, runner: u64) -> Result<Option<Runner>, Unavailable> {
        let target = self.target(listed).map_err(unavailable)?;
        let path = format!("/actions/runners/{runner}");
        match target.get::<RunnerAnswer>(&path, MAX_ANSWER, REQUEST) {
            Ok(answer) => Ok(Some(answer.into())),
            Err(problem) if problem.settled() == Some(404) => Ok(None),
            Err(problem) => Err(unavailable(problem)),
        }
    }

    fn list(&mut self, listed: &Listed<'_>) -> Result<Vec<Runner>, Unavailable> {
        let incomplete = Unavailable { retry_after: None };
        let start = Instant::now();
        let target = self.target(listed).and_then(Target::confirmed);
        let target = target.map_err(unavailable)?;
        let (mut runners, mut ids) = (Vec::new(), BTreeSet::new());
        let mut total = None;
        for page in 1..=MAX_PAGES {
            let left = self.listing.saturating_sub(start.elapsed());
            let path = format!("/actions/runners?per_page={PAGE_SIZE}&page={page}");
            let answer: PageAnswer = target
                .get(&path, MAX_PAGE, REQUEST.min(left))
                .map_err(unavailable)?;
            let count = answer.runners.len();
            let total = *total.get_or_insert(answer.total_count);
            runners.extend(answer.runners.into_iter().map(Runner::from));
            let unique = runners[runners.len() - count..]
                .iter()
                .all(|runner| ids.insert(runner.id));
            if !unique || total != answer.total_count {
                return Err(incomplete);
            }
            if runners.len() == total {
                return Ok(runners);
            }
            if count < PAGE_SIZE {
                return Err(incomplete);
            }
        }
        Err(incomplete)
    }

    fn close(&mut self, listed: &Listed<'_>, runner: u64, label: &str) -> Result<(), LabelError> {
        // No such label can exist, and the path must stay the same.
        if !is_segment(label, usize::MAX) {
            return Err(LabelError::Refused);
        }
        let target = self.target(listed).and_then(Target::confirmed);
        // A repository that is not found says nothing about the label.
        let target = target.map_err(|problem| LabelError::Unavailable(unavailable(problem)))?;
        let path = format!("/actions/runners/{runner}/labels/{label}");
        match target.send(Method::DELETE, &path, None, (200, 0), REQUEST) {
            Ok(_) => Ok(()),
            Err(problem) if problem.settled() == Some(404) => Ok(()),
            Err(problem) => Err(label_error(problem)),
        }
    }

    fn remove(&mut self, listed: &Listed<'_>, runner: u64) -> Result<Removal, Unavailable> {
        let target = self.target(listed).and_then(Target::confirmed);
        let target = target.map_err(unavailable)?;
        let path = format!("/actions/runners/{runner}");
        match target.send(Method::DELETE, &path, None, (204, 0), REQUEST) {
            Ok(_) => Ok(Removal::Accepted),
            Err(problem) => match problem.settled() {
                Some(404) => Ok(Removal::Accepted),
                Some(422) => Ok(Removal::Refused),
                _ => Err(unavailable(problem)),
            },
        }
    }
}
