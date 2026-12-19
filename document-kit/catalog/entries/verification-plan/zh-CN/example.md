---
document_kit:
  profile: xdesign-sysml-docs@2.0.0
  class: verification
  template: verification-plan
  language: zh-CN
  contract_sha256: "0000000000000000000000000000000000000000000000000000000000000000"
  digest_version: "4"
status: planned
revision: "1"
model_sources:
  - mbse/model/pulsecore.sysml
trace:
  requirements:
    - docs/requirements/pulsecore-requirements-zh.md#R102
  design:
    - docs/design/pulseir-opset-zh.md#D104
---

# PulseCore 计划验证策略与用例

> 关联文档：[验证范围](#V101) | [环境与基准](#V102) | [计划用例](#V103)

<a id="V101"></a>

## 1. 验证范围与验收标准

<!-- document-kit:content:scope:start -->
本文定义 `PulseCore` 的**计划态**验证方法、基准依据（Oracle）与通过门禁。实际执行命令、实测日志、测试 Commit 与结论均归属不可变执行记录，本文登记的任何用例均不代表已执行通过。

**产品级验收标准：** 在标准参考模型集上，通过率、推理性能与数值精度均与基线对齐，同时达成编译耗时与缓存复用目标。
<!-- document-kit:content:scope:end -->

<a id="V102"></a>

## 2. 验证环境、方法与基准依据

<!-- document-kit:content:methods:start -->
| 验证层级 | 运行环境 | 基准依据（Oracle） | 诚实局限（本层无法证明） |
| --- | --- | --- | --- |
| **静态审计** | 宿主机 CI（`x86_64`） | 头文件依赖图、ELF 导出符号表、SysML 与文档追溯校验。 | 无法证明运行期行为、数值精度与硬件表现。 |
| **单测与 IR 门禁** | 宿主机（`x86_64`）与 ARM64 | `OpRegistry` 负向样本、`TargetOpRegistry` 矩阵与 `FP64` 参考前向。 | 无法证明片上 DMA 时序、Cache 一致性与驱动稳定性。 |
| **跨架构缓存校验** | 宿主机 + ARM64 | `.pmc`/`.pwpk` SHA-256 逐字节比对与版本故障注入。 | 仍需目标真机验证执行耗时。 |
| **目标真机回归** | 获授权目标板端 | 参考基线输出（余弦/最大绝对误差容差）与稳态性能计数器。 | 仅在获授权时执行，且须先通过前两层离线校验。 |
<!-- document-kit:content:methods:end -->

<a id="V103"></a>

## 3. 计划验证用例与通过门禁

<!-- document-kit:content:cases:start -->
| 用例编号 | 关联需求 | 环境 | 输入与步骤 | 可测通过标准 | 状态 |
| --- | --- | --- | --- | --- | --- |
| `VER-IR-01` | `REQ-04` | 静态审计 | 扫描 `include/pulse/`、`src/internal/` 头文件与动态库导出符号表。 | 零厂商头、零单芯片常量，仅导出 `pulse_*` 符号。 | 计划中 |
| `VER-IR-02` | `REQ-01` | 单测 | 向 `IrVerifier` 输入缺失槽位、非法属性与形状冲突模型。 | 100% 在 Gate 2 被拦截并报出精确 `op_name` 与错误码。 | 计划中 |
| `VER-IR-03` | `REQ-01` | 单测 | 同时注册两个芯片插件并输入非法数制组合。 | 按插件独立裁决通过/拒绝，零跨插件状态污染。 | 计划中 |
| `VER-DYN-01` | `REQ-02` | 单测 + 真机 | 在 4 档分辨率与交替 `If/Else` 分支下运行动态图。 | 未命中分支编译次数为 0；重复形状稳定走`缓存命中`。 | 计划中 |
| `VER-CACHE-01` | `REQ-03` | 双端 | 对比 x86_64 AOT 与 ARM64 JIT 产物并注入主版本不兼容文件。 | SHA-256 100% 逐字节一致；在线模式安全重编，只读 AOT 立即报错。 | 计划中 |
<!-- document-kit:content:cases:end -->
