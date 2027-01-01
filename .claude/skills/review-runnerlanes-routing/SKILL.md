---
name: review-runnerlanes-routing
description: Review RunnerLanes planner changes and routing examples for maximum local placement, physical host conflicts and correct hosted fallback. Use for routing changes and their regression tests.
---

# Review a placement change

Read the [placement contract](../../../docs/architecture.md) and the relevant changes in the [planner](../../../crates/planner/src/lib.rs).
Use synthetic inventories. Do not register runners, start guests or contact GitHub.

- Compare results by input position. Each job must have one route. Local targets must match both OS and architecture. Count physical hosts across native and guest targets.
- Test an empty inventory, an unavailable host, and an inventory with blank or duplicate IDs after trimming and ASCII case folding. Check the entire batch when identity is ambiguous. Check the hosted-only policy separately.
- Give a flexible host two compatible targets and a second host just the first. Put the less constrained job first. Verify the planner can move that job to keep the scarce target available.
- For a small case, enumerate feasible assignments independently of the placement algorithm. Compare the maximum local count and the invariants. Avoid assuming that only one optimal matching exists.
- Distinguish a single placement result from a reservation. Propose a separate integration test for competing batches if the change crosses that boundary.

Report confirmed violations with the smallest input, expected invariant, observed route and affected function. Mark unexecuted checks explicitly. For implementation work, run the [offline checks](../../../CONTRIBUTING.md).
