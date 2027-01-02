//! The trusted configuration, after `config.jq` turned it into lines of words.

use runnerlanes_guard::trust::{self, AllowedRepository};
use runnerlanes_planner::{Check, Environment, Policy, Target, POLICY_VERSION};
use runnerlanes_selector::{Binding, Setup, DEFAULT_LOCAL_WAIT, RESERVED_LABELS};
use std::collections::BTreeSet;
use std::time::Duration;

/// The only service this program contacts.
pub const API_ORIGIN: &str = "https://api.github.com";

/// Where the configuration is wrong. It shows positions, never content.
pub type Invalid = String;

#[derive(Default)]
pub struct Config<'t> {
    repositories: Vec<AllowedRepository>,
    candidates: Vec<Entry<'t>>,
    bindings: Vec<Binding<'t>>,
    fallbacks: Vec<Entry<'t>>,
    checks: Vec<Job<'t>>,
    runs_on: Vec<(&'t str, Vec<&'t str>)>,
    pub local_wait: Duration,
}

struct Entry<'t> {
    id: &'t str,
    target: Target,
    capabilities: Vec<&'t str>,
}

struct Job<'t> {
    entry: Entry<'t>,
    candidates: Vec<&'t str>,
    fallback: &'t str,
    priority: u8,
}

impl<'t> Entry<'t> {
    fn new(id: &'t str, target: &str, capabilities: &'t str) -> Option<Self> {
        let target = match target {
            "windows-x64" => Target::WindowsX64,
            "macos-arm64" => Target::MacArm64,
            "linux-x64" => Target::LinuxX64,
            "linux-arm64" => Target::LinuxArm64,
            _ => return None,
        };
        Some(Self {
            id,
            target,
            capabilities: split(capabilities)?,
        })
    }

    fn environment(&self) -> Environment<'_> {
        Environment {
            id: self.id,
            target: self.target,
            capabilities: &self.capabilities,
        }
    }
}

/// A list starts with a comma, so that an empty one is still a word.
pub fn split(list: &str) -> Option<Vec<&str>> {
    let list = list.strip_prefix(',')?;
    Some(if list.is_empty() {
        Vec::new()
    } else {
        list.split(',').collect()
    })
}

impl<'t> Config<'t> {
    pub fn parse(text: &'t str) -> Result<Self, Invalid> {
        let mut config = Self {
            local_wait: DEFAULT_LOCAL_WAIT,
            ..Self::default()
        };
        let mut lines = text.lines();
        loop {
            // Without the last line, the output was cut off.
            let line = lines.next().ok_or("config")?;
            if line == "end" {
                break;
            }
            if let Some(place) = line.strip_prefix("invalid ") {
                return Err(place.to_owned());
            }
            config.add(line).ok_or_else(|| config.place(line))?;
        }
        config.names()?;
        Ok(config)
    }

    fn add(&mut self, line: &'t str) -> Option<()> {
        let words: Vec<&str> = line.split(' ').collect();
        match words[..] {
            ["wait", seconds] => self.local_wait = Duration::from_secs(seconds.parse().ok()?),
            ["repository", id, trust_domain] => self.repositories.push(AllowedRepository {
                id: id.parse().ok()?,
                trust_domain: trust_domain.to_owned(),
            }),
            ["candidate", id, target, capabilities, repository, machine, purpose, acceptance] => {
                let entry = Entry::new(id, target, capabilities)?;
                self.bindings.push(Binding {
                    candidate: id,
                    repository: repository.parse().ok()?,
                    machine,
                    purpose,
                    acceptance,
                });
                self.candidates.push(entry);
            }
            ["fallback", id, target, capabilities] => {
                self.fallbacks.push(Entry::new(id, target, capabilities)?);
            }
            ["check", id, target, capabilities, candidates, fallback, priority] => {
                self.checks.push(Job {
                    entry: Entry::new(id, target, capabilities)?,
                    candidates: split(candidates)?,
                    fallback,
                    priority: priority.parse().ok()?,
                });
            }
            ["runs_on", id, labels] => self.runs_on.push((id, split(labels)?)),
            _ => return None,
        }
        Some(())
    }

    fn place(&self, line: &str) -> Invalid {
        let (list, count) = match line.split(' ').next() {
            Some("repository") => ("repositories", self.repositories.len()),
            Some("candidate") => ("candidates", self.candidates.len()),
            Some("fallback") => ("fallbacks", self.fallbacks.len()),
            Some("check") => ("checks", self.checks.len()),
            _ => return "config".to_owned(),
        };
        format!("{list}[{count}]")
    }

