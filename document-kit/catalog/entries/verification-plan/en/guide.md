# Planned Verification Strategy Authoring Guide

Verification planning stays strictly **planned-state** (`DOC-007`): define *how* you will verify and *what oracle decides pass/fail*, never paste executed run logs or fake passes here.

1. **Acceptance Criteria (`1. Verification Scope and Acceptance Criteria`)**: State the top-level product acceptance bar clearly.
2. **Oracles & Honest Limits (`2. Environments, Methods and Oracles`)**: Explicitly list what static audits, unit tests, host simulators, and real hardware each prove—and what they do *not* prove.
3. **Planned Case Table (`3. Planned Verification Cases and Pass Gates`)**: Keep every case testable with concrete inputs, measurable pass criteria, and requirement links.
