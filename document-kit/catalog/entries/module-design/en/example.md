---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: design
  template: module-design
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
  architecture:
    - docs/architecture/pulsecore-pipeline.md#C02
  verification:
    - docs/verification/pulsecore-verification.md#V02
diagrams:
  - id: D01-1
    kind: svg
    concern: physical-module-layering
    asset: assets/module-layering.svg
    model_view: "PulseCoreModel::PulseIRCore"
    status: "renderable-now; designed-only"
    limits: "Module dependency direction only; excludes CMake build flags."
  - id: D03-1
    kind: mermaid
    concern: validation-gates
    model_view: "PulseCoreModel::OpRegistry"
    status: designed-only
    limits: "Shows mandatory three-gate sequence; excludes individual operator math rules."
---

# PulseIR Core, OpSpec and Orthogonal Registry Design

> Related: [Physical Boundaries](#D01) | [Registries](#D02) | [Validation Gates](#D03) | [Source Projection](#D04)

<a id="D01"></a>

## 1. Scope and Physical Boundaries

<!-- document-kit:content:boundaries:start -->
To prevent `ir/` headers from absorbing parser formats, chip-private alignment flags, and reference forward math, the IR and operator subsystem is physically partitioned into six single-responsibility modules:

![PulseIR Physical Module Layering](assets/module-layering.svg)

> **Figure D01-1 — PulseIR Physical Module Layering:** Dependency arrows point strictly inward toward `ir/` and `opset/`, isolating importers, optional reference evaluators, generic passes, and per-SoC target plugins.

| Module Directory | Owns (Single Authority) | Strictly Forbidden (Anti-Pollution Wall) |
| --- | --- | --- |
| `ir/` | Pure graph data: `DType`, `SymDim`, `QuantParam`, `Tensor`, `OpNode`, `Region`, `Graph`. | ONNX/GGUF parser enums, chip-private fields, Pass logic, reference `forward()` math, file I/O. |
| `opset/` | Declarative `OpSpec`, global `OpRegistry`, `IrVerifier`, and per-family `verify_schema` / `infer_shape_dtype`. | Target-chip dtype limits, vendor headers, hardware register constants. |
| `importers/` | Format readers (`onnx/`, `safetensors/`, `gguf/`) mapping external models into `PulseIR`. | Bypassing `IrVerifier` or mutating global operator definitions. |
| `passes/` | Chip-agnostic passes (region split, dispatch, arena, side tables). | Hardcoded node-name checks, ad-hoc string `if/else` op tables, chip constants. |
| `reference/` | Optional chip-agnostic `FP64` forward evaluators and accuracy-bisect hooks. | Linking into production thin runtime binaries. |
| `targets/<soc>/` | Per-chip `TargetOpRegistry` (legal dtype matrix, layout/attribute checker) and private `SideTable` hooks. | Mutating global `OpRegistry` singletons or importing sibling SoC headers. |
<!-- document-kit:content:boundaries:end -->

<a id="D02"></a>

## 2. Core Data Structures and Extension Model

<!-- document-kit:content:model:start -->
### 2.1 Two Orthogonal Registries

Chip-agnostic operator semantics and chip-specific hardware support evolve independently and therefore live in two orthogonal registries:

1. **Global `OpRegistry` (`OpSpec`, chip-agnostic):** Unifies built-in and custom operators. Each `OpSpec` declares input/constant/optional/output slot schemas, attribute whitelist with types and defaults, quantization metadata rules, semantic tags, `verify_schema()`, `infer_shape_dtype()` (supporting `SymDim`), and an optional reference forward hook registered from `reference/`.
2. **Per-Plugin `TargetOpRegistry` (isolated by `(target_id, op_type)`):** Unlike global-singleton overrides, every SoC plugin owns its own registry table declaring legal `(in_dtype, weight_dtype, bias_dtype, out_dtype)` combinations, supported tensor layouts, `check_target_support()` hardware bounds (e.g., max kernel/stride), and chip-specific normalization hooks whose outputs are stored in a pass-local `SideTable` rather than mutating `OpNode`.
<!-- document-kit:content:model:end -->

<a id="D03"></a>

## 3. Validation Gates, Lifecycle and Error Handling

<!-- document-kit:content:lifecycle:start -->
To eliminate the implicit assumption that upstream models are always well-formed, every model traverses three mandatory fail-fast verification gates:

```mermaid
flowchart LR
    classDef imp fill:#EEF2FF,stroke:#4F46E5,stroke-width:1.8px,color:#1E1B4B
    classDef gate fill:#FFFBEB,stroke:#D97706,stroke-width:1.8px,color:#451A03
    classDef ok fill:#ECFDF5,stroke:#059669,stroke-width:1.8px,color:#064E3B

    RAW["External Model<br/>ONNX / Safetensors / GGUF"]:::imp
    G1["Gate 1: Importer Sandbox<br/>Version, Path & Byte Bounds"]:::gate
    G2["Gate 2: IrVerifier (OpRegistry)<br/>DAG/SSA, OpSpec Schema & SymDim Shape"]:::gate
    G3["Gate 3: TargetSupportVerifier<br/>Per-SoC Dtype Matrix & HW Bounds"]:::gate
    READY["Verified PulseIR Ready for Stage 4"]:::ok

    RAW --> G1 --> G2 --> G3 --> READY
```

> **Figure D03-1 — Mandatory Three-Gate Input Verification Chain:** Malformed weight files, invalid operator schemas/shapes, and unsupported target chip dtypes are rejected deterministically before scheduling begins.

- **Ownership & lifetime:** `Graph` owns `Tensor` and `OpNode` arenas by value; `OpRegistry` entries are immutable after process initialization; per-pass chip normalization outputs live in transient `SideTable` objects freed when the compilation request ends.
- **Failure policy:** Any gate failure aborts compilation with structured diagnostics (`gate`, `op_name`, `op_type`, `reason`) and leaves active sessions untouched.
<!-- document-kit:content:lifecycle:end -->

<a id="D04"></a>

## 4. Source Projection and Verification Hooks

<!-- document-kit:content:projection:start -->
| Design Element | Planned Source Path | Planned Verification Hook |
| --- | --- | --- |
| `PulseIRCore` | `include/pulse/ir/graph.hpp`, `src/ir/graph.cpp` | `VER-IR-01` (header-isolation static check & DAG invariants) |
| `OpRegistry` & `IrVerifier` | `include/pulse/opset/op_registry.hpp`, `src/opset/ir_verifier.cpp` | `VER-IR-02` (negative schema, missing slot, and shape-mismatch tests) |
| `TargetOpRegistry` | `include/pulse/spi/target_op_registry.hpp`, `src/targets/<soc>/op_support.cpp` | `VER-IR-03` (multi-SoC concurrent dtype matrix & rejection tests) |
<!-- document-kit:content:projection:end -->
