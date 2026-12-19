---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: interface
  template: boundary-protocol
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
    - docs/verification/pulsecore-verification.md#V02
diagrams:
  - id: I02-1
    kind: mermaid
    concern: container-envelope
    model_view: "PulseCoreModel::ArtifactContainer"
    status: designed-only
    limits: "Logical section layout; byte-level C structs are pinned in target_artifact.h."
---

# PulseCore Artifact Container and Plugin SPI Protocol

> Related: [Ownership](#I01) | [Envelope & Layout](#I02) | [Compatibility Matrix](#I03)

<a id="I01"></a>

## 1. Boundary and Ownership

<!-- document-kit:content:ownership:start -->
This protocol governs the boundary between the chip-agnostic `PulseCore` cache/runtime and isolated target SoC plugins:

| Artifact / Handle | Producer | Consumer | Lifetime & Freeing Rule |
| --- | --- | --- | --- |
| `.pmc` Generic Envelope | `MCodeCacheManager` | `MCodeCacheManager` & Runtime | Read-only `mmap` view; unmapped only after all referencing tasks drain. |
| `TargetPayloadSection` (opaque) | `TargetCodegenPlugin` | `DeviceExecutionHal` | Passed as immutable `(ptr, len)` slice; generic layers never parse its bytes. |
| `.pwpk` Shared Weights | `TargetWeightCodec` (load time) | Session `PersistentWeightPool` | Allocated once per session via HAL; freed only after all arenas and plugin handles destroy. |
<!-- document-kit:content:ownership:end -->

<a id="I02"></a>

## 2. Protocol Definitions and Data Layouts

<!-- document-kit:content:protocol:start -->
Every cached execution unit separates a **chip-agnostic fixed-endian envelope** from an **opaque target payload** so adding new SoCs requires zero container changes:

```mermaid
flowchart LR
    classDef env fill:#ECFEFF,stroke:#0891B2,stroke-width:1.8px,color:#083344
    classDef opq fill:#F5F3FF,stroke:#7C3AED,stroke-width:1.8px,color:#2E1065
    classDef wgt fill:#ECFDF5,stroke:#059669,stroke-width:1.8px,color:#064E3B

    HDR["GenericHmcHeader (Little-Endian)<br/>Magic, Container Ver, 7D Cache Key, target_id, Payload Ver"]:::env
    META["Region MetaTable (64B Aligned)<br/>Logical I/O, Arena Offsets, Barriers, Weight Refs"]:::env
    PAY["Opaque TargetPayloadSection<br/>Plugin-Owned Microcode & Relocations"]:::opq
    WP["Shared .pwpk Weight File (128B Aligned)<br/>Independent weight_codec_ver + Packed Slices"]:::wgt

    HDR --> META --> PAY
    META -.->|"Slice Offset Ref"| WP
```

> **Figure I02-1 — Generic Envelope vs Opaque Target Payload:** The cache manager validates only the generic header and region table, forwarding the opaque payload verbatim to the registered target plugin while referencing shared `.pwpk` weight slices.

- **Plugin ABI handshake:** Dynamic plugins expose one pure-C descriptor function returning `struct_size`, `plugin_abi_major.minor`, `target_id`, and a pure-C vtable—zero C++ STL types cross `dlopen`.
- **Cross-architecture determinism:** All envelope headers use explicit fixed-width little-endian fields and deterministic ordering so x86_64 AOT and ARM64 JIT produce byte-identical SHA-256 digests.
<!-- document-kit:content:protocol:end -->

<a id="I03"></a>

## 3. Validation, Error Domains and Compatibility

<!-- document-kit:content:compatibility:start -->
Every opened `.pmc` / `.pwpk` file runs a mandatory **probe-before-load** handshake:

| Probe Outcome | Online JIT / Hybrid Mode | Read-Only AOT-Only Mode | `.pwpk` Weight Reuse |
| --- | --- | --- | --- |
| **Same major, compatible minor, valid SHA-256** | Load directly (missing optional minor fields take defaults). | Load directly. | 100% reused. |
| **Major container/payload mismatch** | Emit `CACHE_MISS_FORMAT_UPGRADE` trace event, recompile via Stages 5–7, and atomically replace writable cache entry. | Fail fast with `ERR_ARTIFACT_INCOMPATIBLE` carrying actual vs required versions. | Reused whenever `weight_codec_major` and weight digest match. |
| **Bad magic, wrong `target_id`, or checksum corruption** | Emit `CACHE_MISS_CORRUPTED`, quarantine entry, and recompile cleanly. | Fail fast with `ERR_ARTIFACT_CORRUPTED`. | Rebuilt only if `.pwpk` itself fails verification. |
<!-- document-kit:content:compatibility:end -->
