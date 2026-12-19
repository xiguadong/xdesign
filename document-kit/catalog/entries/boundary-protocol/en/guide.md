# Cross-Boundary Protocol Authoring Guide

Use this template for any boundary that two independently built components must agree on (Public C ABI, Plugin SPI, stage IR handoff, or on-disk artifact format).

1. **Pin down ownership first (`1. Boundary and Ownership`)**: Every buffer or handle must have one unambiguous owner and destruction order.
2. **Separate generic framing from opaque payloads (`2. Protocol Definitions and Data Layouts`)**: Show exact fields, alignment, and which bytes the generic layer is *forbidden* to inspect.
3. **Make failure & upgrade paths explicit (`3. Validation, Error Domains and Compatibility`)**: A table contrasting compatible minor versions, incompatible major versions, and corrupted payloads prevents silent crashes in production.
