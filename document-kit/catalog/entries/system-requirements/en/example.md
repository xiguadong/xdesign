---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: requirements
  template: system-requirements
  language: en
  contract_sha256: "0000000000000000000000000000000000000000000000000000000000000000"
  digest_version: "4"
status: proposed
revision: "1"
model_sources:
  - mbse/model/pulsecore.sysml
trace:
  architecture:
    - docs/architecture/pulsecore-overview.md#B01
  verification:
    - docs/verification/pulsecore-verification.md#V01
---

# PulseCore Backend System Requirements

> Related: [Goals & Non-Goals](#R01) | [Requirements](#R02) | [Acceptance Conditions](#R03)

<a id="R01"></a>

## 1. Goals, Scope and Non-Goals

<!-- document-kit:content:scope:start -->
`PulseCore` delivers a standalone C++17 neural-network compiler and heterogeneous runtime supporting both on-board ARM64 JIT and server-side x86_64 offline AOT compilation.

**Explicit Non-Goals**

- **No quantization or PTQ calibration:** Upstream tooling owns quantization; `PulseCore` compiles and runs pre-quantized and floating-point models as supplied.
- **No silent CPU fallback:** Operators unsupported on the target NPU must fail fast unless explicitly assigned by the caller.
<!-- document-kit:content:scope:end -->

<a id="R02"></a>

## 2. Delivery Targets and Requirements

<!-- document-kit:content:requirements:start -->
| ID | Requirement | Rationale |
| --- | --- | --- |
| `REQ-01` | Support `ONNX`, `Safetensors`, and `GGUF` inputs with declarative schema, symbolic shape, and target dtype verification prior to scheduling. | Eliminates implicit trust in malformed upstream models and catches unsupported dtypes with actionable diagnostics. |
| `REQ-02` | Execute dynamic shapes (`SymDim`) and `If/Else` branches lazily, reusing shared `.pwpk` weights and cached `.pmc` microcode across matching shapes. | Prevents redundant compilation latency and storage bloat from static multi-batch copies. |
| `REQ-03` | Produce byte-identical `.pmc`/`.pwpk` artifacts between x86_64 AOT and ARM64 JIT builds, with safe version negotiation on upgrade. | Enables seamless server pre-compilation and crash-safe on-board cache hits. |
| `REQ-04` | Isolate all chip-private capabilities, dtype matrices, encoding, and driver calls behind versioned SoC plugins. | Keeps common compiler and runtime layers unchanged when onboarding new SoC generations. |
<!-- document-kit:content:requirements:end -->

<a id="R03"></a>

## 3. Measurable Acceptance Conditions

<!-- document-kit:content:acceptance:start -->
| Requirement | Measurable Acceptance Condition | Planned Verification |
| --- | --- | --- |
| `REQ-01` | 100% of malformed schema, shape-mismatch, and illegal-dtype negative fixtures reject at Gates 1–3 with structured op diagnostics. | `VER-IR-02`, `VER-IR-03` (`docs/verification/pulsecore-verification.md#V03`) |
| `REQ-02` | Untaken `If/Else` branches incur 0 compile calls and 0 device bytes; repeated concrete shapes achieve cache hit without entering Stages 5–7. | `VER-DYN-01` (`docs/verification/pulsecore-verification.md#V03`) |
| `REQ-03` | SHA-256 digests of x86_64 AOT and ARM64 JIT artifacts match 100% bit-for-bit; incompatible major cache files recompile online and fail fast in AOT-only mode. | `VER-CACHE-01` (`docs/verification/pulsecore-verification.md#V03`) |
| `REQ-04` | Static include/symbol audit confirms zero vendor SDK headers or SoC constants inside `include/pulse/` and `src/internal/`. | `VER-IR-01` (`docs/verification/pulsecore-verification.md#V03`) |
<!-- document-kit:content:acceptance:end -->
