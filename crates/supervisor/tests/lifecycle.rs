//! One slot through registration, jobs, stops and faults, in a synthetic world.

mod common;

use common::*;
use runnerlanes_supervisor::ports::{Liveness, RegisterError, StartError};
use runnerlanes_supervisor::service::{Command, Turn};
use runnerlanes_supervisor::state::*;
use std::time::Duration;

fn resumed(test: &str) -> Rig {
    let mut rig = Rig::new(test);
    rig.command(Command::Resume);
    rig
}

fn reason(rig: &mut Rig) -> Option<Reason> {
    rig.service().status().reason
}

#[test]
fn a_new_machine_stays_paused() {
    let mut rig = Rig::new("new");
    assert_eq!(rig.turn(), Some(Turn::Rest));
    assert_eq!(rig.state(), State::Paused);
    assert!(rig.world.with(|w| w.calls.is_empty()));
}

#[test]
fn one_job_takes_the_steps_in_order() {
    let mut rig = resumed("order");
    rig.until_state(State::Accepting);
    let calls = rig.world.with(|w| std::mem::take(&mut w.calls));
    assert_eq!(
        calls,
        [
            "list",
            "repository",
            "start",
            "repository",
            "register",
            "probe",
            "inspect",
            "probe",
            "repository",
            "open"
        ]
    );
    let status = rig.service().status();
    assert_eq!(status.admission, Admission::Open);
    assert_eq!(status.work_number, Some(1));

    rig.world.with(|w| w.queued = 1);
    rig.until_state(State::Busy);
    rig.world.with(|w| w.calls.clear());
    rig.world.finish();
    rig.until("next number", |rig| {
        rig.world
            .with(|w| w.saved.work().is_some_and(|w| w.number == 2))
    });
    let calls = rig.world.with(|w| w.calls.clone());
    assert_eq!(
        calls,
        ["probe", "inspect", "list", "clean", "list", "repository"]
    );
    assert_eq!(rig.world.with(|w| w.saved.failures), 0);
}

#[test]
fn the_acceptance_label_appears_only_after_the_runner_is_online() {
    let mut rig = resumed("label");
    rig.world.with(|w| w.never_online = true);
    rig.until("registered", |rig| rig.world.count("register") == 1);
    for _ in 0..10 {
        rig.turn();
        assert_eq!(rig.world.count("open"), 0);
        assert_eq!(rig.service().status().admission, Admission::Closed);
    }
    // It never appears, so the attempt ends and counts.
    rig.until("released", |rig| rig.world.with(|w| w.saved.failures) == 1);
    assert!(rig.world.is_empty(0));
}

#[test]
fn a_pause_at_any_step_ends_empty_and_never_interrupts_a_job() {
    for turns in 0..40 {
        let mut rig = resumed("pause");
        rig.world.with(|w| w.queued = 1);
        for _ in 0..turns {
            rig.turn();
        }
        let busy = rig.world.with(|w| w.runners.values().any(|r| r.busy));
        rig.command(Command::Pause);
        if busy {
            for _ in 0..50 {
                rig.turn();
            }
            assert_eq!(rig.state(), State::Draining);
            let status = rig.service().status();
            assert!(status.occupied);
            assert_eq!(status.admission, Admission::Closed);
            assert_eq!(rig.world.count("remove"), 0);
            rig.world.finish();
        }
        rig.until_state(State::Paused);
        assert!(rig.world.is_empty(0), "after {turns} turns");
        assert_eq!(rig.world.with(|w| w.served), u32::from(busy));
        assert_eq!(rig.world.with(|w| w.saved.failures), 0);
        assert_eq!(rig.turn(), Some(Turn::Rest));
    }
}

#[test]
fn a_job_assigned_during_the_removal_finishes() {
    let mut rig = resumed("late");
    rig.until_state(State::Accepting);
    rig.command(Command::Pause);
    rig.world.with(|w| w.assign_late = true);
    rig.until("refused", |rig| rig.world.count("remove") == 1);
    for _ in 0..50 {
        rig.turn();
    }
    assert_eq!(rig.state(), State::Draining);
    assert_eq!(rig.world.count("remove"), 1);
    rig.world.finish();
    rig.until_state(State::Paused);
    assert_eq!(rig.world.with(|w| w.served), 1);
}

#[test]
fn a_resume_while_draining_registers_again_after_the_old_runner_is_gone() {
    let mut rig = resumed("undo");
    rig.until_state(State::Accepting);
    rig.command(Command::Pause);
    rig.turn();
    rig.command(Command::Resume);
    assert_eq!(rig.state(), State::Draining);
    rig.until_state(State::Accepting);
    assert_eq!(rig.service().status().work_number, Some(2));
}

#[test]
fn a_profile_change_waits_for_the_old_worker_and_registration() {
    for (from, to) in [(native(), guest()), (guest(), native())] {
        let mut rig = Rig::new("switch");
        rig.command(Command::Switch(from.clone()));
        rig.command(Command::Resume);
        rig.world.with(|w| w.queued = 1);
        rig.until_state(State::Busy);
        rig.command(Command::Switch(to.clone()));
        for _ in 0..50 {
            rig.turn();
        }
        assert_eq!(rig.world.count("register"), 1);
        assert_eq!(rig.world.with(|w| w.saved.profile.clone()), from);
        rig.world.finish();
        // The world refuses a start while anything of the old worker remains.
        rig.until_state(State::Accepting);
        rig.world.with(|w| {
            assert_eq!(w.saved.profile, to);
            assert_eq!(w.saved.next_profile, None);
            assert!(w.runners.values().all(|r| r.repository == to.repository()));
        });
    }
}

#[test]
fn a_surviving_worker_blocks_every_other_use_of_the_slot() {
    let other_repository = Profile::new(
        "win-2",
        8,
        runnerlanes_guard::Destination::Native,
        "b",
        "b-open",
    )
    .unwrap();
    let same_repository_guest = Profile::new(
        "wsl-2",
        7,
        runnerlanes_guard::Destination::Guest,
        "c",
        "c-open",
    )
    .unwrap();
    for to in [other_repository, same_repository_guest, guest()] {
        let mut rig = resumed("survivor");
        rig.world.with(|w| w.queued = 1);
        rig.until_state(State::Busy);
        // Only the supervisor ends. Its lock is free, the slot is not.
        rig.restart();
        rig.command(Command::Switch(to));
        for _ in 0..100 {
            rig.turn();
        }
        assert!(rig.service().status().occupied);
        assert_eq!(rig.world.count("start"), 1);
        assert_eq!(rig.world.count("remove"), 0);
        rig.world.finish();
        rig.until_state(State::Accepting);
        assert_eq!(rig.world.count("start"), 2);
    }
}

#[test]
fn a_restart_keeps_an_idle_runner() {
    let mut rig = resumed("adopt");
    rig.until_state(State::Accepting);
    rig.restart();
    // GitHub has not confirmed anything to this process yet.
    assert_eq!(rig.service().status().admission, Admission::Unknown);
    for _ in 0..10 {
        rig.turn();
    }
    assert_eq!(rig.service().status().admission, Admission::Open);
    assert_eq!(rig.world.count("register"), 1);
}

