# Working on RunnerLanes

Read [the design](docs/architecture.md) and [the contributor guide](CONTRIBUTING.md) before changing placement behavior. Run the offline checks listed there. Report any checks you could not run.

Keep the planner pure and add small synthetic tests for routing decisions. Distinguish implemented behavior from proposed integrations in both README files. Changes to public CI must preserve hosted-only execution, minimal permissions and pinned third-party actions. Never put private operational details into fixtures, issues, pull requests or documentation.
