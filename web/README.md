# xdesign web (Wish SysML Board)

The embedded read-only **Wish SysML Board** for the local `xdesign` store and SysML v2 project model, shipped inside the `xdesign` executable.

## Design boundary (Divide and Conquer)

The web UI is intentionally a **pure read-only observability board**:
- **Wish Board**: stage progression, syntactic/semantic checkpoint outcomes, retained evidence inspection, and each wish's vertical SysML trace slice (`mbse/wishes/*.sysml` → requirements → L1/L2 components → verification cases).
- **SysML Model & RTM**: `DeliveryTarget` items, live filterable SysML requirements traceability matrix, `@CodeBinding`/`@TestBinding` status, and read-only `.sysml` source inspection (`GET /api/sysml`, `GET /api/sysml/file`).
- **Rules & Flows**: read-only catalog of syntactic (discipline) and semantic (experience) checkpoints and flow topologies.
- **Auth & Audit**: read-only view of project write-authentication policy (`local_unsigned` / `signed_required`), registered Ed25519 public keys (`owner` / `member`, `human` / `agent`), and the cryptographically verified signed mutation audit chain (`GET /api/auth/status`, `GET /api/auth/keys`, `GET /api/auth/audit`).

Task scheduling and agent dispatch belong to external orchestration tools (such as Orca), and wish/gate/key mutations belong to the `xdesign` CLI (`init`, `next`, `check`, `identity`, `project auth`, `key`, `audit`, `target`, `whoami`). The browser UI intentionally omits agent handoff panels, wish-creation wizards, check-submission forms, and checkpoint CRUD editors. Existing HTTP API routes remain backward-compatible for CLI/test clients and enforce Ed25519 write signatures (`X-XDesign-Signature`) whenever `xdesign project auth init` has been enabled on the project store.

## Run

```sh
cargo build --locked
./target/debug/xdesign web --project-root /path/to/project
# xdesign web listening on http://127.0.0.1:7788
```

Options: `--host`, `--port` (`0` = ephemeral), `--open`, `--project-root`, `--store-root`.
No Node.js, npm, CDN, or external static server is required at runtime; `web/server/build.rs` embeds `web/assets/` directly into the binary.
