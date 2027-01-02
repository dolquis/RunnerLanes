//! Automatic and hosted-only mode with synthetic listings and a scripted clock.

mod common;

use common::*;
use runnerlanes_guard::trust::{Policy, Request};
use runnerlanes_planner::{Check, CheckRoute, Target::*};
use runnerlanes_selector::*;
use std::time::Duration;

const PAIR: &[Check] = &[WINDOWS, LINUX];

#[test]
fn refused_and_hosted_only_requests_never_reach_the_credential() {
    let setup = setup(PAIR);
    let base = AUTO;
    for (request, code) in [
        (
            Request {
                visibility: Some("public"),
                ..base
            },
            "not_private",
        ),
        (
            Request {
                visibility: Some("internal"),
                ..base
            },
            "not_private",
        ),
        (
            Request {
                visibility: None,
                ..base
            },
            "not_private",
        ),
        (
            Request {
                head_repository: Some(9),
                ..base
            },
            "foreign_head",
        ),
        (
            Request {
                head_repository: None,
                ..base
            },
            "foreign_head",
        ),
        (
            Request {
                author: Some("Bot"),
                ..base
            },
            "automation",
        ),
        (
            Request {
                triggering_actor: None,
                ..base
            },
            "unknown_actor",
        ),
        (
            Request {
                repository: Some(9),
                ..base
            },
            "repository_not_allowed",
        ),
        (
            Request {
                event: "schedule",
                ..base
            },
            "event_not_allowed",
        ),
        (
            Request {
                api_origin: "https://other.test",
                ..base
            },
            "endpoint_not_allowed",
        ),
    ] {
        let outcome = run(&setup, request, &[]);
        assert_eq!(
            show(&outcome),
            [
                format!("windows=hosted-windows:{code}"),
                format!("linux=hosted-linux:{code}"),
            ]
        );
        assert_eq!((outcome.did.len(), outcome.credential_reads), (0, 0));

        // Local-only mode cannot override the refusal.
        let outcome = run(
            &setup,
            Request {
                mode: "local_only",
                ..request
            },
            &[],
        );
        assert_eq!(outcome.result.unwrap_err().to_string(), code);
        assert_eq!((outcome.did.len(), outcome.credential_reads), (0, 0));

        let outcome = run(
            &setup,
            Request {
                mode: "hosted_only",
                ..request
            },
            &[],
        );
        assert_eq!(
            show(&outcome),
            [
                "windows=hosted-windows:hosted_only",
                "linux=hosted-linux:hosted_only"
            ]
        );
        assert_eq!((outcome.did.len(), outcome.credential_reads), (0, 0));

        let outcome = run(
            &setup,
            Request {
                mode: "fast",
                ..request
            },
            &[],
        );
        assert_eq!(outcome.result, Err(Failure::UnknownMode));
    }
    let outcome = run(
        &setup,
        Request {
            mode: "hosted_only",
            ..base
        },
        &[],
    );
    assert_eq!(outcome.credential_reads, 0);
    let chosen = Reason::Placement(runnerlanes_planner::Reason::HostedOnly);
    assert!(outcome.result.unwrap().iter().all(|c| c.reason == chosen));
    let all = page(&[pc_windows(), pc_linux(), box_windows()]);
    assert_eq!(listed(&setup, base, &[all]).credential_reads, 1);
}

#[test]
fn unknown_modes_fail() {
    for mode in ["", "Auto", " auto", "hosted", "local-only"] {
        let outcome = run(&setup(PAIR), Request { mode, ..AUTO }, &[]);
        assert_eq!(outcome.result, Err(Failure::UnknownMode), "{mode:?}");
        assert_eq!(outcome.credential_reads, 0);
    }
}

#[test]
fn a_listing_that_cannot_help_is_skipped() {
    let fixed = run(&setup(&[FIXED]), AUTO, &[]);
    assert_eq!(show(&fixed), ["fixed=hosted-linux:no_candidate"]);
    let other = |request| Request {
        repository: Some(8),
        head_repository: Some(8),
        ..request
    };
    let outcome = run(&setup(PAIR), other(AUTO), &[]);
    assert_eq!(
        show(&outcome),
        [
            "windows=hosted-windows:not_accepting",
            "linux=hosted-linux:not_accepting"
        ]
    );
}

