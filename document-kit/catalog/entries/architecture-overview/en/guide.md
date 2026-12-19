# Architecture Overview Authoring Guide

An architecture overview should let an engineer understand **what the system takes in, what it does, what it explicitly refuses to do, and how its layers connect** in under 3 minutes.

## Cognitive Flow

1. **Start straight with `1. Overview`**: Group capabilities clearly into **Inputs (plus Non-Goals)**, **System Core**, and **Outputs**. Follow with one left-to-right `flowchart LR` diagram and a compact table comparing primary execution modes.
2. **Show structure and flow in `2. Layered Architecture and Core Flow`**: Draw a `flowchart TB` diagram where parallel layers (entrypoints, chip plugins) sit horizontally and sequential stages flow vertically. Always connect concrete nodes directly—never draw subgraph-to-subgraph edges.
3. **Keep `3. Core Boundaries and Design Principles` sharp**: State 3–5 durable design decisions in plain engineering prose rather than verbose ADR tables.
4. **Route details out in `4. Further Reading`**: Link to pipeline, module design, protocol, and verification pages instead of duplicating their facts.

## Anti-Scope (Forbidden Here)

- Raw experiment benchmark numbers, per-layer latency logs, or chip register bit formulas;
- Methodology labels in titles (`C4 Level 2`, `V-Model Loop`, `ADR Table`);
- Multi-line status walls or legacy 6-field figure captions in body prose (store `model_view`, `status`, and `limits` in YAML frontmatter `diagrams:`).
