//! Trust decisions and work areas with synthetic repositories.

use runnerlanes_guard::secrecy::Secret;
use runnerlanes_guard::trust::*;
use runnerlanes_guard::workspace::*;
use runnerlanes_guard::{Destination::*, Os};
use std::cell::Cell;
use std::collections::BTreeSet;

const ORIGIN: &str = "https://api.example.test";

const PUSH: Request = Request {
    mode: "auto",
    api_origin: ORIGIN,
    event: "push",
    repository: Some(7),
    visibility: Some("private"),
    head_repository: Some(7),
    author: None,
    actor: Some("User"),
    triggering_actor: Some("User"),
};
const PULL: Request = Request {
    event: "pull_request",
    author: Some("User"),
    ..PUSH
};

fn allow(id: u64, trust_domain: &str) -> AllowedRepository {
    AllowedRepository {
        id,
        trust_domain: trust_domain.into(),
    }
}

fn policy() -> Policy {
    Policy::new(ORIGIN, vec![allow(7, "team"), allow(8, "team")]).unwrap()
}

#[derive(Default)]
struct FakeVault {
    reads: Cell<usize>,
    locked: bool,
}

impl Vault for FakeVault {
    type Error = &'static str;

    fn read(&self, _: &Admitted<'_>) -> Result<Secret, Self::Error> {
        self.reads.set(self.reads.get() + 1);
        if self.locked {
            return Err("locked");
        }
        Ok(Secret::new("m".repeat(40)).unwrap())
    }
}

#[test]
fn allowed_requests_read_the_credential_once() {
    let policy = policy();
    let dispatch = Request {
        event: "workflow_dispatch",
        ..PUSH
    };
    let local_only = Request {
        mode: "local_only",
        ..PULL
    };
    for request in [PUSH, PULL, dispatch, local_only] {
        let vault = FakeVault::default();
        let (admitted, _) = open_credential(&policy, &request, &vault).unwrap();
        assert_eq!(vault.reads.get(), 1);
        assert_eq!(admitted.repository(), 7);
        assert_eq!(admitted.trust_domain(), "team");
        assert_eq!(admitted.api_origin(), ORIGIN);
    }
}

#[test]
fn a_vault_failure_is_not_reported_as_a_refusal() {
    let vault = FakeVault {
        locked: true,
        ..FakeVault::default()
    };
    let error = open_credential(&policy(), &PUSH, &vault).unwrap_err();
    assert_eq!(error, AccessError::Vault("locked"));
}

#[test]
fn refused_requests_never_reach_the_vault_in_any_mode() {
    use Refusal::*;
    let bot = Some("Bot");
    let mut cases = vec![];
    for event in [
        "pull_request_target",
        "workflow_run",
        "issue_comment",
        "schedule",
        "Push",
        "",
    ] {
        cases.push((Request { event, ..PUSH }, EventNotAllowed));
    }
    for api_origin in [
        "http://api.example.test",
        "https://API.example.test",
        "https://api.example.test/",
        "https://api.example.test.",
        "https://api.example.test:443",
        "https://user@api.example.test",
        "https://api.example.test@other.test",
        "https://other.test",
        "",
    ] {
        cases.push((Request { api_origin, ..PUSH }, EndpointNotAllowed));
    }
    for repository in [None, Some(0), Some(9)] {
        let head_repository = repository;
        let request = Request {
            repository,
            head_repository,
            ..PULL
        };
        cases.push((request, RepositoryNotAllowed));
    }
    for visibility in [None, Some("public"), Some("internal"), Some("Private")] {
        cases.push((Request { visibility, ..PULL }, NotPrivate));
    }
    // Repository 8 is allowed on its own. It is still a different head.
    for head_repository in [None, Some(8), Some(9)] {
        for request in [PUSH, PULL] {
            let request = Request {
                head_repository,
                ..request
            };
            cases.push((request, ForeignHead));
        }
    }
    // The first case is a bot's pull request that a person reran.
    cases.extend([
        (
            Request {
                author: bot,
                ..PULL
            },
            Automation,
        ),
        (Request { actor: bot, ..PULL }, Automation),
        (Request { actor: bot, ..PUSH }, Automation),
        (
            Request {
                author: bot,
                ..PUSH
            },
            Automation,
        ),
    ]);
    let triggering_actor = bot;
    cases.push((
        Request {
            triggering_actor,
            ..PULL
        },
        Automation,
    ));
    for kind in [None, Some("Organization"), Some("user"), Some("")] {
        let (author, actor, triggering_actor) = (kind, kind, kind);
        cases.extend([
            (Request { author, ..PULL }, UnknownActor),
            (Request { actor, ..PULL }, UnknownActor),
            (Request { actor, ..PUSH }, UnknownActor),
            // An author is optional for a push, but a given one must be a person.
            (
                Request {
                    author: kind.or(Some("Mannequin")),
                    ..PUSH
                },
                UnknownActor,
            ),
            (
                Request {
                    triggering_actor,
                    ..PUSH
                },
                UnknownActor,
            ),
        ]);
    }

    let policy = policy();
    for (request, refusal) in cases {
        for (mode, expected) in [
            ("auto", refusal),
            ("local_only", refusal),
            ("hosted_only", HostedOnly),
            ("LOCAL_ONLY", UnknownMode),
            ("", UnknownMode),
        ] {
            let request = Request { mode, ..request };
            let vault = FakeVault::default();
            let error = open_credential(&policy, &request, &vault).unwrap_err();
            assert_eq!(error, AccessError::Refused(expected), "{request:?}");
            assert_eq!(vault.reads.get(), 0, "{request:?}");
        }
    }
}

