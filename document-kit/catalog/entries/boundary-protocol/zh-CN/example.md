---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: interface
  template: boundary-protocol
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
    - docs/verification/pulsecore-verification-zh.md#V102
diagrams:
  - id: I102-1
    kind: mermaid
    concern: container-envelope
    model_view: "PulseCoreModel::ArtifactContainer"
    status: designed-only
    limits: "展示通用外框与不透明载荷逻辑分段，C 结构体位宽见 target_artifact.h。"
---

# PulseCore 产物容器与插件 SPI 协议

> 关联文档：[所有权](#I101) | [容器布局](#I102) | [版本兼容矩阵](#I103)

<a id="I101"></a>

## 1. 边界与所有权

<!-- document-kit:content:ownership:start -->
本协议约束芯片无关 `PulseCore` 缓存/运行时与隔离目标芯片插件之间的交接边界：

| 产物 / 句柄 | 生产者 | 消费者 | 生命周期与释放约束 |
| --- | --- | --- | --- |
| `.pmc` 通用外框 | `MCodeCacheManager` | 缓存管理器与运行时 | 只读 `mmap` 视图；须待所有引用中的异步任务排空后方可解除映射。 |
| `TargetPayloadSection`（不透明） | 目标代码生成插件 | `DeviceExecutionHal` | 以只读 `(ptr, len)` 切片透传；通用层严禁解析其内部指令与重定位表。 |
| `.pwpk` 共享权重包 | 目标权重编解码器（加载期） | Session 持久化权重池 | 每会话经 HAL 分配一次；必须在全部 Arena 与插件句柄销毁后再释放。 |
<!-- document-kit:content:ownership:end -->

<a id="I102"></a>

## 2. 协议定义与数据布局

<!-- document-kit:content:protocol:start -->
所有缓存执行单元均拆分为**芯片无关固定端序外框**与**不透明目标载荷**，扩展新芯片时容器格式零修改：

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

> **图 I102-1 — 通用容器外框与不透明目标载荷解耦：** 缓存管理器仅校验通用头部与元数据表，将不透明载荷原样透传给已注册目标插件，并按偏移复用共享 `.pwpk` 权重。

- **插件 ABI 握手：** 动态插件仅导出一个纯 C 描述入口，返回 `struct_size`、`plugin_abi_major.minor`、`target_id` 与纯 C 函数表，严禁任何 C++ STL 类型跨 `dlopen` 边界。
- **跨架构逐字节确定性：** 全部头部字段采用显式小端固定宽整数与确定性排序，确保 x86_64 离线 AOT 与 ARM64 板端 JIT 产出 SHA-256 完全一致。
<!-- document-kit:content:protocol:end -->

<a id="I103"></a>

## 3. 校验、错误域与版本兼容策略

<!-- document-kit:content:compatibility:start -->
打开任意 `.pmc` / `.pwpk` 文件时强制执行**先探测、后加载、安全降级**规则：

| 探测结果 | 在线 JIT / 混合部署模式 | 只读离线 AOT 模式 | `.pwpk` 权重复用行为 |
| --- | --- | --- | --- |
| **同主版本、兼容次版本且校验和通过** | 直接`缓存命中`加载（旧次版本缺失可选字段填默认值）。 | 直接加载。 | 100% 复用。 |
| **容器或载荷主版本不匹配** | 记录 `CACHE_MISS_FORMAT_UPGRADE` Trace 事件，自动降级走`首次编译`重编并原子替换可写缓存条目。 | 立即 Fail-Fast 返回 `ERR_ARTIFACT_INCOMPATIBLE`（附带实测与所需版本）。 | 若 `weight_codec_major` 与权重摘要兼容，仍复用既有 `.pwpk`。 |
| **魔数非法、`target_id` 冲突或校验和损坏** | 记录 `CACHE_MISS_CORRUPTED`，隔离损坏条目并干净重编。 | 立即 Fail-Fast 返回 `ERR_ARTIFACT_CORRUPTED`。 | 仅当 `.pwpk` 自身损坏时重建。 |
<!-- document-kit:content:compatibility:end -->