#[test]
fn a_machine_restart_retires_the_registration_first() {
    let mut rig = resumed("reboot");
    rig.until_state(State::Accepting);
    rig.world.reboot();
    rig.restart();
    rig.until("next", |rig| rig.world.count("start") == 2);
    rig.until_state(State::Accepting);
    assert_eq!(rig.world.count("remove"), 1);
}

#[test]
fn a_repository_that_is_not_private_or_not_listed_never_starts_anything() {
    type Change = fn(&mut Facts);
    let cases: [(&str, Change); 5] = [
        ("public", |w| w.visibility = Some("public")),
        ("internal", |w| w.visibility = Some("internal")),
        ("unknown", |w| w.visibility = None),
        ("other repository", |w| w.answered_id = Some(8)),
        ("other origin", |w| w.origin = OTHER_ORIGIN),
    ];
    for (name, change) in cases {
        let mut rig = resumed("refused");
        rig.world.with(change);
        rig.until_state(State::Blocked);
        assert_eq!(reason(&mut rig), Some(Reason::RepositoryRefused), "{name}");
        assert_eq!(rig.world.count("start") + rig.world.count("register"), 0);
    }
    // The check is repeated before every registration.
    let mut rig = resumed("turned-public");
    rig.world.with(|w| w.queued = 1);
    rig.until_state(State::Busy);
    rig.world.with(|w| w.visibility = Some("public"));
    rig.world.finish();
    rig.until_state(State::Blocked);
    assert_eq!(rig.world.count("register"), 1);
}

#[test]
fn a_repository_that_turns_public_during_the_start_is_not_registered() {
    let mut rig = resumed("public-start");
    rig.world.with(|w| w.public_after_start = true);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RepositoryRefused));
    assert_eq!(rig.world.count("start"), 1);
    assert_eq!(rig.world.count("register"), 0);
    assert!(rig.world.is_empty(0));
    assert_eq!(rig.world.with(|w| w.saved.failures), 0);

    // The question can stay open for a while. It is asked again each time.
    let mut rig = resumed("unknown-start");
    rig.until("started", |rig| rig.world.count("start") == 1);
    rig.world.with(|w| w.failing = "repository");
    for _ in 0..20 {
        rig.turn();
    }
    assert_eq!(reason(&mut rig), Some(Reason::GitHubUnavailable));
    assert_eq!(rig.world.count("register"), 0);
    rig.world.with(|w| w.failing = "");
    rig.until_state(State::Accepting);
    assert_eq!(rig.service().status().work_number, Some(1));
}

#[test]
fn a_repository_that_is_public_now_is_only_cleaned_up() {
    // Before the label was added.
    let mut rig = resumed("public-open");
    rig.until("registered", |rig| rig.world.count("register") == 1);
    rig.world.with(|w| w.visibility = Some("public"));
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RepositoryRefused));
    assert_eq!(rig.world.count("open"), 0);
    assert!(rig.world.is_empty(0));
    assert_eq!(rig.world.with(|w| w.saved.failures), 0);

    // While the runner accepts jobs, with and without one.
    for visibility in ["public", "internal"] {
        for busy in [false, true] {
            let mut rig = resumed("public-accepting");
            rig.world.with(|w| w.queued = u32::from(busy));
            let state = if busy { State::Busy } else { State::Accepting };
            rig.until_state(state);
            rig.world.with(|w| w.visibility = Some(visibility));
            rig.command(Command::Pause);
            for _ in 0..20 {
                rig.turn();
            }
            rig.world.finish();
            rig.until_state(State::Paused);
            assert!(rig.world.is_empty(0));
            assert_eq!(rig.world.count("close"), 1);
            assert_eq!(rig.world.count("remove"), usize::from(!busy));
            rig.command(Command::Resume);
            rig.until_state(State::Blocked);
            assert_eq!(rig.world.count("register"), 1);
        }
    }
}

#[test]
fn nothing_is_sent_for_a_repository_that_the_policy_does_not_list() {
    let other = Profile::new("x", 9, runnerlanes_guard::Destination::Native, "a", "b").unwrap();
    let mut rig = Rig::new("unlisted");
    rig.command(Command::Switch(other));
    rig.command(Command::Resume);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RepositoryRefused));
    assert_eq!(rig.turn(), Some(Turn::Rest));
    assert!(rig.world.with(|w| w.calls.is_empty()));

    // The adapter contacts another API.
    let mut rig = Rig::new("other-api");
    rig.world.with(|w| w.contacted = OTHER_ORIGIN);
    rig.command(Command::Resume);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RepositoryRefused));
    assert_eq!(rig.turn(), Some(Turn::Rest));
    assert!(rig.world.with(|w| w.calls.is_empty()));

    // It changes before the registration. The launcher ends, and only an
    // operator continues.
    let mut rig = resumed("moved-api");
    rig.world.with(|w| w.moves_after_start = true);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RepositoryRefused));
    assert!(rig.service().status().occupied);
    assert_eq!(rig.world.count("register"), 0);
    assert_eq!(rig.world.with(|w| w.processes[&1]), Process::Gone);
    rig.world
        .with(|w| (w.contacted, w.moves_after_start) = (ORIGIN, false));
    rig.restart();
    assert_eq!(rig.state(), State::Blocked);
    // Nothing was requested, so the slot does not need an answer from GitHub.
    rig.world.with(|w| w.offline = true);
    rig.command(Command::Resume);
    rig.until("returned", |rig| rig.world.is_empty(0));
    rig.world.with(|w| w.offline = false);
    rig.until_state(State::Accepting);
    assert_eq!(rig.service().status().work_number, Some(2));
    assert_eq!(rig.world.with(|w| w.areas.len()), 1);

    // The entry was deleted while a runner was registered.
    let mut rig = resumed("delisted");
    rig.until_state(State::Accepting);
    rig.world.with(|w| {
        w.allowed = vec![8];
        w.calls.clear();
    });
    for _ in 0..2 {
        rig.restart();
        rig.command(Command::Resume);
        rig.until_state(State::Blocked);
        assert_eq!(rig.turn(), Some(Turn::Rest));
        let status = rig.service().status();
        assert_eq!(status.reason, Some(Reason::RepositoryRefused));
        assert!(status.occupied);
        assert_eq!(status.admission, Admission::Unknown);
    }
    assert!(rig.world.with(|w| w.calls.iter().all(|c| c == "probe")));
    assert_eq!(rig.world.with(|w| w.runners.len()), 1);

    // The entry is back.
    rig.world.with(|w| w.allowed = vec![7, 8]);
    rig.restart();
    rig.command(Command::Resume);
    rig.until("next", |rig| rig.world.count("start") == 1);
    assert_eq!(rig.world.count("remove"), 1);

    // A contradiction that was found before stays the reason.
    rig.until_state(State::Accepting);
    rig.world.rename("someone-else");
    rig.until_state(State::Blocked);
    rig.world.with(|w| w.allowed = vec![8]);
    rig.restart();
    rig.command(Command::Resume);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RegistrationMismatch));
}