#[test]
fn hosted_and_unknown_modes_refuse_an_allowed_request() {
    for (mode, expected) in [
        ("hosted_only", Refusal::HostedOnly),
        ("force", Refusal::UnknownMode),
    ] {
        let vault = FakeVault::default();
        let request = Request { mode, ..PUSH };
        let error = open_credential(&policy(), &request, &vault).unwrap_err();
        assert_eq!(error, AccessError::Refused(expected));
        assert_eq!(vault.reads.get(), 0);
    }
}

#[test]
fn an_invalid_policy_is_refused_as_a_whole() {
    use PolicyError::*;
    for origin in [
        "",
        "https://",
        "http://api.example.test",
        "https://api.example.test/",
        "https://Api.example.test",
        "https://api.example.test:443",
        "https://a@b.test",
        "https://a..test",
        "https://-a.test",
        "https://a-.test",
    ] {
        assert_eq!(Policy::new(origin, vec![]).unwrap_err(), InvalidOrigin);
    }
    let error = Policy::new(ORIGIN, vec![allow(0, "team")]).unwrap_err();
    assert_eq!(error, InvalidRepository);
    for domain in ["", "Team", "a/b", "..", "nul"] {
        let error = Policy::new(ORIGIN, vec![allow(7, domain)]).unwrap_err();
        assert_eq!(error, InvalidTrustDomain);
    }
    let error = Policy::new(ORIGIN, vec![allow(7, "a"), allow(7, "b")]).unwrap_err();
    assert_eq!(error, DuplicateRepository);
}

const NATIVE: Placement = Placement {
    slot: "slot-a",
    destination: Native,
    os: Os::Windows,
    arch: Arch::X64,
    toolchain: "1.90.0-x86_64-pc-windows-msvc",
};

fn place(repository: u64, domain: &str, placement: &Placement, work_number: u64) -> Areas {
    let policy = Policy::new(ORIGIN, vec![allow(repository, domain)]).unwrap();
    let request = Request {
        repository: Some(repository),
        head_repository: Some(repository),
        ..PUSH
    };
    let admitted = evaluate(&policy, &request).unwrap();
    areas(&admitted, placement, work_number).unwrap()
}

