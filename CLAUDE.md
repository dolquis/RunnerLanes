@AGENTS.md

# Claude Code

The project agents live in `.claude/agents/`. Reviewers read the supplied changes without writing files. Run the offline commands from the workspace root.

[Local agent setup](docs/agent-tooling.md) describes the document check and its hook. Use `review-runnerlanes-routing` when reviewing planner changes. Use `japanese-doc-workflow` for substantial Japanese documentation when available. Keep project-specific skill instructions synchronized across both clients.

End a handoff with the branch, scope, tests, remaining questions and the next authorized action. Leave credentials, private tracker references and local snapshots out of public text.