    /// Check what the selector library cannot see: how the calling workflow
    /// uses the names.
    fn names(&self) -> Result<(), Invalid> {
        // GitHub ignores case when an expression looks up a name.
        let mut ids = BTreeSet::new();
        let entries = self.candidates.iter().chain(&self.fallbacks);
        if !entries.into_iter().all(|e| ids.insert(lower(e.id))) {
            return Err("candidates and fallbacks share an ID".to_owned());
        }
        let mut checks = BTreeSet::new();
        for (index, check) in self.checks.iter().enumerate() {
            if !checks.insert(lower(check.entry.id)) {
                return Err(format!("checks[{index}]"));
            }
        }
        for (index, binding) in self.bindings.iter().enumerate() {
            if !self.repositories.iter().any(|r| r.id == binding.repository) {
                return Err(format!("candidates[{index}].repository"));
            }
            // The library also looks at the target and at which label is which.
            // A job only asks for a set of labels, so a purpose must be unique.
            let twin = |other: &Binding<'_>| {
                other.repository == binding.repository
                    && (other.purpose.eq_ignore_ascii_case(binding.purpose)
                        || other.purpose.eq_ignore_ascii_case(binding.acceptance)
                        || other.acceptance.eq_ignore_ascii_case(binding.purpose))
            };
            if self.bindings[..index].iter().any(twin) {
                return Err(format!("candidates[{index}].purpose"));
            }
        }

        // Each route leads to one entry. A candidate's labels must lead to its
        // own runner. Nothing checks a further label against the listing, and a
        // job that asks for a missing one would wait. A fallback's labels must
        // never lead to a local runner. It takes a job without `self-hosted`
        // too if they fit.
        let candidate = |id: &str| self.bindings.iter().find(|b| b.candidate == id);
        let used = self.runs_on.iter();
        let local: BTreeSet<String> = used
            .filter(|(id, _)| candidate(id).is_some())
            .flat_map(|(_, labels)| labels.iter().copied())
            .chain(RESERVED_LABELS)
            .map(lower)
            .collect();
        let mut mapped = BTreeSet::new();
        for (index, (id, labels)) in self.runs_on.iter().enumerate() {
            let has = |name: &str| labels.iter().any(|label| label.eq_ignore_ascii_case(name));
            let right = match candidate(id) {
                Some(own) => {
                    let needed = [LOCAL, own.purpose, own.acceptance];
                    labels.len() == needed.len() && needed.into_iter().all(has)
                }
                None => {
                    self.fallbacks.iter().any(|f| f.id == *id)
                        && !labels.iter().any(|label| local.contains(&lower(label)))
                }
            };
            if !right || !mapped.insert(lower(id)) {
                return Err(format!("runs_on[{index}]"));
            }
        }
        if mapped != ids {
            return Err("runs_on".to_owned());
        }
        Ok(())
    }

    /// Validate everything else and hand it to `use_it`.
    pub fn open<R>(
        &self,
        use_it: impl FnOnce(&Setup<'_>, &trust::Policy) -> R,
    ) -> Result<R, Invalid> {
        let trusted = trust::Policy::new(API_ORIGIN, self.repositories.clone())
            .map_err(|problem| format!("repositories: {problem:?}"))?;
        let candidates: Vec<_> = self.candidates.iter().map(Entry::environment).collect();
        let fallbacks: Vec<_> = self.fallbacks.iter().map(Entry::environment).collect();
        let checks: Vec<_> = self
            .checks
            .iter()
            .map(|job| Check {
                id: job.entry.id,
                target: job.entry.target,
                capabilities: &job.entry.capabilities,
                candidates: &job.candidates,
                fallback: job.fallback,
                priority: job.priority,
            })
            .collect();
        let policy = Policy {
            version: POLICY_VERSION,
            candidates: &candidates,
            fallbacks: &fallbacks,
            checks: &checks,
        };
        let setup = Setup::new(policy, &self.bindings, self.local_wait)
            .map_err(|problem| format!("{problem:?}"))?;
        Ok(use_it(&setup, &trusted))
    }
}

const LOCAL: &str = "self-hosted";

fn lower(text: &str) -> String {
    text.to_ascii_lowercase()
}