#[test]
fn a_cache_is_reused_only_when_the_whole_key_matches() {
    let first = place(7, "team", &NATIVE, 101);
    let next = place(7, "team", &NATIVE, 102);
    assert_eq!(first.cache, next.cache);
    assert_ne!(first.work, next.work);

    let n = NATIVE;
    let others = [
        place(8, "team", &n, 101),
        place(7, "release", &n, 101),
        place(
            7,
            "team",
            &Placement {
                slot: "slot-b",
                ..n
            },
            101,
        ),
        place(
            7,
            "team",
            &Placement {
                destination: Guest,
                ..n
            },
            101,
        ),
        place(7, "team", &Placement { os: Os::Linux, ..n }, 101),
        place(7, "team", &Placement { os: Os::MacOs, ..n }, 101),
        place(
            7,
            "team",
            &Placement {
                arch: Arch::Arm64,
                ..n
            },
            101,
        ),
        place(
            7,
            "team",
            &Placement {
                toolchain: "1.91.0",
                ..n
            },
            101,
        ),
    ];
    let mut paths = BTreeSet::from([first.cache, first.work]);
    for other in others {
        assert!(other.cache.is_relative() && other.work.is_relative());
        assert!(paths.insert(other.cache));
        assert!(paths.insert(other.work));
    }
    // No directory lies inside another, so cleanup cannot cross a boundary.
    for outer in &paths {
        assert!(!paths.iter().any(|p| p != outer && p.starts_with(outer)));
    }
}

// The guide uses these lengths to recommend a root on Windows.
#[test]
fn the_longest_paths_have_the_documented_length() {
    let label = "a".repeat(40);
    let longest = Placement {
        slot: &label,
        destination: Native,
        os: Os::Windows,
        arch: Arch::Arm64,
        toolchain: &label,
    };
    let areas = place(u64::MAX, &label, &longest, u64::MAX);
    assert_eq!(areas.work.as_os_str().len(), 193);
    assert_eq!(areas.cache.as_os_str().len(), 173);
}

#[test]
fn labels_that_could_escape_or_collide_are_refused() {
    let policy = policy();
    let admitted = evaluate(&policy, &PUSH).unwrap();
    let long = "a".repeat(41);
    for label in [
        "", ".", "..", ".a", "a.", "a/b", "a\\b", "a:b", "a b", "A", "é", "con", "nul.txt", "com1",
        "lpt9.a", &long,
    ] {
        let slot = Placement {
            slot: label,
            ..NATIVE
        };
        assert_eq!(areas(&admitted, &slot, 1), Err(InvalidLabel::Slot));
        let toolchain = Placement {
            toolchain: label,
            ..NATIVE
        };
        assert_eq!(
            areas(&admitted, &toolchain, 1),
            Err(InvalidLabel::Toolchain)
        );
    }
    for label in ["a", "console", "com10", "nightly-2026-01-01", &long[..40]] {
        let slot = Placement {
            slot: label,
            ..NATIVE
        };
        assert!(areas(&admitted, &slot, 1).is_ok());
    }
}

fn repository_facts() -> RepositoryFacts<'static> {
    RepositoryFacts {
        api_origin: ORIGIN,
        repository: Some(7),
        visibility: Some("private"),
    }
}

#[test]
fn a_registration_needs_a_listed_private_repository() {
    let policy = policy();
    let eligible = evaluate_registration(&policy, &repository_facts()).unwrap();
    assert_eq!(eligible.repository(), 7);
    assert_eq!(eligible.trust_domain(), "team");

    use Refusal::*;
    type Change = fn(&mut RepositoryFacts);
    let refused: [(Change, Refusal); 7] = [
        (
            |f| f.api_origin = "https://other.example.test",
            EndpointNotAllowed,
        ),
        (|f| f.repository = Some(9), RepositoryNotAllowed),
        (|f| f.repository = None, RepositoryNotAllowed),
        (|f| f.visibility = Some("public"), NotPrivate),
        (|f| f.visibility = Some("internal"), NotPrivate),
        (|f| f.visibility = Some("Private"), NotPrivate),
        (|f| f.visibility = None, NotPrivate),
    ];
    for (change, refusal) in refused {
        let mut facts = repository_facts();
        change(&mut facts);
        let result = evaluate_registration(&policy, &facts);
        assert_eq!(result.unwrap_err(), refusal, "{facts:?}");
    }
}

