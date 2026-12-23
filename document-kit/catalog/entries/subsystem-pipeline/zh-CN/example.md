---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: architecture
  template: subsystem-pipeline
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
  design:
    - docs/design/pulseir-opset-zh.md#D101
diagrams:
  - id: C101-1
    kind: mermaid
    concern: pipeline-stages
    model_view: "PulseCoreModel::CompilerPipeline"
    status: designed-only
    limits: "逻辑阶段拓扑，具体 Pass 实现与类边界归属模块详细设计。"
---

# PulseCore 编译流水线架构

> 关联文档：[总体切分](#C101) | [分阶段与 IR](#C102) | [校验门禁](#C103)

<a id="C101"></a>

## 1. 总体设计与核心切分

<!-- document-kit:content:design:start -->
`PulseCore` 编译核心按执行频次切分为三段，避免动态图推理在每次请求时重复做加载期解析或重复编译：

- **加载期前端（Stage 1–3，每模型 1 次）：** 导入模型、执行算子 Schema 与目标芯片支持性校验、切分 `If/Else` Region，并一次性打包共享权重 `.pwpk`。
- **运行期动态规划（Stage 4，每次请求）：** 按实际输入形状与命中分支物化执行计划、规划零拷贝 `DeviceArena` 偏移并查 `.pmc` 缓存。
- **NPU 优化与代码生成（Stage 5–7，仅缓存未命中）：** 仅对未命中子图运行 Schedule DSL 切分、片上 OCM 分配、多 EU 排程与插件编码。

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

> **图 C101-1 — 三段式编译流水线总览：** 加载期处理每模型仅跑一次，Stage 4 负责每次请求的动态规划与缓存查表，Stage 5–7 仅在缓存未命中时触发并回填 `.pmc`。

| 分段 | 涵盖阶段 | 触发频次 | 核心输出 |
| --- | --- | --- | --- |
| **加载期前端** | Stage 1–3 | 每模型加载 **1 次** | 通过校验的 `PulseIR`、控制流 Region 图与共享 `.pwpk` |
| **运行期动态规划** | Stage 4 | **每次请求**活跃分支 | 外层异构执行计划 `ExecPlanIR`（仅见 DDR） |
| **NPU 优化与编码** | Stage 5–7 | 仅**缓存未命中**子图 | 内层微任务 `EuTaskIR` 与不透明目标 `.pmc` 载荷 |
<!-- document-kit:content:design:end -->

<a id="C102"></a>

## 2. 分阶段机制与关键中间表示

<!-- document-kit:content:stages:start -->
### 2.1 两层显式任务 IR 边界

为防止跨设备调度与单芯片底层队列耦合，流水线强制区分两层任务 IR：

- **外层 `ExecPlanIR`（Stage 4 产出）：** 仅感知 DDR Arena 缓冲、跨设备任务节点、参数化 Cache 屏障与惰性 `If/Else` 分支，对片上 OCM 与局部 SRAM 零感知。
- **内层 `EuTaskIR`（Stage 5–6 产出）：** 仅针对单个 NPU 子图，以芯片无关的 `DmaTask`、`LocalPrefetchTask`、`ComputeTask` 与零死锁 `SyncTask` 描述三级存储（`DDR` / `OCM` / `LOCAL_SRAM`）上的并发执行。

### 2.2 分阶段核心机制

1. **Stage 1–2（导入与校验）：** 可插拔导入器生成纯净 `PulseIR` 后，立即过 `IrVerifier`（由 `OpRegistry` 驱动 Schema 与符号形状交叉校验），再执行控制流 Region 切分。
2. **Stage 3（设备落位与权重打包）：** 按目标插件的 `TargetOpRegistry` 校验全部 NPU 算子的合法数制与属性约束，禁止静默 CPU 回退，并委托插件一次性打包静态通道权重。
3. **Stage 4（动态规划）：** 惰性求值 `If/Else`（未命中分支零编译、零分配、零执行），通过高水位只增不减 Arena 规划跨张量复用偏移。
4. **Stage 5–7（Schedule DSL 与编码）：** 消费 `SchedulePlan` 完成片上融合、多轴切分与多核同步排程，静态验证同步 DAG 无死锁后由目标插件输出跨架构一致的 `.pmc`。
<!-- document-kit:content:stages:end -->

<a id="C103"></a>

## 3. 校验门禁、核心红线与错误处理原则

<!-- document-kit:content:gates:start -->
### 3.1 三层离线校验金字塔

| 校验层级 | 作用对象 | 核心门禁 | 芯片相关性 |
| --- | --- | --- | --- |
| **Layer 1：通用 IR 静态校验** | `PulseIR`、`ExecPlanIR`、`EuTaskIR` | 算子 Schema 与形状自洽、输出切片完备性、零读写竞态与零死锁、OCM 预留区保护。 | 100% 芯片无关 |
| **Layer 2：目标插件硬件校验** | Stage 7 插件编码器 | 目标芯片数制/布局合法矩阵、硬件寄存器约束检查、冒险等待窗口与重定位越界校验。 | 封装于芯片插件 |
| **Layer 3：数值基准与回归** | 参考求值与真机回归 | 芯片无关参考前向数值容差对齐与多输入交替防竞态回归。 | 参数化容差 |

### 3.2 核心红线与错误处理原则

- **受控降级必须数值等价且可观测：** 片上切分降级阶梯（全融合 → 双缓冲 → 单缓冲 → 权重流式）及在线缓存版本升级重编均不得改变数值语义，且必须写入`性能 Trace` 记录原因。
- **红线违规一律 Fail-Fast：** 非法权重路径、算子 Schema 违规、芯片不支持数制、静默 CPU 回退、触碰 OCM 预留区或同步环路均在对应阶段立即报错中止，并输出出错算子与修复指引。
<!-- document-kit:content:gates:end -->
