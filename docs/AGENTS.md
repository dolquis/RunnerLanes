# Documentation rules

- Use the source-of-truth table in [the project instructions](../AGENTS.md). For Japanese prose, use `japanese-doc-workflow` if available.
- Link new or renamed guides in [the index](README.md). Keep routing rules in [the design](architecture.md) and update both READMEs together for visible changes.
- Keep proposed integrations distinct from executable behavior. Use synthetic examples. Never include real runner IDs, private repository names, paths or logs.
- Keep task status, volatile test totals and source line numbers out of reference material. Record the reason for a documentation change or for leaving it unchanged in the PR.
- Check links and instructions using [the tooling guide](agent-tooling.md).
