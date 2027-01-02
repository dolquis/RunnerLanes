use runnerlanes_planner::{Check, Environment, Policy, PolicyError, Target::*, POLICY_VERSION};

// One synthetic pull request with four checks. All names are invented.
const CANDIDATES: [Environment; 5] = [
    environment("laptop-macos", MacArm64, &["xcode"]),
    environment("laptop-linux", LinuxArm64, &[]),
    environment("mini-macos", MacArm64, &["xcode"]),
    environment("tower-windows", WindowsX64, &["desktop", "msvc"]),
    environment("tower-linux", LinuxX64, &[]),
];
const FALLBACKS: [Environment; 4] = [
    environment("hosted-macos", MacArm64, &["xcode"]),
    environment("hosted-linux-arm", LinuxArm64, &[]),
    environment("hosted-windows", WindowsX64, &["msvc"]),
    environment("hosted-linux", LinuxX64, &[]),
];
const CHECKS: [Check; 4] = [
    Check {
        id: "macos",
        target: MacArm64,
        capabilities: &["xcode"],
        candidates: &["laptop-macos", "mini-macos"],
        fallback: "hosted-macos",
        priority: 1,
    },
    Check {
        id: "linux-arm",
        target: LinuxArm64,
        capabilities: &[],
        candidates: &["laptop-linux"],
        fallback: "hosted-linux-arm",
        priority: 1,
    },
    Check {
        id: "windows",
        target: WindowsX64,
        capabilities: &["msvc"],
        candidates: &["tower-windows"],
        fallback: "hosted-windows",
        priority: 1,
    },
    Check {
        id: "linux",
        target: LinuxX64,
        capabilities: &[],
        candidates: &["tower-linux"],
        fallback: "hosted-linux",
        priority: 0,
    },
];
const VALID: Policy = Policy {
    version: POLICY_VERSION,
    candidates: &CANDIDATES,
    fallbacks: &FALLBACKS,
    checks: &CHECKS,
};

const fn environment(
    id: &'static str,
    target: runnerlanes_planner::Target,
    capabilities: &'static [&'static str],
) -> Environment<'static> {
    Environment {
        id,
        target,
        capabilities,
    }
}

// Each negative case changes one field of the valid policy.
fn error_after(change: impl FnOnce(&mut Check<'static>)) -> Option<PolicyError> {
    let mut checks = CHECKS;
    change(&mut checks[2]);
    let policy = Policy {
        checks: &checks,
        ..VALID
    };
    policy.validate().err()
}

#[test]
fn a_complete_policy_and_an_empty_batch_are_valid() {
    assert!(VALID.validate().is_ok());
    let empty = Policy {
        checks: &[],
        ..VALID
    };
    assert!(empty.validate().is_ok());
}

#[test]
fn unknown_versions_are_rejected() {
    for version in [0, POLICY_VERSION + 1, u32::MAX] {
        let policy = Policy { version, ..VALID };
        assert_eq!(policy.validate(), Err(PolicyError::UnknownVersion));
    }
}

#[test]
fn check_ids_must_be_present_and_unique() {
    for id in ["macos", " macos ", "MacOS"] {
        let error = error_after(|check| check.id = id);
        assert_eq!(error, Some(PolicyError::DuplicateCheckId { check: 2 }));
    }
    for id in ["", " \t"] {
        let error = error_after(|check| check.id = id);
        assert_eq!(error, Some(PolicyError::BlankCheckId { check: 2 }));
    }
}

#[test]
fn every_candidate_reference_must_be_defined_exactly() {
    // A hosted fallback is not a local candidate. Near matches stay undefined.
    for id in [
        "missing",
        "Tower-Windows",
        " tower-windows",
        "hosted-windows",
    ] {
        let candidates = ["tower-windows", id];
        let mut checks = CHECKS;
        checks[2].candidates = &candidates;
        let policy = Policy {
            checks: &checks,
            ..VALID
        };
        let expected = Err(PolicyError::UndefinedCandidate { check: 2 });
        assert_eq!(policy.validate(), expected, "{id:?}");
    }
    assert_eq!(error_after(|check| check.candidates = &[]), None);
}

#[test]
fn the_fallback_must_be_defined_and_compatible() {
    for id in ["missing", "tower-windows"] {
        let error = error_after(|check| check.fallback = id);
        assert_eq!(error, Some(PolicyError::UndefinedFallback { check: 2 }));
    }
    let incompatible = Some(PolicyError::IncompatibleFallback { check: 2 });
    // Another OS, then a capability only the local candidate has.
    assert_eq!(
        error_after(|check| {
            check.capabilities = &[];
            check.fallback = "hosted-linux";
        }),
        incompatible
    );
    assert_eq!(
        error_after(|check| check.capabilities = &["msvc", "desktop"]),
        incompatible
    );
}

#[test]
fn the_same_os_on_another_architecture_is_not_a_fallback() {
    let mut checks = CHECKS;
    checks[3].fallback = "hosted-linux-arm";
    let policy = Policy {
        checks: &checks,
        ..VALID
    };
    let expected = Err(PolicyError::IncompatibleFallback { check: 3 });
    assert_eq!(policy.validate(), expected);
}

#[test]
fn environment_ids_must_be_present_and_unique() {
    for (id, blank) in [("LAPTOP-MACOS", false), (" ", true)] {
        let mut candidates = CANDIDATES;
        candidates[4].id = id;
        let policy = Policy {
            candidates: &candidates,
            ..VALID
        };
        let expected = if blank {
            PolicyError::BlankCandidateId { candidate: 4 }
        } else {
            PolicyError::DuplicateCandidateId { candidate: 4 }
        };
        assert_eq!(policy.validate(), Err(expected));
    }
    for (id, blank) in [("HOSTED-MACOS", false), (" ", true)] {
        let mut fallbacks = FALLBACKS;
        fallbacks[3].id = id;
        let policy = Policy {
            fallbacks: &fallbacks,
            ..VALID
        };
        let expected = if blank {
            PolicyError::BlankFallbackId { fallback: 3 }
        } else {
            PolicyError::DuplicateFallbackId { fallback: 3 }
        };
        assert_eq!(policy.validate(), Err(expected));
    }
}