#[test]
fn another_free_machine_is_used_before_hosted() {
    let setup = setup(PAIR);
    let all = [pc_windows(), pc_linux(), box_windows()];
    let outcome = listed(&setup, AUTO, &[page(&all)]);
    assert_eq!(
        show(&outcome),
        ["windows=box-windows:assigned", "linux=pc-linux:assigned"]
    );
    let outcome = listed(
        &setup,
        AUTO,
        &[page(&[pc_windows(), pc_linux(), busy(box_windows())])],
    );
    assert_eq!(
        show(&outcome),
        [
            "windows=pc-windows:assigned",
            "linux=hosted-linux:slot_taken"
        ]
    );
    assert_eq!(outcome.did, [Did::Fetched(1)]);
}

#[test]
fn each_fact_about_a_runner_is_required() {
    let setup = setup(&[LINUX]);
    let good = pc_linux();
    let accepted = ["linux=pc-linux:assigned"];
    let refused = ["linux=hosted-linux:not_accepting"];
    let relabel = |from: &str, to: Label<'static>| {
        let swap = |l: &Label<'static>| if l.name == from { to } else { *l };
        Runner {
            labels: Vec::leak(good.labels.iter().map(swap).collect()),
            ..good
        }
    };
    let label = |name, read_only| Label { name, read_only };

    assert_eq!(show(&listed(&setup, AUTO, &[page(&[good])])), accepted);
    let upper = relabel("pc-wsl", label("PC-WSL", false));
    assert_eq!(show(&listed(&setup, AUTO, &[page(&[upper])])), accepted);

    for (case, runner) in [
        ("offline", offline(good)),
        ("busy", busy(good)),
        ("closed", closed(good)),
        (
            "os",
            Runner {
                os: "Windows",
                ..good
            },
        ),
        (
            "unknown os",
            Runner {
                os: "unknown",
                ..good
            },
        ),
        ("arch", relabel("X64", label("ARM64", true))),
        ("claimed arch", relabel("X64", label("X64", false))),
        ("purpose", relabel("pc-wsl", label("pc-wsl-2", false))),
        ("both archs", relabel("self-hosted", label("ARM64", true))),
    ] {
        // Repeat the listing, because a missing registration is looked up again.
        let outcome = listed(&setup, AUTO, &[page(&[runner])]);
        assert_eq!(show(&outcome), refused, "{case}");
    }
}

#[test]
fn a_busy_sibling_takes_the_machine_even_if_it_is_closed_or_offline() {
    let setup = setup(&[WINDOWS]);
    for sibling in [
        busy(pc_linux()),
        busy(closed(pc_linux())),
        busy(offline(pc_linux())),
        busy(Runner {
            os: "unknown",
            ..pc_linux()
        }),
    ] {
        let outcome = listed(&setup, AUTO, &[page(&[pc_windows(), sibling])]);
        assert_eq!(show(&outcome)[0], "windows=hosted-windows:not_accepting");
    }
}

#[test]
fn leftover_registrations_are_ignored_but_two_live_ones_are_ambiguous() {
    let setup = setup(&[WINDOWS, LINUX]);
    let twin = Runner {
        id: 9,
        ..pc_windows()
    };
    let others = [pc_windows(), box_windows(), pc_linux()];
    let leftover = [&others[..], &[offline(twin)]].concat();
    let outcome = listed(&setup, AUTO, &[page(&leftover)]);
    assert_eq!(show(&outcome)[0], "windows=box-windows:assigned");

    let mut labels = pc_windows().labels.to_vec();
    labels.push(Label {
        name: "box-win",
        read_only: false,
    });
    let two_names = Runner {
        labels: Vec::leak(labels),
        ..pc_windows()
    };
    let unknown = Runner {
        os: "unknown",
        ..twin
    };
    for runners in [
        [&others[..], &[twin]].concat(),
        [&others[..], &[closed(twin)]].concat(),
        [&others[..], &[unknown]].concat(),
        vec![two_names, pc_linux()],
    ] {
        let outcome = listed(&setup, AUTO, &[page(&runners)]);
        assert_eq!(
            show(&outcome),
            [
                "windows=hosted-windows:ambiguous_inventory",
                "linux=hosted-linux:ambiguous_inventory"
            ]
        );
        let outcome = listed(&setup, LOCAL_ONLY, &[page(&runners)]);
        assert_eq!(outcome.result, Err(Failure::AmbiguousInventory));
    }
}

fn status(code: u16, rate_limited: bool) -> Reply<'static> {
    Reply::Status { code, rate_limited }
}