#[test]
fn an_unknown_registration_with_the_slots_name_is_left_alone() {
    let mut rig = Rig::new("stranger");
    rig.world.stranger(900, "rl-slot-a-7", 7);
    rig.command(Command::Resume);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::UnknownRegistration));
    rig.restart();
    assert_eq!(rig.turn(), Some(Turn::Rest));
    assert_eq!(rig.world.with(|w| w.runners.len()), 1);
    assert_eq!(rig.world.count("start") + rig.world.count("remove"), 0);

    // An operator removed it.
    rig.world.with(|w| w.runners.clear());
    rig.command(Command::Resume);
    rig.until_state(State::Accepting);
}

#[test]
fn other_runners_of_the_repository_do_not_matter() {
    let mut rig = Rig::new("others");
    let names = ["rl-slot-a-", "rl-slot-a-b-1", "rl-slot-1", "x-rl-slot-a-1"];
    for (id, name) in (900..).zip(names) {
        rig.world.stranger(id, name, 7);
    }
    rig.command(Command::Resume);
    rig.until_state(State::Accepting);
    rig.command(Command::Pause);
    rig.until_state(State::Paused);
    assert_eq!(rig.world.with(|w| w.runners.len()), names.len());
}

#[test]
fn another_registration_under_the_recorded_name_is_not_removed() {
    let mut rig = resumed("replaced");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.runners.clear());
    rig.world.stranger(900, "rl-slot-a-1", 7);
    rig.world.reboot();
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RegistrationMismatch));
    for _ in 0..20 {
        rig.turn();
    }
    // A retry looks again and comes to the same result.
    rig.command(Command::Resume);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RegistrationMismatch));
    assert_eq!(rig.world.count("remove"), 0);
    assert!(rig.world.with(|w| w.runners.contains_key(&900)));
}

#[test]
fn a_registration_with_another_name_keeps_its_label() {
    let blocked = |test: &str| {
        let mut rig = resumed(test);
        rig.until_state(State::Accepting);
        rig.world.rename("someone-else");
        rig.until_state(State::Blocked);
        assert_eq!(reason(&mut rig), Some(Reason::RegistrationMismatch));
        assert_eq!(rig.service().status().admission, Admission::Unknown);
        rig
    };
    let settle = |rig: &mut Rig| {
        for _ in 0..30 {
            rig.turn();
        }
        assert_eq!(rig.state(), State::Blocked);
        assert_eq!(reason(rig), Some(Reason::RegistrationMismatch));
        assert_eq!(rig.turn(), Some(Turn::Rest));
        assert_eq!(rig.world.count("close") + rig.world.count("remove"), 0);
    };
    // With and without a restart, and while the worker cannot be proved.
    for liveness in [None, Some(Liveness::Unknown)] {
        for restart in [false, true] {
            let mut rig = blocked("renamed");
            settle(&mut rig);
            rig.world.with(|w| w.liveness = liveness);
            rig.command(Command::Resume);
            if restart {
                rig.restart();
            }
            settle(&mut rig);
            rig.restart();
            settle(&mut rig);
        }
    }

    // The reason stays if GitHub cannot be asked again.
    let mut rig = blocked("renamed-offline");
    rig.world.with(|w| {
        w.liveness = Some(Liveness::Unknown);
        w.offline = true;
    });
    rig.command(Command::Resume);
    settle(&mut rig);

    // The name is right again. Only an operator continues.
    let mut rig = blocked("renamed-back");
    rig.world.rename("rl-slot-a-1");
    settle(&mut rig);
    rig.command(Command::Resume);
    rig.until("label removed", |rig| rig.world.count("close") == 1);
    assert_eq!(rig.world.count("remove"), 0);
    rig.until("next", |rig| rig.world.count("start") == 2);
}

#[test]
fn a_process_with_another_identity_is_not_the_worker() {
    let mut rig = resumed("identity");
    rig.until_state(State::Accepting);
    rig.world
        .with(|w| w.identities.insert(1, "boot-2:1".into()));
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::UnknownWorker));
    assert!(rig.service().status().occupied);
}

#[test]
fn an_unprovable_worker_closes_admission_and_nothing_else() {
    let mut rig = resumed("unprovable");
    rig.until_state(State::Accepting);
    rig.restart();
    rig.world.with(|w| w.liveness = Some(Liveness::Unknown));
    rig.until("label removed", |rig| rig.world.count("close") == 1);
    assert_eq!(rig.state(), State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::UnknownWorker));
    assert_eq!(rig.turn(), Some(Turn::Rest));
    let status = rig.service().status();
    assert!(status.occupied);
    assert_eq!(status.admission, Admission::Closed);

    rig.command(Command::Resume);
    rig.until_state(State::Blocked);
    assert_eq!(rig.world.count("remove") + rig.world.count("clean"), 0);
    assert_eq!(rig.world.count("start"), 1);

    // The evidence is back.
    rig.world.with(|w| w.liveness = None);
    rig.command(Command::Resume);
    rig.until_state(State::Accepting);
}

#[test]
fn an_existing_work_area_is_not_touched() {
    let mut rig = Rig::new("area");
    rig.world.with(|w| w.areas.insert(1));
    rig.command(Command::Resume);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::WorkAreaExists));
    assert!(!rig.service().status().occupied);
    assert_eq!(rig.world.count("clean") + rig.world.count("register"), 0);
    rig.command(Command::Resume);
    rig.until_state(State::Accepting);
    assert_eq!(rig.service().status().work_number, Some(2));
    assert!(rig.world.with(|w| w.areas.contains(&1)));
}

#[test]
fn failed_attempts_wait_longer_and_then_block() {
    type Change = fn(&mut Facts);
    let cases: [(&str, Change); 4] = [
        ("exit", |w| w.exits_early = true),
        ("pipe", |w| w.broken_pipe = true),
        ("name", |w| {
            w.register = vec![RegisterError::NameTaken; 5].into()
        }),
        ("start", |w| w.start = vec![StartError::Failed; 5].into()),
    ];
    for (name, change) in cases {
        let mut rig = resumed("budget");
        rig.world.with(change);
        let mut waits = Vec::new();
        for failures in 1..=5 {
            rig.until("failure", |rig| {
                rig.world.with(|w| w.saved.failures) == failures
            });
            if failures < 5 {
                assert_eq!(rig.state(), State::Waiting);
                // A restart does not forget the budget or shorten the wait.
                rig.restart();
                match rig.turn() {
                    Some(Turn::Wait(time)) => waits.push(time),
                    other => panic!("{name}: {other:?}"),
                }
            }
        }
        assert_eq!(waits, [5, 10, 20, 40].map(secs), "{name}");
        assert_eq!(rig.state(), State::Blocked);
        assert_eq!(reason(&mut rig), Some(Reason::TooManyFailures));
        assert_eq!(rig.world.with(|w| w.saved.next_number), 6);
        assert!(rig.world.is_empty(0), "{name}");
        rig.world
            .with(|w| (w.exits_early, w.broken_pipe) = (false, false));
        rig.command(Command::Resume);
        rig.until_state(State::Accepting);
    }
}

