# Subsystem / Pipeline Architecture Authoring Guide

Use this template when explaining **how data transforms across ordered stages**—such as a compiler pipeline, ingestion engine, or heterogeneous runtime scheduler.

## What Makes a Pipeline Doc Easy to Understand

1. **Lead with the partitioning thesis (`1. Overall Design and Partitioning`)**: Explain *why* stages are grouped by execution frequency or abstraction level, then show one clean diagram (connect concrete nodes directly, never subgraphs) plus a 3–5 row summary table.
2. **Make every IR boundary explicit (`2. Stage Mechanics and Intermediate Representations`)**: Clearly state what each IR knows and what it *ignores* (for example, `ExecPlanIR` sees DDR buffers only; `EuTaskIR` sees on-chip OCM and hardware sync only).
3. **End with hard gates (`3. Verification Gates, Hard Boundaries and Error Policy`)**: Distinguish legal, numerically equivalent degradations (must be observable in trace) from hard red-line violations (must fail fast).
