---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: architecture
  template: subsystem-pipeline
  language: en
  contract_sha256: "0000000000000000000000000000000000000000000000000000000000000000"
  digest_version: "4"
status: designed-only
revision: "1"
model_sources:
  - mbse/model/pulsecore.sysml
trace:
  requirements:
    - docs/requirements/pulsecore-requirements.md#R01
  design:
    - docs/design/pulseir-opset.md#D01
diagrams:
  - id: C01-1
    kind: mermaid
    concern: pipeline-stages
    model_view: "PulseCoreModel::CompilerPipeline"
    status: designed-only
    limits: "Logical stage topology; concrete pass implementations live in module design."
---

# PulseCore Compiler Pipeline Architecture

> Related: [Partitioning](#C01) | [Stage Mechanics & IRs](#C02) | [Verification Gates](#C03)

<a id="C01"></a>

## 1. Overall Design and Partitioning

<!-- document-kit:content:design:start -->
The `PulseCore` compiler splits into three execution-frequency bands so dynamic-shape inference never repeats load-time work or cache-hit compilation:

- **Load-time pipeline (Stages 1–3, once per model):** Parses input models, verifies operator schemas and target support, partitions `If/Else` regions, and packs shape-invariant weights once into `.pwpk`.
- **Per-request dynamic planner (Stage 4, every request):** Specializes active regions for the concrete input shape, plans zero-copy `DeviceArena` offsets, and queries the versioned `.pmc` cache.
- **Cache-miss NPU optimizer & codegen (Stages 5–7, miss only):** Runs Schedule DSL tiling, on-chip memory (OCM) allocation, multi-EU scheduling, and target plugin encoding only when no valid cache entry exists.

```mermaid
flowchart TB
    classDef load fill:#EEF2FF,stroke:#4F46E5,stroke-width:1.8px,color:#1E1B4B
    classDef dyn fill:#ECFEFF,stroke:#0891B2,stroke-width:1.8px,color:#083344
    classDef miss fill:#F5F3FF,stroke:#7C3AED,stroke-width:1.8px,color:#2E1065
    classDef cache fill:#ECFDF5,stroke:#059669,stroke-width:1.8px,color:#064E3B

    subgraph P_LOAD["Load Time (Once per Model)"]
        S1["Stage 1-2: Import, IrVerifier & Region Split"]:::load
        S3["Stage 3: Target Support Check & Shared .pwpk Pack"]:::load
        S1 --> S3
    end

    subgraph P_REQ["Per-Request (Dynamic Graph)"]
        S4["Stage 4: Concrete Shape, Arena & ExecPlanIR"]:::dyn
        KEY{"Lookup .pmc Cache"}:::cache
        S4 --> KEY
    end

    subgraph P_MISS["First Compile Only (Cache Miss)"]
        S5["Stage 5-6: Schedule DSL, OCM & Multi-EU -> EuTaskIR"]:::miss
        S7["Stage 7: Target Codegen Plugin & Offline Verify"]:::miss
        S5 --> S7
    end

    S8["Stage 8: Standalone Hetero Runtime"]:::cache

    S3 --> S4
    KEY -->|"Cache Hit"| S8
    KEY -->|"Cache Miss"| S5
    S7 -->|"Write Back .pmc"| S8
```

> **Figure C01-1 — Three-Band Compiler Pipeline:** Load-time stages run once per model, Stage 4 handles per-request dynamic shapes and cache lookup, and Stages 5–7 execute only on cache misses.

| Band | Stages | Trigger Frequency | Primary Output |
| --- | --- | --- | --- |
| **Load-Time Frontend** | Stage 1–3 | Once per model load | Verified `PulseIR`, region graph, shared `.pwpk` weights |
| **Dynamic Planner** | Stage 4 | Every inference request | Outer heterogeneous `ExecPlanIR` (DDR-only view) |
| **NPU Optimizer & Codegen** | Stage 5–7 | Cache-miss NPU subgraphs only | Inner `EuTaskIR` and opaque target `.pmc` payload |
<!-- document-kit:content:design:end -->

<a id="C02"></a>

## 2. Stage Mechanics and Intermediate Representations

<!-- document-kit:content:stages:start -->
### 2.1 Explicit Two-Layer Task IR Boundary

To keep heterogeneous host scheduling cleanly decoupled from chip-private hardware queues, the pipeline enforces two distinct task IRs:

- **Outer `ExecPlanIR` (Stage 4 output):** Sees only DDR arena buffers, NPU/DSP/CPU dispatch nodes, parameterized cache coherency barriers, and lazy `If/Else` predicates; completely unaware of on-chip OCM or local SRAM.
- **Inner `EuTaskIR` (Stage 5–6 output):** Scoped to a single NPU subgraph; expresses chip-agnostic `DmaTask`, `LocalPrefetchTask`, `ComputeTask`, and deadlock-checked `SyncTask` primitives over a three-tier memory view (`DDR` / `OCM` / `LOCAL_SRAM`).

### 2.2 Stage Responsibilities

1. **Stage 1–2 (Import & Verification):** Pluggable importers emit pure `PulseIR` and immediately pass through `IrVerifier` (`OpRegistry`-driven schema and symbolic shape checks) before region splitting.
2. **Stage 3 (Dispatch & Weight Packing):** Verifies every NPU operator against the active plugin's `TargetOpRegistry` dtype/attribute matrix, forbids silent CPU fallback, and delegates static-channel weight packing to the plugin once.
3. **Stage 4 (Dynamic Planning):** Evaluates `If/Else` conditions lazily (untaken branches perform zero compile, zero allocation, zero execution) and packs DDR activation lifetimes into a grow-only arena.
4. **Stage 5–7 (Schedule DSL, Multi-EU & Codegen):** Consumes a validated `SchedulePlan` to fuse and tile operators within plugin-declared OCM limits, statically checks sync DAGs, and emits bit-identical `.pmc` artifacts via the target plugin.
<!-- document-kit:content:stages:end -->

<a id="C03"></a>

## 3. Verification Gates, Hard Boundaries and Error Policy

<!-- document-kit:content:gates:start -->
### 3.1 Three-Tier Offline Verification Pyramid

| Tier | Scope | Checked Invariants | Chip Coupling |
| --- | --- | --- | --- |
| **Layer 1: Generic IR Checks** | `PulseIR`, `ExecPlanIR`, `EuTaskIR` | Op schema & shape soundness, output-tile coverage, zero read/write races, deadlock-free sync DAG, OCM reserve protection. | 100% chip-agnostic |
| **Layer 2: Target Hardware Checks** | Stage 7 plugin encoder | Legal target dtype/layout matrix, register constraint checks, hazard spacing, relocation bounds. | Encapsulated inside target plugin |
| **Layer 3: Numerical & Regression** | Reference oracle & board runs | Numerical tolerance against chip-agnostic reference forward and multi-input race regression. | Parameterized tolerance |

### 3.2 Red Lines and Error Policy

- **Controlled degradation must stay numerically equivalent and observable:** OCM fallback ladders (fused -> double-buffered -> single-buffered -> weight streaming) and online cache-format upgrades are allowed only when they preserve numerical equivalence and emit structured trace events.
- **Red-line violations fail fast:** Untrusted weight paths, schema mismatches, unsupported target dtypes, silent CPU fallbacks, OCM reserve violations, and sync cycles abort immediately with stage, operator, and remediation diagnostics.
<!-- document-kit:content:gates:end -->
