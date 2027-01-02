# Own the slot of one machine

This guide is for authors of the GitHub, operating system and service adapters around the [supervisor library](../crates/supervisor/src/lib.rs). The library is implemented and tested in a synthetic world. There is no adapter and no program, so nothing here can register a runner yet.

Do not connect it to a real runner before the [job-started hook](#check-the-assigned-job) is installed and checked. Without the hook, a job from a bot or a fork would run if it matches the labels.

## Who owns the slot

One supervisor per machine holds a lock on a fixed file. The operating system releases the lock when the process ends, so a crash leaves no stale lock. A free lock does not mean a free slot, because a worker can outlive its supervisor. Only the saved record shows whether the slot is free.

The record is saved before each action. The slot stays occupied until all of these are confirmed.

- The launcher, the runner and every process they started have ended.
- GitHub's complete listing no longer has the registration. A "not found" answer is not enough, because a credential that lost its access gets the same answer.
- The work area is deleted. If the start was not confirmed, the area stays, because it could belong to an earlier worker. Its number is not used again.

### What this closes for the selector

A runner listing [is not a reservation](selector.md#limits). Another run can choose the same machine, or its other environment, before a job starts. The supervisor registers one runner for one profile at a time, so the second job does not start beside the first one. If it targets the active profile, it waits in GitHub's queue for the next registration. If it targets the other environment or another repository, it waits until an operator changes the profile. GitHub [fails a job after 24 hours in the queue](https://docs.github.com/en/actions/reference/runners/self-hosted-runners).

These cases stay open.

- Runners that other tools manage on the same machine. The supervisor does not look for them. Stop managing the machine with the other tool first.
- Two supervisors that use different lock files. The service adapter has to fix one path for the machine.
- The choice itself. A job that is already queued does not move to a hosted runner.

## From registration to return

1. List the repository's runners. A runner that follows this slot's naming scheme blocks the slot, because the record does not know it.
2. Read the repository again. The policy has to list it, and it has to be private.
3. Save a new work number. Create the work area, start the launcher and save its identity.
4. Request a just-in-time configuration with the purpose label. Save the runner ID, then send the configuration to the launcher.
5. When the runner is online, add the acceptance label.
6. After the job, confirm that everything is gone and return the slot.

A launcher exits if its input closes without a configuration. A crash before the configuration is sent therefore leaves no runner. If the answer to the request is lost, the slot waits until the launcher is gone and a complete listing does not have the name. Nothing is removed in that case, because the runner ID is unknown.

## Stop or change the profile

A pause is saved first. The supervisor then removes the acceptance label and waits for a running job without a limit. If the runner is idle, it removes the registration. GitHub can refuse this if a job arrived in between, and the supervisor waits for that job.

A profile names a repository, a native or guest environment and two labels. A change takes the same path as a pause and applies after the slot is free. Only one profile is active. The machine does not alternate between profiles by itself.

The library has no operation that ends a process. An adapter must not add one to drain a worker, because the official runner [cancels its job when it is told to stop](https://github.com/actions/runner/blob/main/src/Runner.Listener/JobDispatcher.cs).

## Failures

Five attempts in a row without a job block the slot. Failed starts and refused or unanswered registrations count too. A new profile starts at zero. The waits between them are 5, 10, 20 and 40 seconds. A lost connection before an attempt does not count. It is retried after at most five minutes, or later if GitHub asks for it.

| Reason | Slot blocked | Meaning |
| --- | --- | --- |
| `unknown_registration`, `registration_mismatch`, `unknown_worker` | Yes | Ownership is not proved. No process, registration or work area is removed. The acceptance label of the recorded runner ID is removed, except after a mismatch |
| `work_area_exists` | Yes | A new number already has a work area, so the record may be outdated |
| `repository_refused` | Yes | The repository is not listed or not private |
| `too_many_failures` | Yes | Five attempts without a job |
| `worker_lingers` | No | The worker still runs five minutes after it should have ended |
| `registration_busy` | No | The worker is gone, but GitHub still reports its job |
| `unconfirmed_registration` | No | A registration whose answer was lost still exists |
| `cleanup_failed` | No | The work area could not be deleted |
| `github_unavailable` | No | GitHub did not answer |

In the cases that do not block, the supervisor keeps checking and continues when the condition ends. The slot keeps its state until then. After a block, an operator investigates and resumes. Every check runs again.

If a command cannot be saved, it returns an error but still applies. The supervisor does nothing else until the save succeeds.

## The record

The [record](../crates/supervisor/src/record.rs) is text with one `name=value` line per field, a version and a CRC-32. It holds the work number, GitHub's runner ID, the process identity, the profile, the pause and the number of failures. It holds no secret.

A missing, damaged or newer record is an error and is never replaced. Creating the first record is a separate, explicit operation. Each save writes a new file and renames it, so a crash leaves the old or the new record. After a power failure, Windows may show the old one. The listing and an existing work area then reveal that it is outdated.

## Check the assigned job

GitHub assigns a job after the registration, so the event and the people behind it are unknown before. A runner's [job-started hook](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/run-scripts) runs before the steps of the job. It has to call [`evaluate_job`](../crates/guard/src/trust.rs) and end with an error if the job is refused or a fact is unknown. GitHub then marks the job as failed. The job does not move to a hosted runner.

Each platform adapter must meet these conditions. Otherwise an earlier job could disable the check for a later one.

1. The management account owns the script and its directory. The execution account can only read them.
2. Each job gets a new runner directory from a managed original. The runner reads a `.env` file there, which [overrides the launcher's variables](https://github.com/actions/runner/blob/main/src/Runner.Listener/Program.cs).
3. The execution account cannot write its PowerShell profiles or any directory on `PATH`. The runner [starts PowerShell scripts without `-NoProfile`](https://github.com/actions/runner/blob/main/src/Runner.Worker/Handlers/ScriptHandlerHelpers.cs).
4. No process of an earlier job survives.
5. The script has its own time limit. GitHub has none for hooks.

## What needs a real machine

- Whether the hook can learn the account type of the author, the actor and whoever started a rerun. An unknown type is refused, so a missing one would fail legitimate jobs.
- Whether a just-in-time runner accepts label changes after registration.
- Whether and how soon an idle runner exits after its registration is removed.
- How GitHub answers a removal while a job runs, and how soon it removes a runner that finished.
- Whether an updated runner keeps the process relationship that the adapter watches.
- Restarts, sleep, logoff and power failure with the real process and file adapters.