#[test]
fn short_jobs_that_were_never_seen_busy_do_not_use_the_budget() {
    let mut rig = resumed("short");
    for served in 1..=10 {
        rig.until_state(State::Accepting);
        rig.world.with(|w| w.queued = 1);
        rig.world.assign();
        rig.world.finish();
        assert_eq!(rig.world.with(|w| w.served), served);
        rig.until("released", |rig| {
            !rig.service.as_ref().unwrap().status().occupied
        });
        assert_eq!(rig.world.with(|w| w.saved.failures), 0);
    }
}

#[test]
fn a_requested_wait_is_longer_than_the_usual_one() {
    let mut rig = resumed("limited");
    let error = RegisterError::NotCreated {
        retry_after: Some(secs(900)),
    };
    rig.world.with(|w| w.register.push_back(error));
    rig.until_state(State::Waiting);
    match rig.turn() {
        Some(Turn::Wait(time)) => assert!(time > secs(800), "{time:?}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_lost_answer_keeps_the_slot_until_the_name_is_gone() {
    // The registration was created, and its ID is unknown.
    let mut rig = resumed("lost");
    rig.world.with(|w| w.lose_answer = true);
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::UnconfirmedRegistration)
    });
    assert!(rig.service().status().occupied);
    assert!(rig.world.with(|w| w.processes[&1]) == Process::Gone);
    // An incomplete listing proves nothing.
    rig.world.with(|w| {
        w.runners.clear();
        w.failing = "list";
    });
    for _ in 0..50 {
        rig.turn();
    }
    assert!(rig.service().status().occupied);
    rig.world.with(|w| w.failing = "");
    rig.until_state(State::Accepting);
    assert_eq!(rig.world.count("remove"), 0);
    assert_eq!(rig.service().status().work_number, Some(2));
}

#[test]
fn not_found_alone_does_not_free_the_slot() {
    let mut rig = resumed("hidden");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.hidden = true);
    rig.world.reboot();
    rig.restart();
    for _ in 0..50 {
        rig.turn();
    }
    // The listing still has the runner.
    assert_eq!(rig.state(), State::Retiring);
    assert!(rig.service().status().occupied);
    assert_eq!(reason(&mut rig), Some(Reason::AnswersDisagree));
    assert_eq!(rig.world.count("start"), 1);
    rig.world.with(|w| w.hidden = false);
    rig.until("next", |rig| rig.world.count("start") == 2);
    assert_ne!(reason(&mut rig), Some(Reason::AnswersDisagree));
}

#[test]
fn an_accepted_removal_does_not_free_the_slot() {
    let mut rig = resumed("accepted");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.delay_removal = true);
    rig.world.reboot();
    rig.until("removal", |rig| rig.world.count("remove") == 1);
    let before = rig.world.with(|w| w.now);
    rig.until("repeated", |rig| rig.world.count("remove") == 4);
    // It is repeated at the usual pace and not in a tight loop.
    assert!(rig.world.with(|w| w.now) >= before + secs(15));
    assert!(rig.service().status().occupied);
    assert_eq!(rig.world.count("start"), 1);
    rig.world.with(|w| w.delay_removal = false);
    rig.until("next", |rig| rig.world.count("start") == 2);
}

#[test]
fn an_outage_neither_frees_the_slot_nor_confirms_a_pause() {
    let mut rig = resumed("outage");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.offline = true);
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::GitHubUnavailable)
    });
    assert_eq!(rig.service().status().admission, Admission::Unknown);
    rig.command(Command::Pause);
    for _ in 0..200 {
        rig.turn();
    }
    let status = rig.service().status();
    assert_eq!(status.state, State::Draining);
    assert_eq!(status.admission, Admission::Unknown);
    rig.world.with(|w| w.offline = false);
    rig.until_state(State::Paused);
    assert!(rig.world.is_empty(0));
}

#[test]
fn an_outage_before_a_registration_waits_without_using_the_budget() {
    let mut rig = resumed("offline");
    rig.world.with(|w| w.offline = true);
    let mut waits = Vec::new();
    while waits.len() < 9 {
        if let Some(Turn::Wait(time)) = rig.turn() {
            waits.push(time.as_secs());
        }
    }
    assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
    assert_eq!(rig.world.with(|w| w.saved.failures), 0);
    assert_eq!(rig.world.count("start"), 0);
    rig.world.with(|w| w.offline = false);
    rig.until_state(State::Accepting);
}

#[test]
fn an_outage_before_the_request_does_not_hold_the_slot() {
    let waiting = |test: &str| {
        let mut rig = resumed(test);
        rig.until("started", |rig| rig.world.count("start") == 1);
        rig.world.with(|w| w.offline = true);
        for _ in 0..10 {
            rig.turn();
        }
        assert_eq!(rig.state(), State::Preparing);
        assert_eq!(rig.world.count("register"), 0);
        rig
    };
    let mut rig = waiting("outage-pause");
    rig.command(Command::Pause);
    rig.until_state(State::Paused);
    assert!(rig.world.is_empty(0));

    let mut rig = waiting("outage-switch");
    rig.command(Command::Switch(guest()));
    rig.until("switched", |rig| {
        rig.world.with(|w| w.saved.profile.clone()) == guest()
    });
    assert!(rig.world.is_empty(0));
    assert_eq!(rig.world.with(|w| w.saved.failures), 0);
    rig.world.with(|w| w.offline = false);
    rig.until_state(State::Accepting);

    // The record alone cannot exclude a request.
    let mut rig = waiting("outage-restart");
    rig.restart();
    rig.command(Command::Pause);
    for _ in 0..50 {
        rig.turn();
    }
    assert_eq!(rig.state(), State::Retiring);
    assert!(rig.service().status().occupied);
    rig.world.with(|w| w.offline = false);
    rig.until_state(State::Paused);

    // A request was sent, and its answer was lost.
    let mut rig = resumed("outage-requested");
    rig.world.with(|w| w.lose_answer = true);
    rig.until("requested", |rig| rig.world.count("register") == 1);
    rig.world.with(|w| w.offline = true);
    rig.command(Command::Pause);
    for _ in 0..50 {
        rig.turn();
    }
    assert!(rig.service().status().occupied);
    rig.world.with(|w| w.offline = false);
    for _ in 0..50 {
        rig.turn();
    }
    assert!(rig.service().status().occupied);
    rig.world.with(|w| w.runners.clear());
    rig.until_state(State::Paused);
}

#[test]
fn a_job_that_arrives_before_the_label_is_gone_is_seen() {
    for late in [false, true] {
        let mut rig = resumed("between");
        rig.until_state(State::Accepting);
        rig.world.rename("someone-else");
        rig.until_state(State::Blocked);
        rig.world.rename("rl-slot-a-1");
        rig.world.with(|w| {
            w.assign_late = late;
            w.calls.clear();
        });
        rig.command(Command::Resume);
        for _ in 0..50 {
            if rig.world.count("remove") == 0 {
                rig.turn();
            }
        }
        let calls = rig.world.with(|w| w.calls.clone());
        let calls: Vec<&str> = calls.iter().map(String::as_str).collect();
        assert_eq!(calls[..4], ["probe", "inspect", "close", "inspect"]);
        assert_eq!(rig.world.count("remove"), usize::from(!late));
        assert!(!late || rig.state() == State::Draining);
    }
}

