---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: architecture
  template: architecture-overview
  language: zh-CN
  contract_sha256: "0000000000000000000000000000000000000000000000000000000000000000"
  digest_version: "4"
status: designed-only
revision: "1"
model_sources:
  - mbse/model/pulsecore.sysml
trace:
  requirements:
    - docs/requirements/pulsecore-requirements-zh.md#R101
  verification:
    - docs/verification/pulsecore-verification-zh.md#V101
diagrams:
  - id: B101-1
    kind: mermaid
    concern: system-io-overview
    model_view: "PulseCoreModel::PulseCoreSystem"
    status: designed-only
    limits: "概念级输入输出边界，不含二进制头布局与实测耗时。"
  - id: B102-1
    kind: mermaid
    concern: layered-architecture
    model_view: "PulseCoreModel::PulseCoreSystem"
    status: designed-only
    limits: "四层逻辑分层视图，具体头文件与构建目标归属模块详细设计。"
---

# PulseCore 后端架构总览

> 关联文档：[概述](#B101) | [整体分层架构](#B102) | [核心原则](#B103) | [延伸阅读](#B104)

<a id="B101"></a>

## 1. 概述

<!-- document-kit:content:overview:start -->
`PulseCore` 是一套基于便携 C++17 的纯后端 NPU 编译器与独立异构运行时，脱离传统整包推理引擎，面向多代边缘 NPU 芯片提供统一编译与执行能力。其边界按「**输入 → PulseCore 本身 → 输出**」划分如下：

**输入（支持主流模型格式，明确不做量化）**

- 支持直接导入 `ONNX`、`Safetensors`（零拷贝 `mmap`）与 `GGUF` 模型，并接收运行期动态输入张量；
- **明确非目标（不做量化）：** 彻底剥离前端量化与 PTQ 校准，模型一律按输入自身声明的量化或浮点精度直接编译执行。

**PulseCore 本身（编译、运行、调优与观测一体）**

- **板端 JIT 编译与运行：** 在 ARM64 目标板端（零 Python 依赖）直接完成`首次编译`并驱动硬件执行，产物自动写入本地缓存，后续同形状请求直接`缓存命中`跳过编译；
- **服务端离线编译（AOT）：** 在 x86_64 服务端复用同一套 C++17 核心完成交叉编译，导出与板端逐字节一致的可分发产物；
- **动态图与内建 Trace：** 原生支持动态符号维度（`SymDim`）与 `If/Else` 惰性分支求值，并内建`性能 Trace` 与逐层`精度 Trace`。

**输出**

- 板端硬件推理输出张量、可复用缓存产物（`.pmc` 微码 + 共享 `.pwpk` 权重）以及性能/精度 Trace 报告。

```mermaid
flowchart LR
    classDef input fill:#EEF2FF,stroke:#4F46E5,stroke-width:1.8px,color:#1E1B4B
    classDef core fill:#ECFEFF,stroke:#0891B2,stroke-width:1.8px,color:#083344
    classDef output fill:#ECFDF5,stroke:#059669,stroke-width:1.8px,color:#064E3B

    subgraph INPUT["Input (No Quantization / No PTQ)"]
        IN_MODEL["ONNX / Safetensors / GGUF<br/>Pre-Quantized or Float"]:::input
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

    IN_MODEL --> C_COMP
    IN_TENSOR --> C_JIT
    C_AOT --> OUT_ART
    C_JIT <--> OUT_ART
    C_JIT --> OUT_RES
    C_JIT -.-> OUT_TR
```

> **图 B101-1 — PulseCore 输入、核心能力与输出总览：** 上游已量化或浮点模型（不做量化）经统一 C++17 动态编译器进入服务端离线 AOT 或板端 JIT/运行时，输出推理结果、可复用缓存与 Trace 报告。

### 1.1 两种编译运行模式（板端 JIT vs 服务端离线 AOT）

| 模式 | 运行环境 | 典型入口 | 工作方式与缓存衔接 |
| --- | --- | --- | --- |
| **板端 JIT 与运行** | 目标开发板（ARM64，零 Python） | C/C++17 API、`pulse-run --jit` | 按实际输入形状触发`首次编译`并写入本地 `.pmc`/`.pwpk` 缓存；后续同形状请求直接`缓存命中`跳过编译。 |
| **服务端离线编译（AOT）** | 服务器（x86_64） | `pulse-compile`、C/C++17 API | 提前离线交叉编译导出逐字节一致的产物与 Manifest；板端仅部署纯运行库即可通过`缓存命中`直接执行。 |
<!-- document-kit:content:overview:end -->

<a id="B102"></a>

## 2. 整体分层架构与核心流程

<!-- document-kit:content:architecture:start -->
`PulseCore` 划分为四层主体结构：顶部为横向并行的对外入口，中间为纵向串联的芯片无关编译核心与独立运行时，底部为横向并行的多芯片目标插件：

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

> **图 B102-1 — PulseCore 四层整体架构：** 顶部 3 类入口横向并行接入，中间编译核心与缓存/运行时自上而下顺序串联（缓存命中绕过 NPU 优化直达缓存加载），底层多芯片插件横向并行隔离各代硬件细节。

| 核心模块 | 职责边界 | 归属文档 |
| --- | --- | --- |
| **对外入口层** | 提供稳定 C11 ABI、Header-only C++17 RAII 封装与分离式 CLI，彻底隐藏内部 IR 与厂商驱动符号。 | `docs/interfaces/artifact-protocol-zh.md#I101` |
| **模型导入与 PulseIR** | 解析 ONNX/Safetensors/GGUF 为 `PulseIR`，并经 `OpRegistry` 强制校验算子 Schema 与形状一致性。 | `docs/design/pulseir-opset-zh.md#D101` |
| **动态规划与缓存** | 按具体形状与命中分支物化执行计划、规划零拷贝 Arena 偏移并查询版本化 `.pmc` 缓存。 | `docs/architecture/pulsecore-pipeline-zh.md#C101` |
| **Schedule DSL 与 NPU 优化** | 基于目标插件能力描述驱动片上融合、多轴切分、OCM 分配与多核流水排程。 | `docs/architecture/pulsecore-pipeline-zh.md#C102` |
| **多芯片目标插件** | 隔离各芯片能力表、`TargetOpRegistry` 数制矩阵、微码编码与极薄硬件提交 HAL。 | `docs/interfaces/artifact-protocol-zh.md#I102` |

### 2.1 四条硬隔离边界

1. **通用层零芯片硬编码：** 编译核心、动态内存规划、通用容器外框与运行时严禁写死单芯片常量或厂商头文件。
2. **对称插件扩展：** 接入新芯片只需注册新插件（提供能力描述、算子支持矩阵、编码与 HAL），通用层零改动。
3. **对外接口与内部实现物理隔离：** 公共头文件仅暴露不透明句柄，彻底隐藏 `PulseIR` 与内部调度类。
4. **板端零 Python：** 全链路便携 C++17，且编译库与纯运行库可物理拆分部署。
<!-- document-kit:content:architecture:end -->

<a id="B103"></a>

## 3. 核心隔离边界与设计原则

<!-- document-kit:content:principles:start -->
1. **纯后端定位、默认全走 NPU：** 彻底剥离前端量化复杂度，默认全部算子下沉 NPU，严禁静默 CPU 回退掩盖性能劣化。
2. **绝不假设输入模型合法：** 所有导入器出口强制通过 `OpRegistry` 与 `TargetOpRegistry` 校验门禁，把缺陷拦截在编译最前端。
3. **按执行频次切分、跨形状共享权重：** 形状无关解析与权重打包在加载期只做一次，运行期仅对未命中子图触发 NPU 编译。
4. **机制与调度策略分离：** 默认策略与重点模型 Recipe 均通过声明式 Schedule DSL 表达，避免启发式代码污染编译器内核。
<!-- document-kit:content:principles:end -->

<a id="B104"></a>

## 4. 延伸阅读

<!-- document-kit:content:reading:start -->
- **编译流水线与阶段机制：** `docs/architecture/pulsecore-pipeline-zh.md#C101`（编译流水线）
- **IR、OpSpec 与反污染模块分层：** `docs/design/pulseir-opset-zh.md#D101`（PulseIR 与算子注册表）
- **容器格式与插件接口协议：** `docs/interfaces/artifact-protocol-zh.md#I101`（产物容器与插件 SPI）
- **系统需求与验证策略：** `docs/requirements/pulsecore-requirements-zh.md#R101` / `docs/verification/pulsecore-verification-zh.md#V101`
<!-- document-kit:content:reading:end -->