fn aged(age: Option<Duration>) -> Reply<'static> {
    Reply::Page(Page {
        age,
        total_count: 1,
        runners: Vec::leak(vec![pc_linux()]),
    })
}

#[test]
fn an_unreadable_listing_is_not_retried() {
    let setup = setup(&[LINUX]);
    let odd = Runner {
        status: "idle",
        ..pc_linux()
    };
    let crowd = vec![pc_linux(); PAGE_SIZE + 1];
    for (reply, code) in [
        (status(401, false), "access_denied"),
        (status(403, false), "access_denied"),
        (status(404, false), "access_denied"),
        (status(403, true), "rate_limited"),
        (status(429, false), "rate_limited"),
        (status(500, false), "unavailable"),
        (status(503, true), "unavailable"),
        (Reply::Disconnected, "unavailable"),
        (Reply::TimedOut, "timed_out"),
        (Reply::Malformed, "malformed"),
        (status(304, false), "malformed"),
        (page(&[odd]), "malformed"),
        (page(&crowd), "malformed"),
        (aged(None), "stale"),
        (aged(Some(ms(5001))), "stale"),
        (part(2, &[pc_linux()]), "incomplete"),
        (part(0, &[pc_linux()]), "incomplete"),
        (part(2, &[pc_linux(), pc_linux()]), "incomplete"),
        (part(301, &[pc_linux()]), "incomplete"),
    ] {
        let outcome = listed(&setup, AUTO, &[reply]);
        assert_eq!(show(&outcome), [format!("linux=hosted-linux:{code}")]);
        assert_eq!(outcome.did, [Did::Fetched(1)], "{code}");
        let outcome = listed(&setup, LOCAL_ONLY, &[reply]);
        assert_eq!(outcome.result.unwrap_err().to_string(), code);
        assert_eq!(outcome.did, [Did::Fetched(1)], "{code}");
    }
    let outcome = listed(&setup, AUTO, &[aged(Some(MAX_AGE))]);
    assert_eq!(show(&outcome), ["linux=pc-linux:assigned"]);
}

// Unrelated runners with IDs from `first`.
fn strangers(first: u64, count: usize) -> Vec<Runner<'static>> {
    let stranger = |id| Runner {
        id,
        ..runner(0, "Linux", "ARM64", "other")
    };
    (first..).take(count).map(stranger).collect()
}

#[test]
fn every_page_is_needed_and_must_agree() {
    let setup = setup(&[LINUX]);
    let first = part(101, &strangers(1000, 100));
    let outcome = listed(&setup, AUTO, &[first, part(101, &[pc_linux()])]);
    assert_eq!(show(&outcome), ["linux=pc-linux:assigned"]);
    assert_eq!(outcome.did, [Did::Fetched(1), Did::Fetched(2)]);

    // The first page alone would place the check.
    let mut found = strangers(1000, 99);
    found.push(pc_linux());
    let first = part(101, &found);
    for (second, code) in [
        (part(101, &[]), "incomplete"),
        (part(102, &strangers(2000, 1)), "incomplete"),
        (part(101, &strangers(1000, 1)), "incomplete"),
        (part(101, &strangers(2000, 2)), "incomplete"),
        (status(429, false), "rate_limited"),
        (Reply::TimedOut, "timed_out"),
        (Reply::Disconnected, "unavailable"),
    ] {
        let outcome = listed(&setup, AUTO, &[first, second]);
        assert_eq!(show(&outcome), [format!("linux=hosted-linux:{code}")]);
        assert_eq!(outcome.did, [Did::Fetched(1), Did::Fetched(2)]);
    }

    // Neither a full page nor a long listing excuses a wrong total.
    for total in [50, 301] {
        let mut full = strangers(1000, 99);
        full.push(pc_linux());
        let outcome = listed(&setup, AUTO, &[part(total, &full)]);
        assert_eq!(show(&outcome), ["linux=hosted-linux:incomplete"]);
        assert_eq!(outcome.did, [Did::Fetched(1)]);
    }

    let full: Vec<_> = [1000, 2000, 3000]
        .map(|first| part(300, &strangers(first, 100)))
        .into();
    let outcome = listed(&setup, AUTO, &[full, vec![part(300, &[])]].concat());
    // The runner is missing, so the complete listing is followed by a repeat,
    // which fails here.
    let pages = [Did::Fetched(1), Did::Fetched(2), Did::Fetched(3)];
    assert_eq!(outcome.did[..3], pages);
    assert_eq!(show(&outcome), ["linux=hosted-linux:incomplete"]);
}