#[test]
fn conditions_that_end_by_themselves_are_reported_and_keep_the_slot() {
    // The registration is gone, and the worker does not exit.
    let mut rig = resumed("lingers");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.runners.clear());
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::WorkerLingers)
    });
    assert!(rig.service().status().occupied);
    rig.world.reboot();
    rig.until("next", |rig| rig.world.count("start") == 2);

    // A launcher without a configuration does not exit.
    let mut rig = resumed("launcher");
    rig.world.with(|w| {
        w.exit_time = DAY;
        w.register.push_back(RegisterError::NameTaken);
    });
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::WorkerLingers)
    });
    let status = rig.service().status();
    assert_eq!((status.state, status.occupied), (State::Retiring, true));
    assert_eq!(rig.world.count("clean") + rig.world.count("list"), 1);
    rig.world.with(|w| w.exit_time = Duration::ZERO);
    rig.world.reboot();
    rig.until_state(State::Accepting);

    // The worker is gone, and GitHub still reports its job.
    let mut rig = resumed("still-busy");
    rig.world.with(|w| w.queued = 1);
    rig.until_state(State::Busy);
    rig.world.reboot();
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::RegistrationBusy)
    });
    for _ in 0..50 {
        rig.turn();
    }
    assert_eq!(rig.world.count("remove"), 0);
    rig.world.with(|w| w.runners.clear());
    rig.until("next", |rig| rig.world.count("start") == 2);

    // The work area cannot be deleted.
    let mut rig = resumed("dirty");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.clean_fails = true);
    rig.command(Command::Pause);
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::CleanupFailed)
    });
    assert!(rig.service().status().occupied);
    rig.world.with(|w| w.clean_fails = false);
    rig.until_state(State::Paused);
}

#[test]
fn nothing_happens_while_the_record_cannot_be_saved() {
    let mut rig = resumed("disk");
    rig.until("started", |rig| rig.world.count("start") == 1);
    let calls = rig.world.with(|w| {
        w.save_fails = true;
        w.calls.len()
    });
    // At most the action that was already saved runs.
    for _ in 0..10 {
        let _ = rig.service().turn();
    }
    assert_eq!(rig.service().turn(), Err(DiskFull));
    // A registration reads the repository first.
    assert!(rig.world.with(|w| w.calls.len()) <= calls + 2);
    rig.world.with(|w| w.save_fails = false);
    rig.until_state(State::Accepting);
}

#[test]
fn a_late_retry_of_a_save_does_not_register_with_an_old_answer() {
    let mut rig = resumed("old-answer");
    rig.turn();
    rig.world.with(|w| w.save_fails = true);
    assert_eq!(rig.service().turn(), Err(DiskFull));
    assert_eq!(rig.world.count("repository"), 1);
    rig.world.with(|w| {
        w.save_fails = false;
        w.visibility = Some("public");
    });
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::RepositoryRefused));
    assert_eq!(rig.world.count("start"), 0);
}

#[test]
fn the_loop_follows_commands_and_ends_with_its_senders() {
    let mut rig = Rig::new("loop");
    let (sender, receiver) = std::sync::mpsc::channel();
    sender.send(Command::Resume).unwrap();
    sender.send(Command::Switch(guest())).unwrap();
    sender.send(Command::Pause).unwrap();
    let waiting = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        drop(sender);
    });
    rig.service().serve(&receiver).unwrap();
    waiting.join().unwrap();
    rig.world.with(|w| {
        assert!(w.saved.paused);
        assert_eq!(w.saved.profile, guest());
    });
}

#[test]
fn profiles_and_slots_refuse_unsafe_text() {
    use runnerlanes_guard::Destination::Native;
    let profile =
        |name, id, purpose, acceptance| Profile::new(name, id, Native, purpose, acceptance);
    assert_eq!(profile("", 7, "a", "b"), Err(Invalid::ProfileName));
    assert_eq!(profile("a,b", 7, "a", "b"), Err(Invalid::ProfileName));
    assert_eq!(profile("p", 0, "a", "b"), Err(Invalid::Repository));
    assert_eq!(profile("p", 7, "a\n", "b"), Err(Invalid::Label));
    assert_eq!(profile("p", 7, "a", ""), Err(Invalid::Label));
    assert_eq!(profile("p", 7, "Open", "open"), Err(Invalid::EqualLabels));
    for slot in ["", "Slot", "a b", "a=b", &"a".repeat(41)] {
        assert_eq!(Record::first(slot, native()), Err(Invalid::Slot));
    }
    for id in ["", "-", "a b", "a\nb", &"a".repeat(201)] {
        assert_eq!(WorkerId::new(id), None);
    }
}

#[test]
fn a_start_that_was_not_confirmed_leaves_an_existing_work_area() {
    // An outdated record offers a number again. The start that would notice the
    // existing area does not happen.
    type Interrupt = fn(&mut Rig);
    let cases: [(&str, Interrupt); 4] = [
        ("pause", |rig| {
            rig.command(Command::Pause);
            rig.command(Command::Resume);
        }),
        ("switch", |rig| rig.command(Command::Switch(guest()))),
        ("restart", |rig| rig.restart()),
        ("failed start", |rig| {
            rig.world.with(|w| w.start.push_back(StartError::Failed));
        }),
    ];
    for (name, interrupt) in cases {
        let mut rig = Rig::new("foreign-area");
        rig.world.with(|w| w.areas.insert(1));
        rig.command(Command::Resume);
        rig.until("reserved", |rig| {
            rig.world.with(|w| w.saved.work().is_some())
        });
        interrupt(&mut rig);
        rig.until_state(State::Accepting);
        assert_eq!(rig.service().status().work_number, Some(2), "{name}");
        assert_eq!(rig.world.count("clean"), 0, "{name}");
        assert!(rig.world.with(|w| w.areas.contains(&1)), "{name}");
    }
}

#[test]
fn a_call_that_keeps_failing_waits_longer_even_if_others_succeed() {
    let waits = |rig: &mut Rig, name: &str| {
        let mut times = Vec::new();
        while times.len() < 5 {
            let before = rig.world.count(name);
            rig.until("call", |rig| rig.world.count(name) > before);
            times.push(rig.world.with(|w| w.now.as_secs()));
        }
        times.windows(2).map(|t| t[1] - t[0]).collect::<Vec<_>>()
    };
    let mut rig = resumed("only-check");
    rig.world.with(|w| w.failing = "repository");
    assert_eq!(waits(&mut rig, "repository"), [5, 10, 20, 40]);

    let mut rig = resumed("only-remove");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.failing = "remove");
    rig.command(Command::Pause);
    assert_eq!(waits(&mut rig, "remove"), [5, 10, 20, 40]);
    assert_eq!(reason(&mut rig), Some(Reason::GitHubUnavailable));
    // A job arrives, and GitHub answers about it.
    rig.world
        .with(|w| w.runners.values_mut().for_each(|r| r.busy = true));
    rig.until("answered", |rig| {
        rig.service.as_ref().unwrap().status().reason.is_none()
    });
    rig.world.finish();
    rig.until_state(State::Paused);

    let mut rig = resumed("asked-to-wait");
    rig.world.with(|w| {
        w.failing = "repository";
        w.retry_after = Some(secs(900));
    });
    assert_eq!(waits(&mut rig, "repository")[0], 900);
}

