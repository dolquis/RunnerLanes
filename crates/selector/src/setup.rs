//! Trusted configuration: the policy and how its candidates appear on GitHub.

use runnerlanes_planner::{
    plan_checks, CheckRoute, Decision, Machine, Policy, PolicyError, Snapshot, Target, ValidPolicy,
};
use std::fmt;
use std::time::Duration;

pub const DEFAULT_LOCAL_WAIT: Duration = Duration::from_secs(40);
pub const MAX_LOCAL_WAIT: Duration = Duration::from_secs(60);

/// Labels that GitHub gives to runners by itself. They say nothing about the
/// purpose of a runner or whether it accepts work.
pub const RESERVED_LABELS: [&str; 7] = [
    "self-hosted",
    "windows",
    "linux",
    "macos",
    "x64",
    "arm",
    "arm64",
];

/// Where one policy candidate runs and how to recognize its registration.
///
/// Labels are compared as whole names without regard to ASCII case, as GitHub
/// does when it routes a job.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding<'p> {
    /// An ID from [`Policy::candidates`].
    pub candidate: &'p str,
    /// Numeric ID of the repository that the runner is registered with. The
    /// guard's policy must allow it too. This library does not compare them.
    pub repository: u64,
    /// The physical machine. Candidates on one machine share its slot.
    pub machine: &'p str,
    /// Label that names this environment. Keep it while the runner is closed.
    pub purpose: &'p str,
    /// Label that is present only while the runner accepts new work.
    pub acceptance: &'p str,
}

// Machine names and labels are private. Policy IDs are not.
impl fmt::Debug for Binding<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Binding")
            .field("candidate", &self.candidate)
            .finish_non_exhaustive()
    }
}

/// The first problem found. Numbers are positions in the caller's own lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupError {
    Policy(PolicyError),
    /// An ID is not 1 to 64 ASCII letters, digits, `.`, `_` or `-`.
    UnsafeCandidateId {
        candidate: usize,
    },
    UnsafeFallbackId {
        fallback: usize,
    },
    UnsafeCheckId {
        check: usize,
    },
    /// A name or label in the binding is unsafe, its two labels are equal, one
    /// of them is a default label of GitHub, or the repository ID is zero.
    InvalidBinding {
        binding: usize,
    },
    UndefinedCandidate {
        binding: usize,
    },
    /// The candidate already has a binding.
    DuplicateBinding {
        binding: usize,
    },
    /// The machine name differs from an earlier one only in case.
    AmbiguousMachine {
        binding: usize,
    },
    /// An earlier candidate has the same repository, target and purpose.
    AmbiguousPurpose {
        binding: usize,
    },
    UnboundCandidate {
        candidate: usize,
    },
    /// The wait is shorter than the automatic budget or longer than the maximum.
    InvalidLocalWait,
}

/// Validated configuration. Keep its source outside pull request control.
#[derive(Debug)]
pub struct Setup<'p> {
    pub(crate) policy: Policy<'p>,
    valid: ValidPolicy<'p>,
    pub(crate) bindings: &'p [Binding<'p>],
    /// The target of each binding's candidate.
    pub(crate) targets: Vec<Target>,
    /// Whether a check, by position, can run on a binding, by position.
    pub(crate) suitable: Vec<Vec<bool>>,
    /// Binding positions grouped by physical machine.
    pub(crate) machines: Vec<Vec<usize>>,
    pub(crate) local_wait: Duration,
}