#[test]
fn a_listing_ages_while_later_pages_arrive() {
    let setup = setup(&[LINUX]);
    let dated = |age, runners: Vec<Runner<'static>>| {
        Reply::Page(Page {
            age,
            total_count: 101,
            runners: Vec::leak(runners),
        })
    };
    let last = |age| (ms(1500), dated(age, vec![pc_linux()]));
    for (first, second, expected) in [
        (3500, Some(ms(0)), "linux=pc-linux:assigned"),
        (3501, Some(ms(0)), "linux=hosted-linux:stale"),
        (0, None, "linux=hosted-linux:stale"),
    ] {
        let first = dated(Some(ms(first)), strangers(1000, 100));
        let outcome = run(&setup, AUTO, &[(ms(100), first), last(second)]);
        assert_eq!(show(&outcome), [expected]);
    }
}

#[test]
fn only_a_missing_registration_that_would_add_a_local_check_is_awaited() {
    let setup = setup(&[LINUX]);
    let (none, back) = (page(&[]), page(&[pc_linux()]));
    let wait = Did::Waited(RELIST_INTERVAL);
    let fetch = Did::Fetched(1);

    let outcome = listed(&setup, AUTO, &[none, back]);
    assert_eq!(show(&outcome), ["linux=pc-linux:assigned"]);
    assert_eq!(outcome.did, [fetch, wait, fetch]);
    let outcome = listed(&setup, AUTO, &[none]);
    assert_eq!(show(&outcome), ["linux=hosted-linux:not_accepting"]);
    assert_eq!(outcome.did, [fetch, wait, fetch, wait, fetch]);

    for present in [busy(pc_linux()), offline(pc_linux()), closed(pc_linux())] {
        let outcome = listed(&setup, AUTO, &[page(&[present])]);
        assert_eq!(outcome.did, [fetch]);
    }
    // The machine is in use, so its missing guest cannot start either.
    let outcome = listed(&setup, AUTO, &[page(&[busy(pc_windows())])]);
    assert_eq!(outcome.did, [fetch]);
    // The check already has a slot, so the other machine would add nothing.
    let windows = common::setup(&[WINDOWS]);
    let outcome = listed(&windows, AUTO, &[page(&[box_windows()])]);
    assert_eq!(outcome.did, [fetch]);
}

#[test]
fn a_failed_repeat_sends_the_whole_batch_to_hosted() {
    let setup = setup(PAIR);
    let first = page(&[pc_linux()]);
    for (second, code) in [
        (status(403, false), "access_denied"),
        (status(429, false), "rate_limited"),
        (Reply::TimedOut, "timed_out"),
        // The repeat shows that the first listing is no longer true.
        (part(2, &[busy(pc_linux())]), "incomplete"),
    ] {
        let outcome = listed(&setup, AUTO, &[first, second]);
        assert_eq!(
            show(&outcome),
            [
                format!("windows=hosted-windows:{code}"),
                format!("linux=hosted-linux:{code}"),
            ]
        );
        assert_eq!(outcome.did.len(), 3);
    }
}

/// The wait that follows a complete listing without the needed runner.
fn waiting<'s>(
    setup: &'s Setup<'static>,
    trusted: &'s Policy,
    request: Request,
    now: Duration,
) -> Wait<'s, 'static> {
    let Progress::Fetch(fetch) = start(setup, trusted, &request, now) else {
        panic!("expected a request");
    };
    let Progress::Wait(wait) = fetch.reply(now, page(&[pc_windows()])) else {
        panic!("expected a wait");
    };
    wait
}

#[test]
fn a_wait_that_overruns_ends_the_batch() {
    let (setup, trusted) = (setup(PAIR), trusted());
    for now in [3501, 4000, 4500] {
        let wait = waiting(&setup, &trusted, AUTO, ms(100));
        let Progress::Done(Ok(choices)) = wait.resume(ms(now)) else {
            panic!("expected a result at {now}");
        };
        let timed_out = Reason::Unreadable(Unreadable::TimedOut);
        assert!(choices.iter().all(|choice| choice.reason == timed_out));
    }
    let wait = waiting(&setup, &trusted, AUTO, ms(100));
    assert!(matches!(wait.resume(ms(3500)), Progress::Fetch(_)));
}