#[test]
fn an_answer_without_a_runner_id_is_a_lost_answer() {
    let mut rig = resumed("zero");
    rig.world.with(|w| w.zero_id = true);
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::UnconfirmedRegistration)
    });
    assert_eq!(rig.world.with(|w| w.processes[&1]), Process::Gone);
}

#[test]
fn commands_during_a_block_apply_after_it() {
    let mut rig = resumed("blocked-commands");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.liveness = Some(Liveness::Unknown));
    rig.until_state(State::Blocked);
    rig.command(Command::Switch(guest()));
    rig.command(Command::Pause);
    for _ in 0..20 {
        rig.turn();
    }
    assert_eq!(rig.state(), State::Blocked);
    assert_eq!(rig.world.count("remove"), 0);
    assert_ne!(rig.world.with(|w| w.saved.profile.clone()), guest());
    rig.world.with(|w| w.liveness = None);
    rig.command(Command::Resume);
    rig.until("next", |rig| rig.world.count("start") == 2);
    assert_eq!(rig.world.with(|w| w.saved.profile.clone()), guest());
}

#[test]
fn an_unprovable_worker_blocks_in_every_stage() {
    for turns in 0..30 {
        let mut rig = resumed("unknown-stages");
        for _ in 0..turns {
            rig.turn();
        }
        rig.world.with(|w| w.liveness = Some(Liveness::Unknown));
        if turns % 2 == 1 {
            rig.command(Command::Pause);
        }
        let removed = rig.world.count("remove");
        for _ in 0..200 {
            rig.turn();
        }
        let idle = turns % 2 == 1 && rig.world.count("start") == 0;
        if !idle || rig.world.with(|w| w.saved.work().is_some()) {
            assert_eq!(rig.state(), State::Blocked, "after {turns} turns");
        }
        assert_eq!(rig.world.count("remove"), removed);
        assert_eq!(rig.world.count("clean"), 0);
        assert!(rig.world.count("start") <= 1);
    }
}

#[test]
fn a_command_whose_save_failed_still_applies() {
    let mut rig = Rig::new("unsaved-command");
    rig.turn();
    rig.world.with(|w| w.save_fails = true);
    assert_eq!(rig.service().command(Command::Resume), Err(DiskFull));
    assert!(rig.world.with(|w| w.saved.paused && w.calls.is_empty()));
    rig.world.with(|w| w.save_fails = false);
    rig.until_state(State::Accepting);
}

#[test]
fn a_new_profile_starts_with_its_own_budget() {
    let mut rig = resumed("new-budget");
    rig.world.with(|w| w.exits_early = true);
    rig.until("failures", |rig| rig.world.with(|w| w.saved.failures) == 4);
    rig.command(Command::Switch(guest()));
    assert_eq!(rig.world.with(|w| w.saved.failures), 0);
    rig.until("failure", |rig| rig.world.with(|w| w.saved.failures) == 1);
    assert_eq!(rig.state(), State::Waiting);
}

#[test]
fn a_missing_registration_is_not_shown_as_open() {
    let mut rig = resumed("missing");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.runners.clear());
    for _ in 0..5 {
        rig.turn();
    }
    assert_eq!(rig.service().status().admission, Admission::Unknown);
}

fn now(rig: &Rig) -> u64 {
    rig.world.with(|w| w.now.as_secs())
}

#[test]
fn a_label_that_cannot_be_added_ends_the_attempt() {
    // GitHub refuses it for good.
    let mut rig = resumed("refused-label");
    rig.world.with(|w| w.refused = "open");
    for failures in 1..=5 {
        rig.until("failure", |rig| {
            rig.world.with(|w| w.saved.failures) == failures
        });
        assert_eq!(rig.world.count("open"), failures as usize);
        if failures < 5 {
            assert_eq!(rig.state(), State::Waiting);
            assert_eq!(reason(&mut rig), Some(Reason::LabelFailed));
        }
    }
    assert_eq!(reason(&mut rig), Some(Reason::TooManyFailures));
    assert!(rig.world.is_empty(0));
    rig.world.with(|w| w.refused = "");
    rig.command(Command::Resume);
    rig.until_state(State::Accepting);
    assert_eq!(reason(&mut rig), None);

    // It only fails for now, and this lasts too long.
    for name in ["open", "repository"] {
        let mut rig = resumed("failing-label");
        rig.until("registered", |rig| rig.world.count("register") == 1);
        rig.world.with(|w| w.failing = name);
        let before = rig.world.count(name);
        rig.until("first", |rig| rig.world.count(name) > before);
        let first = now(&rig);
        rig.until_state(State::Draining);
        assert_eq!(now(&rig) - first, 300, "{name}");
        assert_eq!(reason(&mut rig), Some(Reason::LabelFailed));
        rig.until("released", |rig| rig.world.with(|w| w.saved.failures) == 1);
        assert!(rig.world.is_empty(0));
    }

    // It fails once.
    let mut rig = resumed("late-label");
    rig.world.with(|w| w.failing = "open");
    rig.until("tried", |rig| rig.world.count("open") == 1);
    rig.world.with(|w| w.failing = "");
    rig.until_state(State::Accepting);
    assert_eq!(rig.world.with(|w| w.saved.failures), 0);
}

fn github_calls(rig: &Rig) -> usize {
    let names = ["repository", "list", "inspect", "open", "close", "remove"];
    names.iter().map(|name| rig.world.count(name)).sum()
}

#[test]
fn a_label_that_cannot_be_removed_does_not_hold_the_slot() {
    type Change = fn(&mut Facts);
    let cases: [Change; 2] = [|w| w.failing = "close", |w| w.refused = "close"];
    for change in cases {
        // An idle runner goes away with its label.
        let mut rig = resumed("stuck-label");
        rig.until_state(State::Accepting);
        rig.world.with(change);
        rig.command(Command::Pause);
        rig.until_state(State::Paused);
        assert!(rig.world.is_empty(0));
        rig.command(Command::Resume);
        rig.until_state(State::Accepting);
        rig.command(Command::Switch(guest()));
        rig.until_state(State::Accepting);
        assert_eq!(rig.world.with(|w| w.saved.profile.clone()), guest());

        // A job finishes first.
        rig.world.with(|w| w.queued = 1);
        rig.until_state(State::Busy);
        let removed = rig.world.count("remove");
        let closed = rig.world.count("close");
        let start = now(&rig);
        rig.command(Command::Pause);
        while now(&rig) < start + 200 {
            rig.turn();
        }
        let status = rig.service().status();
        assert_eq!(status.state, State::Draining);
        assert_eq!(status.admission, Admission::Unknown);
        assert_eq!(status.reason, Some(Reason::LabelFailed));
        assert_eq!(rig.world.count("remove"), removed);
        // After 0, 5, 15, 35, 75 and 155 seconds.
        assert_eq!(rig.world.count("close"), closed + 6);
        rig.world.finish();
        rig.until_state(State::Paused);
        assert_eq!(reason(&mut rig), None);
    }
}

