---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: design
  template: module-design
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
  architecture:
    - docs/architecture/pulsecore-pipeline-zh.md#C102
  verification:
    - docs/verification/pulsecore-verification-zh.md#V102
diagrams:
  - id: D101-1
    kind: svg
    concern: physical-module-layering
    asset: assets/module-layering.svg
    model_view: "PulseCoreModel::PulseIRCore"
    status: "renderable-now; designed-only"
    limits: "展示六个物理模块单向依赖与反污染墙，不含具体 CMake 选项。"
  - id: D103-1
    kind: mermaid
    concern: validation-gates
    model_view: "PulseCoreModel::OpRegistry"
    status: designed-only
    limits: "描述三道输入校验门禁串联顺序，不含单算子数学推导公式。"
---

# PulseIR 核心、OpSpec 与正交注册表详细设计

> 关联文档：[物理边界](#D101) | [正交注册表](#D102) | [校验门禁](#D103) | [源码映射](#D104)

<a id="D101"></a>

## 1. 模块定位与物理边界

<!-- document-kit:content:boundaries:start -->
为彻底杜绝 `ir/` 头文件混写模型解析码表、单芯片对齐字段与算子参考前向实现，将 IR 与算子体系物理拆分为六个单一职责模块：

![PulseIR 物理模块分层与反污染边界](assets/module-layering.svg)

> **图 D101-1 — PulseIR 物理模块分层与反污染边界：** 依赖严格单向指向 `ir/` 与 `opset/`，将导入器、可选参考求值、通用 Pass 与芯片插件彻底隔离。

| 物理目录 | 唯一职责归属 | 严格禁令（反污染红线） |
| --- | --- | --- |
| `ir/` | 纯图数据结构：`DType`、`SymDim`、`QuantParam`、`Tensor`、`OpNode`、`Region`、`Graph`。 | 严禁塞入 ONNX/GGUF 枚举、单芯片私有字段、Pass 逻辑、参考 `forward()` 或文件 I/O。 |
| `opset/` | 声明式 `OpSpec`、全局 `OpRegistry`、`IrVerifier` 及按算子族拆分的 Schema / `shape_infer`。 | 严禁包含单芯片数制限值、厂商头文件或寄存器常量。 |
| `importers/` | 格式导入器（`onnx/`、`safetensors/`、`gguf/`），将外部模型转为 `PulseIR`。 | 严禁绕过 `IrVerifier` 或覆写全局算子定义。 |
| `passes/` | 芯片无关图变换（控制流切分、异构落位、Arena、SideTable）。 | 严禁硬编码节点名、堆砌字符串 `if/else` 算子分支或写死芯片参数。 |
| `reference/` | 可选芯片无关 `FP64` 参考前向与`精度对分`钩子。 | 严禁链接进入板端生产极瘦运行时二进制。 |
| `targets/<soc>/` | 每芯片独立 `TargetOpRegistry`（数制矩阵、布局/属性校验）与阶段私有 `SideTable` 钩子。 | 严禁修改全局 `OpRegistry` 单例或跨芯片互引头文件。 |
<!-- document-kit:content:boundaries:end -->

<a id="D102"></a>

## 2. 核心数据结构与注册扩展机制

<!-- document-kit:content:model:start -->
### 2.1 两个正交注册表（语义与硬件彻底解耦）

算子通用语义与目标芯片硬件支持正交演进，由两张独立注册表分别承载：

1. **全局 `OpRegistry`（`OpSpec`，芯片无关）：** 统一管理内置与自定义算子。每个 `OpSpec` 声明输入/常量/可选/输出槽位、属性白名单及类型范围、量化元数据规则、语义标签、`verify_schema()`、`infer_shape_dtype()`（原生支持 `SymDim`）以及由 `reference/` 独立挂接的参考前向钩子。
2. **插件内 `TargetOpRegistry`（按 `(target_id, op_type)` 隔离）：** 各芯片插件独立维护合法 `(in_dtype, weight_dtype, bias_dtype, out_dtype)` 组合矩阵、布局与硬件属性校验回调 `check_target_support()`（如拦截非法 NCHW、超限卷积核或不支持浮点权重），芯片专属规整结果写入阶段私有 `SideTable`，彻底清除 `OpNode` 上的单芯片污染字段。
<!-- document-kit:content:model:end -->

<a id="D103"></a>

## 3. 校验门禁、生命周期与异常处理

<!-- document-kit:content:lifecycle:start -->
为彻底打破「假设上游模型一定合法」的隐含前提，所有输入模型必须依次通过三道强制 Fail-Fast 校验门禁：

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

> **图 D103-1 — 三道强制输入校验门禁链路：** 外置权重越界、算子 Schema/形状不一致以及目标芯片不支持数制在排程前即被逐级拦截。

- **所有权与生命周期：** `Graph` 按值持有 `Tensor` 与 `OpNode` 内存池；`OpRegistry` 进程初始化后只读无锁；芯片规整生成的 `SideTable` 随单次编译请求结束自动释放。
- **异常处置：** 任一门禁失败立即中止编译并返回结构化诊断（门禁名、出错算子、缺失约束与修复建议），不污染既有会话状态。
<!-- document-kit:content:lifecycle:end -->

<a id="D104"></a>

## 4. 源码映射与验证要点

<!-- document-kit:content:projection:start -->
| 设计要素 | 计划源码路径 | 计划验证钩子 |
| --- | --- | --- |
| `PulseIRCore` | `include/pulse/ir/graph.hpp`、`src/ir/graph.cpp` | `VER-IR-01`（头文件反污染静态审计与 DAG 不变量单测） |
| `OpRegistry` 与 `IrVerifier` | `include/pulse/opset/op_registry.hpp`、`src/opset/ir_verifier.cpp` | `VER-IR-02`（非法属性、缺失槽位与形状冲突负向单测） |
| `TargetOpRegistry` | `include/pulse/spi/target_op_registry.hpp`、`src/targets/<soc>/op_support.cpp` | `VER-IR-03`（服务端多芯片共存数制矩阵与拦截测试） |
<!-- document-kit:content:projection:end -->