#[test]
fn a_clock_that_runs_backwards_is_a_timeout() {
    let (setup, trusted) = (common::setup(&[LINUX]), trusted());
    for (request, hosted) in [(AUTO, true), (LOCAL_ONLY, false)] {
        let Progress::Fetch(fetch) = start(&setup, &trusted, &request, ms(1900)) else {
            panic!("expected a request");
        };
        let replied = fetch.reply(ms(1899), page(&[pc_linux()]));
        let resumed = waiting(&setup, &trusted, request, ms(100)).resume(ms(99));
        for progress in [replied, resumed] {
            match progress {
                Progress::Done(Ok(choices)) if hosted => {
                    assert_eq!(choices[0].reason, Reason::Unreadable(Unreadable::TimedOut));
                }
                Progress::Done(Err(failure)) if !hosted => {
                    assert_eq!(failure, Failure::Unreadable(Unreadable::TimedOut));
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

#[test]
fn a_reply_at_the_limit_is_still_used() {
    let setup = setup(&[LINUX]);
    for (time, expected) in [
        (2000, "linux=pc-linux:assigned"),
        (2001, "linux=hosted-linux:timed_out"),
    ] {
        let outcome = run(&setup, AUTO, &[(ms(time), page(&[pc_linux()]))]);
        assert_eq!(show(&outcome), [expected]);
    }
}

#[test]
fn a_mislabeled_registration_occupies_the_machine_it_names() {
    let setup = setup(&[WINDOWS]);
    let wrong = Runner {
        id: 9,
        os: "Linux",
        ..closed(pc_windows())
    };
    let hosted = ["windows=hosted-windows:not_accepting"];
    for other in [offline(busy(wrong)), offline(busy(pc_linux()))] {
        let outcome = listed(&setup, AUTO, &[page(&[pc_windows(), other])]);
        assert_eq!(show(&outcome), hosted);
    }
    let outcome = listed(&setup, AUTO, &[page(&[pc_windows(), busy(wrong)])]);
    assert_eq!(
        show(&outcome),
        ["windows=hosted-windows:ambiguous_inventory"]
    );
    // Alone and idle, it is present but never chosen.
    let open = Runner {
        os: "Linux",
        ..pc_windows()
    };
    let absent = offline(box_windows());
    let outcome = listed(&setup, AUTO, &[page(&[open, absent])]);
    assert_eq!(show(&outcome), hosted);
    assert_eq!(outcome.did, [Did::Fetched(1)]);
}

#[test]
fn a_purpose_label_of_another_repository_explains_nothing() {
    // Repository 8 uses the same label for Linux. Here it stays a wrong label.
    let bindings = [
        BINDINGS[0],
        Binding {
            repository: 8,
            ..bind("pc-linux", "other", "pc-win")
        },
        BINDINGS[2],
    ];
    let bindings = Vec::leak(bindings.to_vec());
    let setup = Setup::new(policy(&[WINDOWS]), bindings, DEFAULT_LOCAL_WAIT).unwrap();
    let wrong = Runner {
        id: 9,
        os: "Linux",
        ..closed(pc_windows())
    };
    let listing = page(&[pc_windows(), offline(busy(wrong)), offline(box_windows())]);
    let outcome = listed(&setup, AUTO, &[listing]);
    assert_eq!(show(&outcome), ["windows=hosted-windows:not_accepting"]);
}

#[test]
fn an_ambiguous_listing_is_not_awaited() {
    let twin = Runner {
        id: 9,
        ..pc_windows()
    };
    let outcome = listed(&setup(PAIR), AUTO, &[page(&[pc_windows(), twin])]);
    assert_eq!(show(&outcome)[1], "linux=hosted-linux:ambiguous_inventory");
    assert_eq!(outcome.did, [Did::Fetched(1)]);
}

#[test]
fn diagnostics_do_not_show_machines_labels_or_runners() {
    let bindings = Vec::leak(vec![
        bind("pc-windows", "secret-a", "secret-b"),
        bind("pc-linux", "secret-a", "secret-c"),
        bind("box-windows", "secret-d", "secret-e"),
    ]);
    let setup = Setup::new(policy(PAIR), bindings, DEFAULT_LOCAL_WAIT).unwrap();
    let trusted = trusted();
    let odd = Runner {
        id: 987_654,
        os: "secret-os",
        status: "secret-status",
        ..runner(0, "", "X64", "secret-b")
    };
    let fetch = start(&setup, &trusted, &AUTO, ms(0));
    let mut shown = vec![
        format!("{setup:?} {:?}", bindings[0]),
        format!("{fetch:?}"),
        format!("{:?} {odd:?} {:?}", page(&[odd]), odd.labels),
    ];
    let Progress::Fetch(fetch) = fetch else {
        panic!("expected a request");
    };
    let wait = fetch.reply(ms(0), page(&[]));
    assert!(matches!(wait, Progress::Wait(_)));
    shown.push(format!("{wait:?}"));
    for text in shown {
        assert!(
            !text.contains("secret") && !text.contains("987654"),
            "{text}"
        );
        assert!(!text.contains("self-hosted"), "{text}");
    }
}

#[test]
fn a_batch_ends_within_its_budget_however_slow_the_replies_are() {
    let setup = setup(&[LINUX]);
    let first = part(101, &strangers(1000, 100));
    for time in (0..=2500).step_by(50) {
        for script in [
            vec![(ms(time), page(&[]))],
            vec![(ms(time), first), (ms(time), part(101, &[pc_linux()]))],
        ] {
            let outcome = run(&setup, AUTO, &script);
            assert!(outcome.elapsed <= AUTO_BUDGET, "{time}: {outcome:?}");
            assert!(outcome.result.is_ok());
        }
    }
}

#[test]
fn time_spent_before_the_listing_counts() {
    let trusted = trusted();
    let setup = setup(&[LINUX]);
    let Progress::Fetch(fetch) = start(&setup, &trusted, &AUTO, ms(0)) else {
        panic!("expected a request");
    };
    assert_eq!(fetch.timeout(), ms(2000));
    let Progress::Fetch(fetch) = start(&setup, &trusted, &AUTO, ms(3500)) else {
        panic!("expected a request");
    };
    assert_eq!(fetch.timeout(), ms(500));
    // A reply after the timeout is refused even if the caller delivers it.
    let Progress::Done(Ok(choices)) = fetch.reply(ms(4001), page(&[pc_linux()])) else {
        panic!("expected a result");
    };
    assert_eq!(choices[0].reason, Reason::Unreadable(Unreadable::TimedOut));
    let late = start(&setup, &trusted, &AUTO, AUTO_BUDGET);
    assert!(matches!(late, Progress::Done(Ok(_))));
}

#[test]
fn more_checks_do_not_add_requests_or_time() {
    let ids: Vec<&'static str> = (0..40)
        .map(|n| &*String::leak(format!("linux-{n}")))
        .collect();
    let many: Vec<Check> = ids.iter().map(|&id| Check { id, ..LINUX }).collect();
    let (one, many) = (setup(&[LINUX]), setup(Vec::leak(many)));
    for reply in [page(&[]), page(&[pc_linux()]), Reply::Disconnected] {
        let one = listed(&one, AUTO, &[reply]);
        let many = listed(&many, AUTO, &[reply]);
        assert_eq!((one.did, one.elapsed), (many.did, many.elapsed));
        assert_eq!(many.result.unwrap().len(), 40);
    }
}

#[test]
fn output_holds_only_policy_ids_and_fixed_codes() {
    let setup = setup(PAIR);
    let marked = Runner {
        labels: Vec::leak(
            [
                pc_linux().labels,
                &[Label {
                    name: "MARK\nx=y",
                    read_only: false,
                }],
            ]
            .concat(),
        ),
        ..pc_linux()
    };
    let known = ["pc-linux", "hosted-windows", "hosted-linux"];
    for runners in [
        vec![marked],
        vec![Runner {
            os: "MARK",
            ..marked
        }],
    ] {
        let outcome = listed(&setup, AUTO, &[page(&runners)]);
        for choice in outcome.result.unwrap() {
            let (CheckRoute::Local(id) | CheckRoute::Hosted(id)) = choice.route;
            assert!(known.contains(&id));
            let code = choice.reason.to_string();
            assert!(code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
    }
}

#[test]
fn a_purpose_may_repeat_for_another_target_or_repository() {
    // Both environments of the PC share a purpose, and the other machine uses
    // the same one in a repository that did not ask.
    let bindings = Vec::leak(vec![
        bind("pc-windows", "pc", "ci"),
        bind("pc-linux", "pc", "ci"),
        Binding {
            repository: 8,
            ..bind("box-windows", "box", "ci")
        },
    ]);
    let setup = Setup::new(policy(&[WINDOWS]), bindings, DEFAULT_LOCAL_WAIT).unwrap();
    let windows = runner(1, "Windows", "X64", "ci");
    let linux = runner(2, "Linux", "X64", "ci");
    let outcome = listed(&setup, AUTO, &[page(&[windows, linux])]);
    assert_eq!(show(&outcome), ["windows=pc-windows:assigned"]);
}

#[test]
fn a_bad_setup_is_an_error() {
    use SetupError::*;
    let good = policy(PAIR);
    let new = |bindings: &[Binding<'static>]| {
        let bindings: &'static [Binding] = Vec::leak(bindings.to_vec());
        Setup::new(good, bindings, DEFAULT_LOCAL_WAIT).map(|_| ())
    };
    let [windows, linux, other] = [BINDINGS[0], BINDINGS[1], BINDINGS[2]];
    assert_eq!(new(BINDINGS), Ok(()));
    for (third, error) in [
        (
            Binding {
                machine: "a b",
                ..other
            },
            InvalidBinding { binding: 2 },
        ),
        (
            Binding {
                purpose: "",
                ..other
            },
            InvalidBinding { binding: 2 },
        ),
        (
            Binding {
                acceptance: "BOX-win",
                ..other
            },
            InvalidBinding { binding: 2 },
        ),
        (
            Binding {
                candidate: "x",
                ..other
            },
            UndefinedCandidate { binding: 2 },
        ),
        (
            Binding {
                candidate: "pc-linux",
                ..other
            },
            DuplicateBinding { binding: 2 },
        ),
        (
            Binding {
                machine: "PC",
                ..other
            },
            AmbiguousMachine { binding: 2 },
        ),
        (
            Binding {
                purpose: "PC-win",
                ..other
            },
            AmbiguousPurpose { binding: 2 },
        ),
    ] {
        assert_eq!(new(&[windows, linux, third]), Err(error));
    }
    // GitHub adds these labels itself, so they cannot carry a meaning here.
    for name in [
        "self-hosted",
        "Windows",
        "linux",
        "macOS",
        "X64",
        "ARM",
        "arm64",
    ] {
        for third in [
            Binding {
                purpose: name,
                ..other
            },
            Binding {
                acceptance: name,
                ..other
            },
        ] {
            let error = InvalidBinding { binding: 2 };
            assert_eq!(new(&[windows, linux, third]), Err(error), "{name}");
        }
    }
    let nowhere = Binding {
        repository: 0,
        ..other
    };
    assert_eq!(
        new(&[windows, linux, nowhere]),
        Err(InvalidBinding { binding: 2 })
    );
    assert_eq!(
        new(&[windows, linux]),
        Err(UnboundCandidate { candidate: 2 })
    );

    for wait in [ms(3999), ms(60_001)] {
        let result = Setup::new(good, BINDINGS, wait);
        assert_eq!(result.unwrap_err(), InvalidLocalWait);
    }
    let unsafe_check = policy(Vec::leak(vec![Check {
        id: "a\nb",
        ..FIXED
    }]));
    let result = Setup::new(unsafe_check, BINDINGS, DEFAULT_LOCAL_WAIT);
    assert_eq!(result.unwrap_err(), UnsafeCheckId { check: 0 });
    let long = policy(Vec::leak(vec![Check {
        id: String::leak("a".repeat(65)),
        ..FIXED
    }]));
    let result = Setup::new(long, BINDINGS, DEFAULT_LOCAL_WAIT);
    assert_eq!(result.unwrap_err(), UnsafeCheckId { check: 0 });
    let fallbacks = Vec::leak(vec![env("a=b", LinuxX64)]);
    let checks = Vec::leak(vec![Check {
        fallback: "a=b",
        ..FIXED
    }]);
    let result = Setup::new(
        runnerlanes_planner::Policy {
            fallbacks,
            checks,
            ..good
        },
        BINDINGS,
        DEFAULT_LOCAL_WAIT,
    );
    assert_eq!(result.unwrap_err(), UnsafeFallbackId { fallback: 0 });
    let version = runnerlanes_planner::Policy { version: 2, ..good };
    let result = Setup::new(version, BINDINGS, DEFAULT_LOCAL_WAIT);
    assert!(matches!(result.unwrap_err(), SetupError::Policy(_)));
}