#[test]
fn a_long_wait_for_the_label_does_not_hold_an_idle_runner() {
    let stuck = |test: &str| {
        let mut rig = resumed(test);
        rig.until_state(State::Accepting);
        rig.world.with(|w| {
            w.failing = "close";
            w.retry_after = Some(secs(900));
        });
        rig
    };
    // Nothing is sent before the time that GitHub asked for.
    let quiet = |rig: &mut Rig| {
        let closed = rig.world.count("close");
        rig.until("refused", |rig| rig.world.count("close") > closed);
        let (calls, start) = (github_calls(rig), now(rig));
        while now(rig) < start + 900 {
            assert_eq!(github_calls(rig), calls);
            rig.turn();
        }
    };
    let mut rig = stuck("long-pause");
    // The worker takes a while to exit after the removal.
    rig.world.with(|w| w.exit_time = secs(30));
    rig.command(Command::Pause);
    let start = now(&rig);
    quiet(&mut rig);
    rig.until_state(State::Paused);
    assert!(rig.world.is_empty(0));
    assert!(now(&rig) < start + 1000);

    let mut rig = stuck("long-switch");
    rig.command(Command::Switch(guest()));
    quiet(&mut rig);
    rig.until_state(State::Accepting);
    assert_eq!(rig.world.with(|w| w.saved.profile.clone()), guest());

    // A busy runner stays, and both the runner and the label are tried again.
    let mut rig = stuck("long-busy");
    rig.world.with(|w| w.queued = 1);
    rig.until_state(State::Busy);
    rig.command(Command::Pause);
    for _ in 0..3 {
        quiet(&mut rig);
        let looked = rig.world.count("inspect");
        rig.until("looked", |rig| rig.world.count("inspect") > looked);
        assert_eq!(rig.state(), State::Draining);
    }
    assert_eq!(rig.world.count("remove"), 0);
    // The job ends while GitHub wants no call.
    let closed = rig.world.count("close");
    rig.until("refused", |rig| rig.world.count("close") > closed);
    let (calls, start) = (github_calls(&rig), now(&rig));
    rig.world.finish();
    while now(&rig) < start + 900 {
        assert_eq!(github_calls(&rig), calls);
        rig.turn();
    }
    rig.until_state(State::Paused);
    assert_eq!(rig.world.with(|w| w.served), 1);
}

/// Turns until `end` in which GitHub is not called and the status says why.
fn no_call_before(rig: &mut Rig, end: u64, reason: Reason) {
    let calls = github_calls(rig);
    while now(rig) < end {
        assert_eq!(github_calls(rig), calls, "at {}", now(rig));
        assert_eq!(rig.status().reason, Some(reason), "at {}", now(rig));
        rig.turn();
    }
}

#[test]
fn a_change_of_the_state_keeps_the_wait_that_github_asked_for() {
    let unavailable = Reason::GitHubUnavailable;
    let refused = |test: &str, call: &'static str| {
        let mut rig = resumed(test);
        if call == "close" {
            rig.until_state(State::Accepting);
            rig.command(Command::Pause);
        }
        rig.world.with(|w| {
            w.failing = call;
            w.retry_after = Some(secs(900));
        });
        rig.until("refused", |rig| rig.world.count(call) == 1);
        let end = now(&rig) + 900;
        (rig, end)
    };

    // The worker cannot be identified, and the slot blocks.
    let (mut rig, end) = refused("wait-block", "close");
    rig.world.with(|w| w.liveness = Some(Liveness::Unknown));
    rig.until_state(State::Blocked);
    assert!(now(&rig) < end);
    no_call_before(&mut rig, end, Reason::UnknownWorker);
    rig.until("tried again", |rig| rig.world.count("close") == 2);

    // An operator continues.
    let (mut rig, end) = refused("wait-resume", "close");
    rig.world.with(|w| w.liveness = Some(Liveness::Unknown));
    rig.until_state(State::Blocked);
    rig.world.with(|w| (w.liveness, w.failing) = (None, ""));
    rig.command(Command::Resume);
    assert!(now(&rig) < end);
    no_call_before(&mut rig, end, unavailable);
    rig.until("answered", |rig| rig.status().reason.is_none());
    assert_eq!(rig.state(), State::Draining);
    rig.until_state(State::Accepting);

    // The answer to the registration is lost.
    let mut rig = resumed("wait-register");
    rig.world.with(|w| {
        w.lose_answer = true;
        w.retry_after = Some(secs(900));
    });
    rig.until("lost", |rig| rig.world.count("register") == 1);
    let end = now(&rig) + 900;
    no_call_before(&mut rig, end, unavailable);
    rig.world.with(|w| w.runners.clear());
    rig.until("answered", |rig| rig.status().reason.is_none());
    rig.until_state(State::Accepting);

    // The worker ends after the supervisor gave up on the label.
    let (mut rig, end) = refused("wait-open", "open");
    no_call_before(&mut rig, end, unavailable);
    rig.until("given up", |rig| rig.world.count("open") == 2);
    let end = now(&rig) + 900;
    assert_eq!(rig.state(), State::Draining);
    rig.world.reboot();
    no_call_before(&mut rig, end, unavailable);
    assert_eq!(rig.state(), State::Retiring);
    rig.world.with(|w| w.failing = "");
    rig.until_state(State::Accepting);
}

