# Parallel development

Use one trusted worktree per writer. Start with [checkout setup](agent-tooling.md) and the [offline checks](../CONTRIBUTING.md). Keep the actual task graph, private links and machine assignments in the team's tracker.

## Assign a batch

The integrator records the exact base revision and intended destination branch. For each change, give the worker a contract, allowed paths, exclusions, prerequisite revisions, test commands, expected evidence and a stop condition. A change is ready to start when its prerequisites are present and nobody else owns its write paths. Read-only investigations can overlap.

| Work | Owned by the worker | Must agree before integration |
| --- | --- | --- |
| Placement | Pure Rust functions and synthetic cases | Input validation, physical identity, order and fallback |
| Selector and workflow | Inventory adapter or workflow expansion, separately | A bounded snapshot, policy inputs, complete result set |
| Host service | Admission, lifecycle and reconciliation | Sole slot owner, stop semantics, recovery after restart |
| Operating system adapters | One native or guest adapter each | Service interface, host ownership and capability checks |
| CLI, desktop and history | One consumer each | Local commands, authorization, status and error vocabulary |
| Integration | Workspace membership, locks, shared fixtures, workflow names, document index | One maintainer applies conflicting edits and validates the combined change |

For example, a placement change and a review of account separation can start together. Once the input contract is settled, a selector can use it. A Windows adapter and a macOS adapter can proceed separately against the same admission contract. A joint hardware trial waits for equivalent checks on both paths and explicit authorization.

## Hand off and merge in dependency order

1. Give each writer a separate branch and checkout. Record `git status -sb` and `git rev-parse HEAD`. Avoid copying another checkout's environment, mutable indexes or build outputs.
2. If an edit crosses an ownership boundary, report the needed change and suspend just that edit. The integrator either takes the shared file or transfers it after the other writer stops. Changes to a shared type invalidate reviews of consumers that assumed its previous shape.
3. Return the base and tested revisions, changed files including untracked inputs, reproduction, checks with exit status, skips and remaining decisions. A read-only reviewer gets the diff and new files. Run build verification after writers stop.
4. Integrate contracts before producers and consumers. Review conflicts in lockfiles and regenerate only with an approved dependency change. Rerun the affected checks on the combined revision even when every individual branch passed.
5. Check the target repository, comparison range and existing PR before publishing. Keep a new PR in draft until the owner decides otherwise. A passing synthetic test cannot authorize runner enrollment, use of private credentials, hardware trials, release or merge.
6. Retire only the assigned checkout after verifying ownership, status, locks, active processes, saved work and integration. Preserve any ambiguous or dirty tree.

## Exercise the setup

From the repository root, run this on a trusted commit with Git, Python 3.11+ and stable Rust. The [rehearsal](../scripts/parallel_check.py) uses a disposable local clone of the current commit and excludes uncommitted edits.

```sh
python3 -B scripts/parallel_check.py --workers 4 --rounds 3
```

Choose four to eight workers according to available memory and disk. Each worker compiles a different test in each round. Its baked-in identity must match a value supplied at runtime. The command also checks that all test processes overlap. It reports a nonzero exit on a missed probe, mismatched checkout or missing overlap. The duration measures concurrent Cargo commands, including startup. It does not estimate CI savings.

For an agent rehearsal, keep each client's session open across multiple rounds. Use different synthetic names in identically named files and query the local index after edits. Check each result against that worker's marker and the latest round. Compare worktree-scoped searches with an explicit project-wide search using synthetic inputs only. Confirm that the original checkout and registration list are unchanged after cleanup.

## Reproduce a failure

Capture the failing revision, target, checkout identity, tool versions and first failed check. Reproduce once with a fresh output directory inside that worktree. On Windows, check text encoding and inherited environment variables before attributing a failure to the planner. Keep build directories separate even if the compiler cache is shared. Do not delete another process's lock or relax a timeout to hide a failure.