impl<'p> Setup<'p> {
    /// `local_wait` limits local-only mode. Automatic mode never uses it.
    pub fn new(
        policy: Policy<'p>,
        bindings: &'p [Binding<'p>],
        local_wait: Duration,
    ) -> Result<Self, SetupError> {
        use SetupError::*;

        let valid = policy.validate().map_err(Policy)?;
        if let Some(candidate) = policy.candidates.iter().position(|c| !is_safe(c.id)) {
            return Err(UnsafeCandidateId { candidate });
        }
        if let Some(fallback) = policy.fallbacks.iter().position(|f| !is_safe(f.id)) {
            return Err(UnsafeFallbackId { fallback });
        }
        if let Some(check) = policy.checks.iter().position(|c| !is_safe(c.id)) {
            return Err(UnsafeCheckId { check });
        }

        let mut targets = Vec::new();
        let mut machines: Vec<Vec<usize>> = Vec::new();
        for (binding, new) in bindings.iter().enumerate() {
            let names = [new.machine, new.purpose, new.acceptance];
            let reserved = |label: &str| {
                RESERVED_LABELS
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(label))
            };
            if !names.into_iter().all(is_safe)
                || new.purpose.eq_ignore_ascii_case(new.acceptance)
                || reserved(new.purpose)
                || reserved(new.acceptance)
                || new.repository == 0
            {
                return Err(InvalidBinding { binding });
            }
            let mut defined = policy.candidates.iter();
            let Some(candidate) = defined.find(|c| c.id == new.candidate) else {
                return Err(UndefinedCandidate { binding });
            };
            for (old, target) in bindings.iter().zip(&targets) {
                if old.candidate == new.candidate {
                    return Err(DuplicateBinding { binding });
                }
                if old.machine != new.machine && old.machine.eq_ignore_ascii_case(new.machine) {
                    return Err(AmbiguousMachine { binding });
                }
                if old.repository == new.repository
                    && *target == candidate.target
                    && old.purpose.eq_ignore_ascii_case(new.purpose)
                {
                    return Err(AmbiguousPurpose { binding });
                }
            }
            targets.push(candidate.target);
            let same = |group: &&mut Vec<usize>| bindings[group[0]].machine == new.machine;
            match machines.iter_mut().find(same) {
                Some(group) => group.push(binding),
                None => machines.push(vec![binding]),
            }
        }
        let unbound = |id| !bindings.iter().any(|b| b.candidate == id);
        if let Some(candidate) = policy.candidates.iter().position(|c| unbound(c.id)) {
            return Err(UnboundCandidate { candidate });
        }
        if !(crate::AUTO_BUDGET..=MAX_LOCAL_WAIT).contains(&local_wait) {
            return Err(InvalidLocalWait);
        }

        let mut setup = Self {
            policy,
            valid,
            bindings,
            targets,
            suitable: Vec::new(),
            machines,
            local_wait,
        };
        setup.suitable = setup.compatibility().map_err(Policy)?;
        Ok(setup)
    }

    /// Place the checks on the bindings that `offered` accepts.
    pub(crate) fn plan(&self, offered: impl Fn(usize) -> bool) -> Vec<Decision<'p>> {
        let accepting: Vec<Vec<&str>> = self
            .machines
            .iter()
            .map(|group| {
                let open = group.iter().filter(|&&binding| offered(binding));
                open.map(|&binding| self.bindings[binding].candidate)
                    .collect()
            })
            .collect();
        let machines: Vec<Machine<'_>> = self
            .machines
            .iter()
            .zip(&accepting)
            .map(|(group, accepting)| Machine {
                id: self.bindings[group[0]].machine,
                accepting,
            })
            .collect();
        plan_checks(&self.valid, Snapshot::Trusted(&machines))
    }

    pub(crate) fn hosted_only(&self) -> Vec<Decision<'p>> {
        plan_checks(&self.valid, Snapshot::HostedOnly)
    }

    // Ask the planner about each pair, so that its rules are not repeated here.
    fn compatibility(&self) -> Result<Vec<Vec<bool>>, PolicyError> {
        let row = |check| {
            let single = Policy {
                checks: std::slice::from_ref(check),
                ..self.policy
            }
            .validate()?;
            let fits = |binding: &Binding<'_>| {
                let machine = Machine {
                    id: binding.machine,
                    accepting: &[binding.candidate],
                };
                let plan = plan_checks(&single, Snapshot::Trusted(&[machine]));
                matches!(plan[0].route, CheckRoute::Local(_))
            };
            Ok(self.bindings.iter().map(fits).collect())
        };
        self.policy.checks.iter().map(row).collect()
    }
}

// IDs reach workflow outputs, where a line break or a quote could add a field.
fn is_safe(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
