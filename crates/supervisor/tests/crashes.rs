//! A crash at every point of a whole run, alone and in pairs.
//!
//! The synthetic world fails the test at once if two workers or registrations
//! share the slot, a number repeats, a stranger is removed or the work area of
//! a live or unconfirmed worker is deleted.

mod common;

use common::*;
use runnerlanes_supervisor::ports::Liveness;
use runnerlanes_supervisor::service::Command;
use runnerlanes_supervisor::state::{Reason, State};
use std::thread;

/// One job for the first profile, a change of profile, one job for the second
/// and a pause while it runs. Returns the number of points passed.
fn run(rig: &mut Rig, exit_time: u64, crashes: &[usize]) -> usize {
    let allowed = crashes.len();
    let mut crashes = crashes.iter().copied();
    rig.world.with(|w| {
        w.exit_time = secs(exit_time);
        w.queued = 2;
        w.crash_at = crashes.next();
    });
    let mut busy_turns = 0;
    for _ in 0..3000 {
        let world = rig.world.clone();
        if world.with(|w| w.crash_at.is_some_and(|point| point <= w.points())) {
            world.with(|w| w.crash_at = crashes.next());
        }
        // A crash can lose a command. Its sender looks at the record and
        // repeats it.
        let (served, saved) = world.with(|w| (w.served, w.saved.clone()));
        let busy = world.with(|w| w.runners.values().any(|r| r.busy));
        let second = saved.profile == guest() || saved.next_profile == Some(guest());
        let last = served == 1 && busy;
        if (served == 1 || busy) && !second {
            rig.command(Command::Switch(guest()));
        } else if (last || served == 2) && !saved.paused {
            rig.command(Command::Pause);
        } else if served < 2 && !last && saved.paused {
            rig.command(Command::Resume);
        } else if served == 2 && rig.state() == State::Paused {
            assert!(world.is_empty(allowed));
            return world.with(|w| w.points());
        } else {
            rig.turn();
        }
        busy_turns = if busy { busy_turns + 1 } else { 0 };
        if busy_turns > 6 {
            world.finish();
        }
        assert_ne!(rig.state(), State::Blocked, "{:?}", rig.service().status());
    }
    panic!("the run did not end: {:?}", rig.service().status());
}

/// Processes end at once or after more than one check.
const EXIT_TIMES: [u64; 2] = [0, 12];

#[test]
fn a_crash_at_any_point_loses_no_job_and_never_doubles_the_slot() {
    for exit_time in EXIT_TIMES {
        let points = run(&mut Rig::new("crash"), exit_time, &[]);
        assert!(points > 50, "{points}");
        for first in 1..=points {
            run(&mut Rig::new("crash"), exit_time, &[first]);
        }
    }
}

#[test]
fn a_second_crash_during_the_recovery_is_no_worse() {
    const PARTS: usize = 4;
    let part = |part: usize, exit_time: u64| {
        let name = format!("crashes-{part}");
        let points = run(&mut Rig::new(&name), exit_time, &[]);
        for first in (1..=points).skip(part).step_by(PARTS) {
            for second in first + 1..first + 30 {
                run(&mut Rig::new(&name), exit_time, &[first, second]);
            }
        }
    };
    thread::scope(|scope| {
        for number in 0..PARTS {
            scope.spawn(move || EXIT_TIMES.map(|exit_time| part(number, exit_time)));
        }
    });
}

#[test]
fn a_crash_while_blocked_or_resuming_changes_no_contradictory_registration() {
    for liveness in [None, Some(Liveness::Unknown)] {
        let run = |crash: Option<usize>| {
            let mut rig = Rig::new("crash-blocked");
            rig.command(Command::Resume);
            rig.until_state(State::Accepting);
            rig.world.rename("someone-else");
            rig.world.with(|w| {
                w.liveness = liveness;
                w.crash_at = crash.map(|point| w.points() + point);
            });
            let before = rig.world.with(|w| w.points());
            for _ in 0..3 {
                for _ in 0..10 {
                    rig.turn();
                }
                rig.command(Command::Resume);
            }
            rig.until_state(State::Blocked);
            for _ in 0..10 {
                rig.turn();
            }
            let reason = rig.service().status().reason;
            assert_eq!(reason, Some(Reason::RegistrationMismatch), "{crash:?}");
            assert_eq!(rig.world.count("close") + rig.world.count("remove"), 0);
            rig.world.with(|w| w.points()) - before
        };
        for point in 1..=run(None) {
            run(Some(point));
        }
    }
}

#[test]
fn a_crash_while_an_unproved_worker_is_resumed_still_ends_empty() {
    let run = |crash: Option<usize>| {
        let mut rig = Rig::new("crash-unproved");
        rig.command(Command::Resume);
        rig.until_state(State::Accepting);
        rig.world.with(|w| {
            w.liveness = Some(Liveness::Unknown);
            w.crash_at = crash.map(|point| w.points() + point);
        });
        let before = rig.world.with(|w| w.points());
        rig.until_state(State::Blocked);
        for _ in 0..10 {
            rig.turn();
        }
        rig.world.with(|w| w.liveness = None);
        // A crash can lose a command, so repeat it.
        for _ in 0..2000 {
            let (next, paused) = rig.world.with(|w| (w.saved.next_number, w.saved.paused));
            if next > 2 && rig.state() == State::Paused {
                break;
            } else if rig.state() == State::Blocked {
                rig.command(Command::Resume);
            } else if next > 2 && !paused {
                rig.command(Command::Pause);
            }
            rig.turn();
        }
        assert_eq!(rig.state(), State::Paused, "{crash:?}");
        assert!(rig.world.is_empty(1), "{crash:?}");
        rig.world.with(|w| w.points()) - before
    };
    for point in 1..=run(None) {
        run(Some(point));
    }
}