#[test]
fn an_assigned_job_follows_the_same_rules_as_a_request() {
    let policy = policy();
    let origins = [ORIGIN, "https://other.example.test"];
    let events = ["push", "pull_request", "workflow_dispatch", "schedule", ""];
    let ids = [Some(7), Some(8), Some(9), None];
    let visibilities = [Some("private"), Some("internal"), Some("public"), None];
    let kinds = [Some("User"), Some("Bot"), Some("Organization"), None];
    let sizes = [2, 5, 4, 4, 4, 4, 4, 4];
    let mut admitted = 0;
    for case in 0..sizes.iter().product::<usize>() {
        let mut rest = case;
        let choice = sizes.map(|size| {
            let index = rest % size;
            rest /= size;
            index
        });
        let request = Request {
            mode: "auto",
            api_origin: origins[choice[0]],
            event: events[choice[1]],
            repository: ids[choice[2]],
            head_repository: ids[choice[3]],
            visibility: visibilities[choice[4]],
            author: kinds[choice[5]],
            actor: kinds[choice[6]],
            triggering_actor: kinds[choice[7]],
        };
        let job = Job {
            api_origin: request.api_origin,
            event: request.event,
            repository: request.repository,
            head_repository: request.head_repository,
            visibility: request.visibility,
            author: request.author,
            actor: request.actor,
            triggering_actor: request.triggering_actor,
        };
        let result = evaluate_job(&policy, &job);
        assert_eq!(result, evaluate(&policy, &request).map(|_| ()), "{job:?}");
        admitted += usize::from(result.is_ok());
    }
    // For each of the two repositories, a pull request by a person, and two
    // other events with a person or nobody as the author.
    assert_eq!(admitted, 2 * (1 + 2 * 2));
}

#[test]
fn a_registration_uses_the_same_areas_as_a_request() {
    let policy = policy();
    let admitted = evaluate(&policy, &PUSH).unwrap();
    let eligible = evaluate_registration(&policy, &repository_facts()).unwrap();
    let placement = Placement {
        slot: "slot-a",
        destination: Guest,
        os: Os::Linux,
        arch: Arch::X64,
        toolchain: "rust-1",
    };
    let registered = registration_areas(&eligible, &placement, 4).unwrap();
    assert_eq!(registered, areas(&admitted, &placement, 4).unwrap());
    let placement = Placement {
        slot: "../a",
        ..placement
    };
    let refused = registration_areas(&eligible, &placement, 4);
    assert_eq!(refused, Err(InvalidLabel::Slot));
}

#[derive(Default)]
struct FakeRegistrationVault(Cell<usize>);

impl RegistrationVault for FakeRegistrationVault {
    type Error = &'static str;

    fn read_for_registration(&self, listed: &Listed<'_>) -> Result<Secret, Self::Error> {
        self.0.set(self.0.get() + 1);
        match listed.repository() {
            7 => Ok(Secret::new("m".repeat(40)).unwrap()),
            _ => Err("locked"),
        }
    }
}

#[test]
fn a_registration_credential_is_read_only_for_a_listed_destination() {
    let policy = policy();
    let vault = FakeRegistrationVault::default();
    let (listed, _) = open_registration_credential(&policy, ORIGIN, 7, &vault).unwrap();
    assert_eq!((listed.repository(), listed.api_origin()), (7, ORIGIN));
    assert_eq!(vault.0.get(), 1);
    let error = open_registration_credential(&policy, ORIGIN, 8, &vault).unwrap_err();
    assert_eq!(error, AccessError::Vault("locked"));

    let vault = FakeRegistrationVault::default();
    for (origin, repository, refusal) in [
        (ORIGIN, 9, Refusal::RepositoryNotAllowed),
        (ORIGIN, 0, Refusal::RepositoryNotAllowed),
        ("https://other.example.test", 7, Refusal::EndpointNotAllowed),
        ("", 7, Refusal::EndpointNotAllowed),
    ] {
        let result = open_registration_credential(&policy, origin, repository, &vault);
        assert_eq!(result.unwrap_err(), AccessError::Refused(refusal));
    }
    assert_eq!(vault.0.get(), 0);
}
