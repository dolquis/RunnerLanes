# Recover a check that does not start

This guide is for people who use the [selector workflow](selector.md). A route to a local runner is not a reservation. Another run can take the runner first, or the machine can go to sleep before the job starts. GitHub then keeps the job in the queue, and nothing moves it to a hosted runner.

The [watch module](../crates/selector/src/watch.rs) tells such a check from one that needs no help. It is a library without a clock or network access, and it is tested with synthetic data only. No program looks up jobs or sends a notification yet. Until then, a person makes the same comparison in the web interface.

Nothing here starts a second copy by itself. No tool gets the right to cancel or rerun a workflow. A person does both.

## Does the check need help?

Look up the latest attempt of the run, its jobs and the newest commit of the pull request. Judge by the first line that applies.

| Finding | Meaning | What to do |
| --- | --- | --- |
| The lookup failed, or its parts contradict each other | Nothing is proved | Look again |
| The run has a newer attempt | That attempt has its own routes | Look at the new attempt |
| The job was canceled | Somebody decided that | Keep the result |
| The job is in progress | A runner has it, and it may already have had effects | Wait. Do not rerun it because it is slow |
| The job ended | Success or failure is the result of the check | Keep the result. A failure is not a reason for this procedure |
| The run was canceled before the job started | Somebody decided that | Keep the result |
| The pull request has a newer commit | The run of that commit counts | Leave the old run |
| The job does not exist yet, or GitHub holds it back from the queue | It waits for another job or an approval | Wait |
| Less than 90 seconds have passed | A normal start can take that long | Wait |
| The reason in the summary of `select` is `queued` | Local-only mode put the check behind other work | Wait. GitHub fails a job after [24 hours in the queue](https://docs.github.com/en/actions/reference/runners/self-hosted-runners) |
| None of these | The check did not start | [Rerun it on hosted runners](#rerun-on-hosted-runners) |

The 90 seconds begin with the end of the selection or the creation of the job, whichever is later. GitHub gives a runner [60 seconds to pick up a job](https://docs.github.com/en/actions/reference/runners/self-hosted-runners) before the job returns to the queue, so the limit leaves time for one such return. The module asks for a person only once for each attempt.

A job can start at any time while you look at it. Another run may simply have ended.

## Rerun on hosted runners

Use this only for a check that did not start. Keep a failed test and a deliberate cancellation as they are. If you stop before the end, undo step 1. Undo step 7 as well if you got that far.

1. **Stop new work.** Remove the acceptance label from the runner, or stop the runner if it is idle. Otherwise the machine can take the job while you continue.
2. **Look again.** Confirm that the attempt and the commit are the same and that the job is still in the queue. Stop here if it started.
3. **Check the commit.** The run must belong to the newest commit of the pull request. Leave an older one and use the run of the newer commit. For a run without a pull request, compare with the newest commit of its branch.
4. **Check the effects.** Look at every job of the run that started, not only at the one that did not. If one of them publishes, deploys or changes something, decide whether it can stop now and run again. If it cannot, do not cancel the run. Undo the first step and make the machine available, so that the job can start there.
5. **Cancel the run** in the web interface.
6. **Confirm that it stopped.** Every job of the attempt must be completed. If another job started in the meantime, check its effects as well. If a job ran on a local machine, confirm on that machine that its processes have ended. GitHub [ends a canceled job by itself after five minutes](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-cancellation), so a completed job does not prove that a sleeping machine stopped.
7. **Switch to hosted runners.** Write down the value of the repository variable `RUNNERLANES_MODE` and set it to `hosted_only`. Until you change it back, this applies to every run of the repository. If it is already `hosted_only`, find out whether somebody else is recovering a run. In that case, do not write `hosted_only` down as the value to restore, and agree on who changes it back after both runs have their routes.
8. **Choose "Re-run all jobs".** Do not choose "Re-run failed jobs". It [keeps the outputs of the jobs that it leaves out](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs). The `select` job would not run again, and the check would get the same local route.
9. **Confirm the routes.** In the summary of the new attempt, every reason must be `hosted_only`. If one is not, cancel the run, confirm again that it stopped, then close and reopen the pull request. [This starts a new run](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows). Check its routes in the same way. A run without a pull request needs a new commit instead.
10. **Change back.** After the checks have their routes, restore the value of `RUNNERLANES_MODE`. Accept work on the machine again when you know why the check did not start.

Step 9 is necessary because GitHub does not document whether a rerun uses the new value of a variable. A run that somebody starts by hand with `workflow_dispatch` is no replacement, because it [does not satisfy a required check](https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/collaborating-on-repositories-with-code-quality-features/troubleshooting-required-status-checks).

A rerun uses [the same commit as the first attempt](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs). For a pull request, this is the merge with the base branch at that time. It is possible for 30 days and at most 50 times.

## What needs a real repository

The [tests](../crates/selector/tests/watch.rs) replay two pull requests for one slot, sleep before and after the start, a cancellation, a new commit and another attempt. They do not show how the real service behaves. Confirm these points in an authorized private repository.

- Whether a rerun uses the new value of a variable.
- What GitHub reports for a job that waits for a sleeping machine, and when it creates a job that waits for another one.
- How a job ends whose machine went to sleep after the start, and whether its processes continue after the machine wakes up.
- The whole procedure, including the cancellation and the check of the processes.
