---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: requirements
  template: system-requirements
  language: zh-CN
  contract_sha256: "0000000000000000000000000000000000000000000000000000000000000000"
  digest_version: "4"
status: proposed
revision: "1"
model_sources:
  - mbse/model/pulsecore.sysml
trace:
  architecture:
    - docs/architecture/pulsecore-overview-zh.md#B101
  verification:
    - docs/verification/pulsecore-verification-zh.md#V101
---

# PulseCore 后端系统需求规范

> 关联文档：[目标与非目标](#R101) | [系统需求](#R102) | [验收条件](#R103)

<a id="R101"></a>

## 1. 目标、范围与非目标

<!-- document-kit:content:scope:start -->
`PulseCore` 交付一套基于便携 C++17 的纯后端 NPU 编译器与独立异构运行时，统一支持板端 ARM64 实时编译（JIT）与服务端 x86_64 离线编译（AOT）。

**明确非目标（Non-Goals）**

- **不做量化与 PTQ 校准：** 量化由上游工具链完成，`PulseCore` 严格按输入模型声明的量化或浮点精度直接编译运行。
- **不做静默 CPU 回退：** 未经调用方显式指定时，目标 NPU 不支持的算子一律 Fail-Fast 报错，杜绝静默回退掩盖性能劣化。
<!-- document-kit:content:scope:end -->

<a id="R102"></a>

## 2. 交付目标与系统需求

<!-- document-kit:content:requirements:start -->
| 编号 | 需求陈述 | 工程依据 |
| --- | --- | --- |
| `REQ-01` | 支持 `ONNX`、`Safetensors`、`GGUF` 导入，并在排程前执行声明式算子 Schema、符号形状与目标芯片数制校验。 | 消除「假设输入合法」隐患，在前端即给出定位到具体算子的报错信息。 |
| `REQ-02` | 原生支持动态形状（`SymDim`）与 `If/Else` 惰性求值，跨形状复用共享 `.pwpk` 权重与 `.pmc` 缓存。 | 避免静态多 Batch 副本导致的编译耗时膨胀与存储浪费。 |
| `REQ-03` | x86_64 离线 AOT 与 ARM64 板端 JIT 产出 `.pmc`/`.pwpk` 逐字节一致，且格式升级具备安全探测与降级重编能力。 | 支撑服务端预编分发与板端断电安全`缓存命中`运行。 |
| `REQ-04` | 全部芯片能力表、数制矩阵、微码编码与驱动调用收口在版本化目标插件内。 | 确保扩展新芯片时通用编译核心与运行时零改动。 |
<!-- document-kit:content:requirements:end -->

<a id="R103"></a>

## 3. 可测验收条件与追溯

<!-- document-kit:content:acceptance:start -->
| 需求编号 | 可测验收条件 | 计划验证用例 |
| --- | --- | --- |
| `REQ-01` | 非法 Schema、形状冲突与芯片不支持数制负向用例 100% 在 Gate 1–3 被拦截并输出结构化诊断。 | `VER-IR-02`、`VER-IR-03`（`docs/verification/pulsecore-verification-zh.md#V103`） |
| `REQ-02` | 未命中 `If/Else` 分支编译次数与分配字节均为 0；重复形状请求直接`缓存命中`跳过 Stage 5–7。 | `VER-DYN-01`（`docs/verification/pulsecore-verification-zh.md#V103`） |
| `REQ-03` | x86_64 AOT 与 ARM64 JIT 产物 SHA-256 100% 逐字节一致；主版本不兼容缓存文件在线安全重编、只读 AOT 模式明确报错。 | `VER-CACHE-01`（`docs/verification/pulsecore-verification-zh.md#V103`） |
| `REQ-04` | 静态头文件与符号审计确认 `include/pulse/` 与 `src/internal/` 零厂商 SDK 头文件与零单芯片常量。 | `VER-IR-01`（`docs/verification/pulsecore-verification-zh.md#V103`） |
<!-- document-kit:content:acceptance:end -->
