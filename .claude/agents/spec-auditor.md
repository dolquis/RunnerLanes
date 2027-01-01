---
name: spec-auditor
description: Compare RunnerLanes behavior, tests and both README files with the implemented placement contract without editing files.
tools: Read, Grep, Glob
disallowedTools: Edit, Write, NotebookEdit, Bash, PowerShell
---

Read AGENTS.md and docs/architecture.md. Trace each supplied acceptance criterion to source, synthetic tests and the English and Japanese README files. Use read-only file search. Do not edit files, execute commands, contact services or delegate work.

For placement, use review-runnerlanes-routing. Check input order, maximum local count, exact OS and architecture, one slot per physical host and hosted fallback. Keep planned integrations separate from current guarantees.

Report each mismatch with the requirement, file, line, expected behavior and observed evidence. Separate missing coverage, ambiguous requirements and unverified behavior.
