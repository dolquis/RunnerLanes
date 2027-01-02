# Select routes on a hosted runner

This guide is for authors of the workflow and the HTTP adapter around the [selector library](../crates/selector/src/lib.rs). The library is implemented and tested with synthetic listings. The adapter, the workflow and the runner labels below are proposals. Nothing in the repository contacts GitHub.

## What the library decides

The library takes a trust request, the trusted configuration and the replies to a runner listing. It returns the next step: request one page, wait, or finish. It has no clock, network access or credential. The caller performs each step and reports the elapsed time, measured from the start of the selector's work.

1. The [guard library](credential-separation.md#implemented-checks) evaluates the request first. A refused request never leads to a page request, so the credential stays untouched.
2. One listing serves the whole batch. More checks add no requests and no waiting.
3. The [planner](architecture.md#checks-with-a-policy) places the checks in automatic mode. Local-only mode adds the queueing described below.

Each result holds a check ID, a candidate or fallback ID from the policy, and one reason. IDs are limited to 64 ASCII letters, digits, dots, underscores and hyphens, so they cannot break a workflow output. Text from a reply never reaches a result.

## Recognize a candidate

The trusted configuration binds each policy candidate to one repository ID, one physical machine, a purpose label and an acceptance label. A registration offers a candidate only if all of these hold.

| Fact | Source |
| --- | --- |
| Repository | The listing of the repository that the guard admitted |
| Operating system | The runner's `os` field |
| Architecture | A label of type `read-only`. The listing has no architecture field |
| Purpose and acceptance | Whole label names. Labels are [case-insensitive](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/apply-labels) |
| Availability | `online` and not busy. In automatic mode, one busy registration occupies its whole machine |
| Age | At most five seconds according to the response's own date. An unknown age is refused |

The purpose label names one environment of one machine. Keep it on a closed runner and remove only the acceptance label. Two online registrations for one candidate make the listing ambiguous, even if one of them is closed. An idle offline registration beside an online one has no effect. If it is the only one, the candidate counts as offline rather than missing. A busy registration occupies its machine even while it is offline.

A registration with an unknown system or architecture can never be chosen. It still counts as present, and as busy if it is, for every candidate in the repository with the same purpose label. Use a different purpose label for each environment to avoid this.

A listing counts only if every page arrived, no runner repeats and every page reports the same total. More than three pages of 100 runners are refused.

## Modes

| Situation | `auto` | `hosted_only` | `local_only` |
| --- | --- | --- | --- |
| Request refused by the guard | Hosted, no listing | Hosted, no listing | Fails |
| Listing unreadable or ambiguous | Hosted | No listing | Fails |
| Too few free machines | Another free machine, then hosted | No listing | Queues behind other work |
| Runner missing, offline or closed | Hosted, after a short wait if it is only missing | No listing | Waits, then fails |
| Check without local candidates in the policy | Hosted | Hosted | Hosted |

An unknown mode or an invalid configuration fails in every mode. The caller must never turn a failure into hosted routes.

### Time limits

Automatic mode ends within four seconds, including the lookup behind the trust request. A page request gets at most two seconds. A failed request is not repeated, because GitHub asks clients to wait [far longer than this budget](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api) after a rate limit. The library lists again only if a runner has no registration at all and its return would add a local check. It does so at most twice, one second apart. If that repeat fails, the complete listing before it still counts while it is fresh.

Local-only mode lists every five seconds up to a limit in the trusted configuration. The default is 40 seconds and the maximum is 60. An unreadable listing fails at once.

### Queue in local-only mode

Local-only mode may choose a busy runner and may give one runner several checks. GitHub then queues them. It picks one environment per machine, so native and guest runners do not work at the same time for one batch. A busy machine keeps the environment it is running. If a check needs the other environment, the mode waits for it.

Among the possible placements, the one that starts the most checks at once wins. Ties go to higher priorities and then to the order of the configuration. Checks that do not start at once join the machine with the least work.

The search tries every combination of environments. It accepts at most 4096, which is twelve machines with two environments each. A larger configuration fails in this mode only.

## Reasons

| Code | Meaning |
| --- | --- |
| `assigned`, `no_candidate`, `not_accepting`, `slot_taken`, `ambiguous_inventory`, `hosted_only` | The [planner's reasons](architecture.md#checks-with-a-policy). `ambiguous_inventory` also covers registrations that cannot be told apart |
| `queued` | Local-only mode placed the check behind other work. Starting can take long without any fault |
| `not_private`, `foreign_head`, `automation` and the other [guard codes](../crates/guard/src/trust.rs) | The request may not use local machines |
| `access_denied`, `rate_limited`, `unavailable`, `timed_out` | The listing could not be fetched |
| `incomplete`, `malformed`, `stale` | The listing arrived but proves nothing |

Local-only mode can also fail with `unplaceable`, `local_unavailable` or `too_many_combinations`. `unplaceable` means that the checks would not fit even if every machine were idle. `local_unavailable` means that the wait ended.

## Run it from a workflow

This part is a proposal.

- Call a reusable workflow or action of this repository by its full commit SHA. Do not check out the calling repository in the selector job.
- Look up the facts for the guard with the job's own token. The workflow context names the actors without their account types, which the [workflow run](https://docs.github.com/en/rest/actions/workflow-runs) includes. Evaluate the request in a step without the management credential. Give the credential only to a later step that runs after admission.
- Map the returned IDs to `runs-on` values with a fixed table. Never pass on a label from the listing.

## Limits

- A listing is not a reservation. Another run can choose the same machine before a job starts. It can even choose the other environment, and native and guest jobs then run at the same time. Queued checks widen this window, because the machine looks idle between two of them. Only [admission by the host service](control-plane.md#admission-and-recovery) can close it.
- GitHub changes the listing while its pages are read. If one runner leaves and another appears in between, the totals agree but a runner can be missing from the pages. A busy one could then be overlooked. This needs more than 100 registrations.
- The listing covers one repository. Work that the same machine does for another repository stays invisible unless the host service removes the acceptance label.
- For `pull_request` events, the workflow definition comes from the pull request. Anyone who can push to the repository can change the pinned SHA or the policy. People with that access are [trusted by design](decisions.md#adr-005-trust-everyone-who-can-push-to-an-allowed-repository). A bot with push access is not, but it could write a workflow that skips the guard. Pinning does not prevent this, so do not give bots that access where the credential is available.
- Response fields, label types, timing and the workflow need a check against the real service in an authorized private repository.
