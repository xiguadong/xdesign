---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: verification
  template: verification-plan
  language: en
  contract_sha256: "0000000000000000000000000000000000000000000000000000000000000000"
  digest_version: "4"
status: planned
revision: "1"
model_sources:
  - mbse/model/pulsecore.sysml
trace:
  requirements:
    - docs/requirements/pulsecore-requirements.md#R02
  design:
    - docs/design/pulseir-opset.md#D04
---

# PulseCore Planned Verification Strategy

> Related: [Scope](#V01) | [Oracles & Limits](#V02) | [Planned Cases](#V03)

<a id="V01"></a>

## 1. Verification Scope and Acceptance Criteria

<!-- document-kit:content:scope:start -->
This document specifies **planned** verification methods, oracles, and pass criteria for `PulseCore`. Executed test runs, exact commit hashes, and verdicts belong in immutable operational records—listing a case here never implies execution.

**Product Acceptance Bar:** Across the reference model suite, `PulseCore` must match baseline pass rate, inference latency, and numerical accuracy while meeting compile-time and cache-reuse targets.
<!-- document-kit:content:scope:end -->

<a id="V02"></a>

## 2. Environments, Methods and Oracles

<!-- document-kit:content:methods:start -->
| Tier | Environment | Oracle / Ground Truth | Honest Limits (What This Tier Cannot Prove) |
| --- | --- | --- | --- |
| **Static Audit** | Host CI (`x86_64`) | Header include graph, ELF exported symbol table, SysML/doc trace checks. | Cannot prove runtime correctness, performance, or hardware behavior. |
| **Unit & IR Gates** | Host (`x86_64`) & ARM64 | `OpRegistry` schema fixtures, `TargetOpRegistry` matrices, `FP64` reference forward. | Cannot prove SoC DMA timing, cache coherency, or driver stability. |
| **Cross-Arch Cache** | Host (`x86_64`) + ARM64 | Bit-exact SHA-256 comparison of `.pmc`/`.pwpk` outputs and fault-injection probes. | Requires real target hardware for execution latency validation. |
| **Target Hardware** | Authorized target SoC board | Reference baseline outputs (cosine/max-abs tolerance) and steady-state latency counters. | Runs only with explicit hardware authorization; gated behind Layers 1–2. |
<!-- document-kit:content:methods:end -->

<a id="V03"></a>

## 3. Planned Verification Cases and Pass Gates

<!-- document-kit:content:cases:start -->
| Case ID | Linked Req | Environment | Inputs & Procedure | Measurable Pass Criterion | Status |
| --- | --- | --- | --- | --- | --- |
| `VER-IR-01` | `REQ-04` | Static Audit | Scan `include/pulse/` and `src/internal/` headers and linked symbol tables. | Zero vendor headers, zero chip constants, only `pulse_*` exported symbols. | Planned |
| `VER-IR-02` | `REQ-01` | Unit | Feed missing-slot, invalid-attr, and shape-mismatch models into `IrVerifier`. | 100% reject at Gate 2 with exact failing `op_name` and diagnostic code. | Planned |
| `VER-IR-03` | `REQ-01` | Unit | Register two SoC plugins simultaneously and submit unsupported dtype combinations. | Correct per-SoC accept/reject matrix with zero cross-plugin state bleed. | Planned |
| `VER-DYN-01` | `REQ-02` | Unit + Board | Run dynamic-shape `If/Else` graph across 4 resolutions and alternating branches. | Untaken branch has 0 compile calls; repeat shapes take cache-hit path cleanly. | Planned |
| `VER-CACHE-01` | `REQ-03` | Host + ARM64 | Cross-compile on x86_64 and JIT-compile on ARM64; inject major-version mismatch. | 100% identical SHA-256 digests; online mode recompiles cleanly; AOT-only fails fast. | Planned |
<!-- document-kit:content:cases:end -->