#[test]
fn a_wait_for_github_does_not_delay_work_on_this_machine() {
    // GitHub created nothing. The work area goes away at once.
    let mut rig = resumed("local-refused");
    let retry_after = Some(secs(900));
    rig.world.with(|w| {
        w.register
            .push_back(RegisterError::NotCreated { retry_after })
    });
    rig.until("refused", |rig| rig.world.count("register") == 1);
    let start = now(&rig);
    rig.until("cleaned", |rig| rig.world.is_empty(0));
    assert!(now(&rig) < start + 30);
    assert_eq!(rig.state(), State::Waiting);
    no_call_before(&mut rig, start + 900, Reason::GitHubUnavailable);
    rig.until("answered", |rig| rig.status().reason.is_none());
    rig.until_state(State::Accepting);

    // The same wait, and the slot is paused and resumed meanwhile.
    let mut rig = resumed("local-paused");
    rig.until("started", |rig| rig.world.count("start") == 1);
    rig.world
        .with(|w| (w.offline, w.retry_after) = (true, retry_after));
    let asked = rig.world.count("repository");
    rig.until("asked again", |rig| rig.world.count("repository") > asked);
    let start = now(&rig);
    rig.command(Command::Pause);
    rig.until_state(State::Paused);
    assert!(rig.world.is_empty(0));
    assert!(now(&rig) < start + 30);
    rig.world.with(|w| w.offline = false);
    rig.command(Command::Resume);
    // Nothing else shows why the slot is ready and does nothing.
    assert_eq!(rig.state(), State::Ready);
    no_call_before(&mut rig, start + 900, Reason::GitHubUnavailable);
    rig.until("answered", |rig| rig.status().reason.is_none());
    assert_eq!(rig.state(), State::Ready);
    rig.until_state(State::Accepting);

    // GitHub answers after the wait. What follows is no fault of the connection.
    let mut rig = resumed("local-answered");
    rig.until("started", |rig| rig.world.count("start") == 1);
    rig.world
        .with(|w| (w.offline, w.retry_after) = (true, retry_after));
    let asked = rig.world.count("repository");
    rig.until("asked again", |rig| rig.world.count("repository") > asked);
    rig.world.with(|w| {
        w.offline = false;
        w.register.push_back(RegisterError::NameTaken);
    });
    rig.until_state(State::Waiting);
    assert_eq!(rig.status().reason, None);

    // A failed cleanup still waits between its tries.
    let mut rig = resumed("local-cleanup");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.clean_fails = true);
    rig.command(Command::Pause);
    rig.until("failed", |rig| rig.world.count("clean") == 1);
    let start = now(&rig);
    rig.until("tried again", |rig| rig.world.count("clean") == 2);
    assert_eq!(now(&rig), start + 300);
}

#[test]
fn a_wait_without_an_end_is_only_a_wait() {
    for call in ["list", "repository", "open", "close", "remove", "inspect"] {
        let mut rig = resumed("endless");
        if call == "close" || call == "remove" {
            rig.until_state(State::Accepting);
            rig.command(Command::Pause);
        }
        rig.world.with(|w| {
            w.now += secs(10);
            w.failing = call;
            w.retry_after = Some(Duration::MAX);
        });
        rig.until("refused", |rig| rig.world.count(call) > 0);
        let calls = github_calls(&rig);
        for _ in 0..20 {
            let turn = rig.service().turn().unwrap();
            if let Turn::Wait(time) = turn {
                rig.world.with(|w| w.now += time.min(secs(5)));
            }
        }
        assert_eq!(github_calls(&rig), calls, "{call}");
    }
}

#[test]
fn a_failing_removal_and_a_failing_label_take_turns() {
    type Change = fn(&mut Facts);
    let cases: [Change; 3] = [
        // The removal fails, and GitHub asks for a long wait.
        |w| (w.failing, w.refused) = ("remove", "close"),
        // The removal is accepted and has no effect.
        |w| (w.failing, w.delay_removal) = ("close", true),
        // The runner cannot be seen.
        |w| (w.failing, w.refused) = ("inspect", "close"),
    ];
    for (case, change) in cases.into_iter().enumerate() {
        let mut rig = resumed("turns");
        rig.until_state(State::Accepting);
        rig.world.with(change);
        rig.world.with(|w| w.retry_after = Some(secs(900)));
        rig.command(Command::Pause);
        let start = now(&rig);
        while now(&rig) < start + 9000 {
            rig.turn();
        }
        let count = |name| rig.world.count(name);
        assert!(count("close") >= 4, "{case}");
        assert!(case == 2 || count("remove") >= 4, "{case}");
        // No call repeats without a wait.
        assert!(github_calls(&rig) < 100, "{case}");
        rig.world.with(|w| {
            (w.failing, w.refused) = ("", "");
            w.delay_removal = false;
        });
        rig.until_state(State::Paused);
        assert!(rig.world.is_empty(0), "{case}");
    }
}

#[test]
fn a_lost_answer_about_a_change_is_settled_by_looking_again() {
    for name in ["open", "close", "remove"] {
        let mut rig = resumed("unanswered");
        rig.world.with(|w| w.unanswered = name);
        rig.until_state(State::Accepting);
        rig.command(Command::Pause);
        rig.until_state(State::Paused);
        assert!(rig.world.is_empty(0), "{name}");
        assert_eq!(rig.world.with(|w| w.unanswered), "");
        assert_eq!(rig.world.with(|w| w.saved.failures), 0);
    }
}

#[test]
fn an_old_listing_does_not_free_the_slot() {
    // A removed registration is still listed.
    let mut rig = resumed("old-list");
    rig.until_state(State::Accepting);
    let old = rig.world.listing(7);
    rig.world.with(|w| w.old_list = Some(old));
    rig.command(Command::Pause);
    rig.until("removed", |rig| rig.world.count("remove") == 1);
    for _ in 0..50 {
        rig.turn();
    }
    assert_eq!(rig.state(), State::Retiring);
    rig.world.with(|w| w.old_list = None);
    rig.until_state(State::Paused);

    // A registration whose answer was lost is not listed yet. Its runner never
    // started, and the next listing that shows it closes the slot.
    let mut rig = resumed("early-list");
    rig.world.with(|w| {
        w.lose_answer = true;
        w.old_list = Some(Vec::new());
    });
    rig.until_state(State::Waiting);
    rig.world.with(|w| w.old_list = None);
    rig.until_state(State::Blocked);
    assert_eq!(reason(&mut rig), Some(Reason::UnknownRegistration));
    assert_eq!(rig.world.count("start"), 1);
    assert_eq!(rig.world.count("remove"), 0);
}

#[test]
fn github_gets_30_seconds_to_remove_a_finished_runner() {
    for (removal_time, removals) in [(20, 0), (25, 0), (60, 1)] {
        let mut rig = resumed("self-removal");
        rig.until_state(State::Accepting);
        rig.world.with(|w| {
            w.removal_time = secs(removal_time);
            w.queued = 1;
        });
        // The job is so short that no check sees it.
        rig.world.assign();
        rig.world.finish();
        rig.until("gone", |rig| rig.state() == State::Retiring);
        let gone = now(&rig);
        rig.until("released", |rig| {
            if rig.world.count("remove") == 1 {
                assert!(now(rig) >= gone + 30);
            }
            !rig.service.as_ref().unwrap().status().occupied
        });
        assert_eq!(rig.world.count("remove"), removals, "{removal_time}");
        if removals == 0 {
            assert_eq!(rig.world.with(|w| w.saved.failures), 0);
        }
    }
}

#[test]
fn a_runner_has_120_seconds_to_come_online_and_300_to_exit() {
    let mut rig = resumed("online");
    rig.world.with(|w| w.never_online = true);
    rig.until("registered", |rig| rig.world.count("register") == 1);
    let start = now(&rig);
    rig.until_state(State::Draining);
    assert_eq!(now(&rig) - start, 120);

    let mut rig = resumed("exit");
    rig.until_state(State::Accepting);
    rig.world.with(|w| w.runners.clear());
    let inspected = rig.world.count("inspect");
    rig.until("missed", |rig| rig.world.count("inspect") > inspected);
    let start = now(&rig);
    rig.until("noticed", |rig| {
        let status = rig.service.as_ref().unwrap().status();
        status.reason == Some(Reason::WorkerLingers)
    });
    assert_eq!(now(&rig) - start, 300);
}
