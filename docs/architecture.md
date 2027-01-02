# How a batch is placed

A batch contains jobs that can start together. Dependency order and the test command belong to the calling workflow. For example, three independent checks can start after a selector, then a single required check can inspect all three outcomes.

## Implemented contract

The [planner](../crates/planner/src/lib.rs) takes an ordered list of targets and an inventory. `HostedOnly` bypasses local placement. `Trusted` assumes the caller already verified both policy and availability. This enum is an API input, never proof of trust.

* A host is a physical machine with a stable ID. An empty target list means unavailable. Empty IDs or duplicates after trimming and ASCII case folding send the batch to Hosted.
* A compatible edge requires the exact OS and architecture. The planner can reassign an earlier job to a different compatible host. Each physical host appears in at most one local result.
* Results follow job order. `Hosted` denotes the caller's compatible fallback, not a GitHub label. Reject an invalid fallback configuration before dispatch.
* The objective is maximum local job count in a single snapshot. This model does not predict the fastest finish or coordinate concurrent workflow runs.

### Checks with a policy

`plan_checks` adds named checks, allowed candidates and reasons to the same placement model. It is a separate entry point. `plan` keeps its behavior.

* A [policy](../crates/planner/src/policy.rs) is the trusted, versioned definition of checks, local candidates and hosted fallbacks. It holds no live availability. Validation runs before placement and returns a distinct error for an unknown version, a blank or duplicate ID, an undefined reference or an incompatible fallback. An invalid policy never turns into a Hosted result.
* A [snapshot](../crates/planner/src/checks.rs) lists physical machines and the candidate IDs each one accepts now. It binds candidates to machines, so the policy does not name machines. Candidates on one machine share its single slot.
* A candidate ID means one environment on one machine. If two machines offer the same candidate, or a machine ID is ambiguous as described above, the whole batch goes to Hosted. A repeat on the same machine has no effect. Candidate IDs the policy does not define are ignored.
* Snapshot candidate IDs must repeat the policy ID exactly, including case and spaces. A candidate and a fallback may have equal IDs. Use the route variant, not the ID alone, to tell local from hosted.
* A check uses only its allowed candidates with the exact target and every required capability. An allowed candidate that does not fit is skipped. It is not a policy error.
* The local count is always the maximum for the snapshot. When slots run short, checks with a larger priority value are placed first and ties follow policy order. Priority does not decide which machine a check gets. Machines are tried in snapshot order.
* The result has one decision per check in policy order. It carries the candidate or fallback ID from the policy and one reason. Machine IDs are never returned.

The first matching reason applies.

| Reason | Meaning |
| --- | --- |
| `HostedOnly` | The caller disabled local placement |
| `AmbiguousInventory` | The snapshot cannot prove which machines or candidates are distinct |
| `Assigned` | The check has a local slot |
| `NoCandidate` | No allowed candidate has the required target and capabilities |
| `NotAccepting` | Suitable candidates exist, but none is accepting. Stopped, busy and stale machines are not told apart |
| `SlotTaken` | Every machine accepting a suitable candidate is used by another check |

The [selector's local-only mode](selector.md#queue-in-local-only-mode) has its own placement rules, because it may queue several checks on one machine.

## Planned integration

The [control-plane proposal](control-plane.md) describes authorization, local commands, lifecycle and recovery. The [architecture decisions](decisions.md) explain why admission belongs to the host and why the planner stays offline. The hosted selector exists as a [reusable workflow](selector.md), and an [action](selector.md#require-every-check) compares the results with the expected checks. Both are tested with synthetic data only. The slot and recovery rules of the local agent exist as a [library](host-supervisor.md). It has a GitHub client that is tested with synthetic data only, but no operating system adapter or service. The other parts are proposals.

| Layer | Responsibility | Failure behavior |
| --- | --- | --- |
| Trusted policy | Define allowed repositories, events, job IDs, target sets, runner labels and hosted mappings outside PR control | Unknown or untrusted inputs stay hosted |
| Hosted selector | Inspect readiness with a bounded deadline, then plan a single batch without checking out PR code | Missing, busy, stale or unreadable capacity uses hosted targets in automatic mode |
| Workflow | Expand independent jobs or an explicit matrix, respect dependencies, aggregate all required results | A failed test remains a failure. Never silently drop an expected job |
| Local agent | Own the shared physical slot, runner lifecycle, guest readiness and safe shutdown across repositories | Stop accepting new work while draining or recovering |
| CLI and desktop | Show the same state, reasons, active job and estimated wait | Surface stale data and keep local controls available |

A label routes work to a matching runner. It does not reserve that runner. Two concurrent runs can observe the same free slot. The agent must enforce local admission before advertising capacity. The first integration must exercise this race. An assignment that has already queued will not automatically transfer to GitHub-hosted. Provide an explicit [hosted rerun](recovery.md#rerun-on-hosted-runners) after cancellation and verify the earlier attempt has stopped. Never race a second copy of a side-effecting job.

## Planned execution environments

Treat Windows x64 and its WSL2 Linux x64 distribution as alternatives on one machine. Treat macOS arm64 and a Linux arm64 VM similarly. Require an independent runner inside each guest, dedicated storage and a readiness check. Do not assume an x64 binary runs on arm64 or that a VM makes untrusted code safe.

## Evidence for a change

Compare the same checks on matched revisions. Track time from workflow creation to the last required result, queue time, setup time, cache state, retries and hosted minutes. Exercise partial outage, complete outage, a machine sleeping after selection and two simultaneous PRs. Roll back to a hosted-only policy if checks disappear, overlap on one slot or stop completing.

See GitHub's [runner routing rules](https://docs.github.com/en/actions/reference/runners/self-hosted-runners) and [secure use guidance](https://docs.github.com/en/actions/reference/security/secure-use).
