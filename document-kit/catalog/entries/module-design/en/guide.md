# Module Detailed Design Authoring Guide

A module detailed design exists to **stop implementation from turning into tangled code**. Before writing C++/Rust files, use this template to lock down four things that architecture overviews intentionally omit:

1. **Physical Anti-Pollution Walls (`1. Scope and Physical Boundaries`)**: Show the exact directory/header split and explicitly list what each header is *forbidden* to include or contain (for example, `ir/` must never contain ONNX enums, chip-private fields, or operator forward math).
2. **Orthogonal Registries over String `if/else` (`2. Core Data Structures and Extension Model`)**: Define clean declarative specs and separate chip-agnostic semantics from target-specific capability matrices.
3. **Explicit Validation Gates (`3. Validation Gates, Lifecycle and Error Handling`)**: Never assume upstream inputs are valid. Name every verification gate, when it runs, what it checks, and how failures surface cleanly.
4. **Concrete Source & Test Projection (`4. Source Projection and Verification Hooks`)**: Map each module to exact file paths and planned verification hooks (remembering that a planned hook is not an executed pass).
