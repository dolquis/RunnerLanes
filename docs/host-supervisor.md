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

1. Compare the API and the repository with the policy. If they are not listed, the slot blocks and nothing is sent. This comes before every call to GitHub, because each call uses the management credential.
2. List the repository's runners. A runner that follows this slot's naming scheme blocks the slot, because the record does not know it.
3. Read the repository. It has to be private.
4. Save a new work number. Create the work area, start the launcher and save its identity.
5. Read the repository again, because the start can take long. If it is still private, request a just-in-time configuration with the purpose label. Save the runner ID, then send the configuration to the launcher.
6. When the runner is online, read the repository once more and add the acceptance label.
7. After the job, confirm that everything is gone and return the slot.

A launcher exits if its input closes without a configuration. A crash before the configuration is sent therefore leaves no runner. If the answer to the request is lost, the slot waits until the launcher is gone and a complete listing does not have the name. Nothing is removed in that case, because the runner ID is unknown.

After a restart or a resume, the supervisor first compares the runner ID and the name with GitHub's answer. It changes no label before both match. The record keeps only the current reason for a block. If a mismatch was found before the label was added, and the worker cannot be identified after a resume and a restart, the reason changes to `unknown_worker`. The label is still not touched.

## Stop or change the profile

A pause is saved first. The supervisor then removes the acceptance label and waits for a running job without a limit. If the runner is idle, it removes the registration. GitHub can refuse this if a job arrived in between, and the supervisor waits for that job.

A profile names a repository, a native or guest environment and two labels. A change takes the same path as a pause and applies after the slot is free. Only one profile is active. The machine does not alternate between profiles by itself.

The library has no operation that ends a process. An adapter must not add one to drain a worker, because the official runner [cancels its job when it is told to stop](https://github.com/actions/runner/blob/main/src/Runner.Listener/JobDispatcher.cs).

### When a repository loses its permission

| Change | What the supervisor does |
| --- | --- |
| The repository is public or internal now, and the policy still lists it | It registers nothing and adds no label. It can still look at its own runner, list, remove the label and remove the registration. It notices the change at the next registration or label. Until then, the [hook](#check-the-assigned-job) has to refuse a job |
| The policy does not list the repository any more | It sends nothing, so the label and the registration stay. The slot blocks and stays occupied |
| The repository is deleted, or the credential lost its access for good | The complete listing is not available, so the slot is never returned by itself. A person has to confirm what is left. There is no command yet that returns the slot after that |

Pause the slot and wait until it is empty before you delete a repository from the policy. If the entry is already gone, list the repository again, restart the supervisor and resume. You can also remove the runner on GitHub, but the slot is returned only after the repository is listed again.

## Failures

Five attempts in a row without a job block the slot. Failed starts and refused or unanswered registrations count too. A new profile starts at zero. The waits between them are 5, 10, 20 and 40 seconds. A lost connection before an attempt does not count. It is retried after at most five minutes, or later if GitHub asks for it. The record does not hold the wait that GitHub asked for, so a restart can try earlier.

An attempt also ends and counts if GitHub refuses the acceptance label, or if the label cannot be added within five minutes. If the label cannot be removed, the supervisor still looks at the runner. It removes an idle one with its label and waits for a busy one.

| Reason | Slot blocked | Meaning |
| --- | --- | --- |
| `unknown_registration`, `registration_mismatch`, `unknown_worker` | Yes | Ownership is not proved. No process, registration or work area is removed. The acceptance label is removed only if the recorded runner ID and name still match |
| `work_area_exists` | Yes | A new number already has a work area, so the record may be outdated |
| `repository_refused` | Yes | The repository is not private, or the policy does not list it. In the second case, nothing was sent |
| `too_many_failures` | Yes | Five attempts without a job |
| `worker_lingers` | No | The worker still runs five minutes after it should have ended |
| `registration_busy` | No | The worker is gone, but GitHub still reports its job |
| `unconfirmed_registration` | No | A registration whose answer was lost still exists |
| `answers_disagree` | No | GitHub does not find the registration by its ID, but still lists it |
| `label_failed` | No | The acceptance label could not be added, or could not be removed yet |
| `cleanup_failed` | No | The work area could not be deleted |
| `github_unavailable` | No | GitHub did not answer |

In the cases that do not block, the supervisor keeps checking and continues when the condition ends. The slot keeps its state until then. After a block, an operator investigates and resumes. Every check runs again.

If a command cannot be saved, it returns an error but still applies. The supervisor does nothing else until the save succeeds.

## The record

The [record](../crates/supervisor/src/record.rs) is text with one `name=value` line per field, a version and a CRC-32. It holds the slot's name, the work number, the runner's name and GitHub's ID, the process identity, the profile, the pause and the number of failures. It holds no secret. The runner's name contains the slot's name and is visible on GitHub, so do not use the real name of the machine for the slot.

A missing, damaged or newer record is an error and is never replaced. Only a record that was read or created under the lock can be saved. Creating the first record is a separate, explicit operation. Each save writes a new file and renames it, so a crash leaves the old or the new record. If a save reports an error, either of them can be there. After a power failure, Windows may show an older one even though the save succeeded. The listing and an existing work area then reveal a work number that is used again. They do not reveal a lost pause, profile change or failure, so a paused machine could accept work again. Check the state after a power failure.

## Check the assigned job

GitHub assigns a job after the registration, so the event and the people behind it are unknown before. A runner's [job-started hook](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/run-scripts) runs before the steps of the job. It has to call [`evaluate_job`](../crates/guard/src/trust.rs) and end with an error if the job is refused or a fact is unknown. GitHub then marks the job as failed. The job does not move to a hosted runner.

Each platform adapter must meet these conditions. Otherwise an earlier job could disable the check for a later one.

1. The management account owns the script and every directory above it. The execution account can only read them. They are on a local disk. The library refuses network paths, but it cannot recognize a drive letter that stands for a network drive.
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
- How long GitHub's listing lags behind a registration and a removal. If a lost answer created a runner that the listing does not show yet, the slot is returned too early. That runner never started, and the next listing that shows it blocks the slot.
- Whether saving fails on Windows while another program, such as a virus scanner, has the record open.
- Restarts, sleep, logoff and power failure with the real process and file adapters.
