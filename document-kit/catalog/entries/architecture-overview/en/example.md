---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: architecture
  template: architecture-overview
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
  verification:
    - docs/verification/pulsecore-verification.md#V01
diagrams:
  - id: B01-1
    kind: mermaid
    concern: system-io-overview
    model_view: "PulseCoreModel::PulseCoreSystem"
    status: designed-only
    limits: "Conceptual I/O boundary; excludes binary header layouts and runtime benchmarks."
  - id: B02-1
    kind: mermaid
    concern: layered-architecture
    model_view: "PulseCoreModel::PulseCoreSystem"
    status: designed-only
    limits: "Logical four-layer separation; concrete CMake targets live in module design."
---

# PulseCore Backend Architecture Overview

> Related: [Overview](#B01) | [Layered Architecture](#B02) | [Design Principles](#B03) | [Further Reading](#B04)

<a id="B01"></a>

## 1. Overview

<!-- document-kit:content:overview:start -->
`PulseCore` is a portable C++17 neural-network compiler and standalone heterogeneous runtime targeting edge NPU SoCs without legacy monolithic runtime wrappers. Its boundary splits cleanly into **Input -> PulseCore -> Output**:

**Inputs (mainstream model formats, explicitly no quantization)**

- Accepts `ONNX`, `Safetensors` (zero-copy `mmap`), and `GGUF` models together with runtime dynamic input tensors.
- **Explicit Non-Goal — No Quantization:** `PulseCore` performs zero post-training quantization (PTQ) or calibration; models compile and run strictly in the quantized or floating-point precision declared by the input.

**PulseCore Core (compile, execute, tune, and observe)**

- **On-Board JIT & Execution:** Compiles and executes directly on ARM64 target boards with zero Python dependencies, automatically persisting compiled microcode to local cache so repeated shapes take the cache-hit path.
- **Server Offline AOT:** Reuses the exact same C++17 core on x86_64 hosts to cross-compile bit-identical artifacts for thin board deployment.
- **Dynamic Graphs & Built-in Trace:** Natively handles symbolic shapes (`SymDim`) and lazy `If/Else` branches, with built-in performance timelines and per-layer numerical bisection.

**Outputs**

- Direct hardware inference output tensors, reusable versioned cache artifacts (`.pmc` microcode + shared `.pwpk` weights), and performance/accuracy trace reports.

```mermaid
flowchart LR
    classDef input fill:#EEF2FF,stroke:#4F46E5,stroke-width:1.8px,color:#1E1B4B
    classDef core fill:#ECFEFF,stroke:#0891B2,stroke-width:1.8px,color:#083344
    classDef output fill:#ECFDF5,stroke:#059669,stroke-width:1.8px,color:#064E3B

    subgraph INPUT["Input (No Quantization / No PTQ)"]
        IN_ONNX["ONNX / Safetensors / GGUF<br/>Pre-Quantized or Float"]:::input
        IN_TENSOR["Runtime Input Tensors<br/>Dynamic Shapes & Conditions"]:::input
    end

    subgraph CORE["PulseCore (Portable C++17)"]
        C_COMP["Dynamic Compiler & Schedule DSL<br/>Multi-Chip Plugins"]:::core
        C_AOT["Server Offline AOT (x86_64)"]:::core
        C_JIT["Board JIT & Runtime (ARM64)"]:::core
        C_COMP --> C_AOT
        C_COMP --> C_JIT
    end

    subgraph OUTPUT["Output"]
        OUT_ART["Reusable Artifacts<br/>.pmc + Shared .pwpk"]:::output
        OUT_RES["Inference Output Tensors"]:::output
        OUT_TR["Perf & Accuracy Trace"]:::output
    end

    IN_ONNX --> C_COMP
    IN_TENSOR --> C_JIT
    C_AOT --> OUT_ART
    C_JIT <--> OUT_ART
    C_JIT --> OUT_RES
    C_JIT -.-> OUT_TR
```

> **Figure B01-1 — PulseCore Input, Core, and Output Overview:** Pre-quantized or float models (with no PTQ) flow through one shared C++17 dynamic compiler into either x86_64 offline AOT or ARM64 on-board JIT/runtime, producing reusable cache files, inference tensors, and trace reports.

### 1.1 Compilation and Execution Modes

| Mode | Host Environment | Typical Entrypoints | Cache Interaction |
| --- | --- | --- | --- |
| **On-Board JIT & Run** | ARM64 board (zero Python) | C/C++17 API, `pulse-run --jit` | First compile populates local `.pmc`/`.pwpk` cache; subsequent matching shapes hit cache and skip NPU compilation. |
| **Server Offline AOT** | x86_64 server | `pulse-compile`, C/C++17 API | Cross-compiles bit-identical `.pmc`/`.pwpk` + manifest offline; board deploys a thin runtime library and runs directly via cache hit. |
<!-- document-kit:content:overview:end -->

<a id="B02"></a>

## 2. Layered Architecture and Core Flow

<!-- document-kit:content:architecture:start -->
`PulseCore` separates into four horizontal layers—parallel user entrypoints at the top, a sequential chip-agnostic compiler core and standalone runtime in the middle, and parallel target plugins at the bottom:

```mermaid
flowchart TB
    classDef entry fill:#EEF2FF,stroke:#4F46E5,stroke-width:1.8px,color:#1E1B4B
    classDef core fill:#ECFEFF,stroke:#0891B2,stroke-width:1.8px,color:#083344
    classDef cache fill:#ECFDF5,stroke:#059669,stroke-width:1.8px,color:#064E3B
    classDef spi fill:#F5F3FF,stroke:#7C3AED,stroke-width:1.8px,color:#2E1065

    subgraph L1["1. User Entrypoints (Parallel)"]
        E_API["C / C++17 Public API"]:::entry
        E_CLI["CLI (pulse-compile / pulse-run)"]:::entry
        E_PLUG["Framework Backend Plugin"]:::entry
    end

    subgraph L2["2. Chip-Agnostic Compiler Core (Sequential)"]
        C_FE["Model Importers & IrVerifier"]:::core
        C_IR["Dynamic Shape, Lazy If/Else & Arena"]:::core
        C_NPU["Schedule DSL & Multi-EU Optimizer"]:::core
        C_FE --> C_IR --> C_NPU
    end

    subgraph L3["3. Cache & Standalone Runtime (Sequential)"]
        R_CACHE["Versioned Microcode Cache (.pmc/.pwpk)"]:::cache
        R_EXEC["Standalone Hetero Runtime (NPU/DSP/CPU)"]:::core
        R_CACHE --> R_EXEC
    end

    subgraph L4["4. Target SoC Plugins (Parallel)"]
        P_V1["SoC-A Plugin (Primary)"]:::spi
        P_V2["SoC-B Plugin (Reserved)"]:::spi
    end

    E_API & E_CLI & E_PLUG --> C_FE
    C_IR -->|"Cache Hit"| R_CACHE
    C_NPU -->|"Target Codegen"| R_CACHE
    R_EXEC --> P_V1 & P_V2
```

> **Figure B02-1 — PulseCore Four-Layer Architecture:** Parallel entrypoints enter a vertical chip-agnostic compiler and runtime pipeline (with a cache-hit bypass around NPU optimization) and delegate chip-private encoding and hardware submission to parallel SoC plugins.

| Subsystem | Core Responsibility | Owning Specification |
| --- | --- | --- |
| **Public Entrypoints** | Stable C11 ABI, header-only C++17 RAII wrapper, and split compile/run CLIs; hides all internal IR and vendor SDK symbols. | `docs/interfaces/artifact-protocol.md#I01` |
| **Importers & PulseIR** | Parse ONNX/Safetensors/GGUF into `PulseIR` and enforce schema/shape checks via `OpRegistry` before any optimization runs. | `docs/design/pulseir-opset.md#D01` |
| **Dynamic Planner & Cache** | Resolve concrete shapes and active `If/Else` regions, plan zero-copy arena offsets, and look up versioned `.pmc` cache entries. | `docs/architecture/pulsecore-pipeline.md#C01` |
| **Schedule DSL & NPU Core** | Drive on-chip fusion, multi-axis tiling, OCM allocation, and multi-EU scheduling strictly from plugin capability descriptors. | `docs/architecture/pulsecore-pipeline.md#C02` |
| **Target SoC Plugins** | Isolate chip capability tables, `TargetOpRegistry` dtype matrices, microcode encoding, and thin device submission HALs. | `docs/interfaces/artifact-protocol.md#I02` |

### 2.1 Hard Isolation Boundaries

1. **Zero chip hardcoding in common layers:** Stages 1–6, dynamic arena planning, generic `.pmc`/`.pwpk` envelopes, and the runtime never hardcode SoC constants or vendor headers.
2. **Symmetric plugin extension:** Adding a new SoC registers one plugin implementing capabilities, target op checks, codegen, and device HAL without modifying common code.
3. **Physical public/internal wall:** Public headers expose opaque handles only; `PulseIR`, passes, and vendor drivers remain link-hidden internals.
4. **Zero Python on board:** The entire compile/run chain is portable C++17, and the runtime library links independently for thin AOT deployments.
<!-- document-kit:content:architecture:end -->

<a id="B03"></a>

## 3. Core Boundaries and Design Principles

<!-- document-kit:content:principles:start -->
1. **Pure backend scope with explicit default NPU placement:** Leave quantization upstream and assign operators to NPU by default—forbid silent CPU fallbacks that hide severe latency regressions.
2. **Never assume upstream models are valid:** Every importer exits through declarative `OpRegistry` and `TargetOpRegistry` gates before optimization or code generation.
3. **Split execution by frequency and share weights across shapes:** Run shape-independent parsing and weight packing once at load time, keep per-request planning minimal, and trigger NPU compilation only on cache misses.
4. **Separate scheduling policy from compiler mechanism:** Encode default and model-specific schedules via Schedule DSL rather than scattering model heuristics inside core passes.
<!-- document-kit:content:principles:end -->

<a id="B04"></a>

## 4. Further Reading

<!-- document-kit:content:reading:start -->
- **Compiler pipeline & IR stages:** `docs/architecture/pulsecore-pipeline.md#C01` (Compiler Pipeline)
- **IR, OpSpec & anti-pollution module boundaries:** `docs/design/pulseir-opset.md#D01` (PulseIR Core & OpRegistry)
- **Container format & plugin ABI protocol:** `docs/interfaces/artifact-protocol.md#I01` (Artifact & Plugin Protocol)
- **Requirements & verification:** `docs/requirements/pulsecore-requirements.md#R01` and `docs/verification/pulsecore-verification.md#V01`
<!-- document-kit:content:reading:end -->
