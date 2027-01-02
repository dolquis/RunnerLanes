//! One synthetic pull request with four checks and three invented machines.

use runnerlanes_planner::{
    plan_checks, Check, Environment, Machine, Policy, Snapshot, Target::*, POLICY_VERSION,
};

pub const POLICY: Policy = Policy {
    version: POLICY_VERSION,
    candidates: &[
        Environment {
            id: "laptop-macos",
            target: MacArm64,
            capabilities: &["xcode"],
        },
        Environment {
            id: "laptop-linux-vm",
            target: LinuxArm64,
            capabilities: &[],
        },
        Environment {
            id: "mini-macos",
            target: MacArm64,
            capabilities: &["xcode"],
        },
        Environment {
            id: "tower-windows",
            target: WindowsX64,
            capabilities: &["msvc"],
        },
        Environment {
            id: "tower-wsl",
            target: LinuxX64,
            capabilities: &[],
        },
    ],
    fallbacks: &[
        Environment {
            id: "hosted-macos",
            target: MacArm64,
            capabilities: &["xcode"],
        },
        Environment {
            id: "hosted-linux-arm",
            target: LinuxArm64,
            capabilities: &[],
        },
        Environment {
            id: "hosted-windows",
            target: WindowsX64,
            capabilities: &["msvc"],
        },
        Environment {
            id: "hosted-linux",
            target: LinuxX64,
            capabilities: &[],
        },
    ],
    checks: &[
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
            candidates: &["laptop-linux-vm"],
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
            candidates: &["tower-wsl"],
            fallback: "hosted-linux",
            priority: 0,
        },
    ],
};

/// The native and guest candidates of one machine share its slot.
pub const MACHINES: &[Machine] = &[
    Machine {
        id: "laptop",
        accepting: &["laptop-macos", "laptop-linux-vm"],
    },
    Machine {
        id: "mini",
        accepting: &["mini-macos"],
    },
    Machine {
        id: "tower",
        accepting: &["tower-windows", "tower-wsl"],
    },
];

fn main() {
    let policy = POLICY.validate().expect("the example policy is valid");
    for decision in plan_checks(&policy, Snapshot::Trusted(MACHINES)) {
        println!(
            "{} -> {:?} ({:?})",
            decision.check, decision.route, decision.reason
        );
    }
}
