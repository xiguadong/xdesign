# Template and Language Routing (Schema 2.0)

Schema 2.0 consolidates the catalog into **six focused, reader-first templates** across
the five core engineering document classes. Select an explicit `template_id` or accept
the class default; pass `language="en"` (default) or `language="zh-CN"` explicitly on
`plan_document` and `create_document`.

| Class | Route | `template_id` | Default | Primary Question Answered |
| --- | --- | --- | --- | --- |
| `requirements` | `docs/requirements/{name}.md` | `system-requirements` | Yes | What problem are we solving, what is out of scope, and how is delivery measured? |
| `architecture` | `docs/architecture/{name}.md` | `architecture-overview` | Yes | What goes in, what does the system do, what comes out, and how do the layers connect? |
| `architecture` | `docs/architecture/{name}.md` | `subsystem-pipeline` | No | How is a multi-stage pipeline partitioned, what IRs sit between stages, and what invariants hold? |
| `design` | `docs/design/{name}.md` | `module-design` | Yes | How are headers/modules isolated, how do registries extend cleanly, and where are bad inputs caught? |
| `interface` | `docs/interfaces/{name}.md` | `boundary-protocol` | Yes | Who owns data across a boundary, what is the exact layout, and how are version mismatches handled? |
| `verification` | `docs/verification/{name}.md` | `verification-plan` | Yes | What environments, oracles, and planned cases prove each requirement without faking results? |

## Key Shifts from Schema 1.x

1. **Frontmatter holds machine metadata**: Identity, `status`, `revision`, `model_sources`,
   `trace`, and `diagrams` metadata live in YAML frontmatter—never as body status walls,
   `**Field:**` rows, or raw JSON arrays.
2. **One-line causal captions**: Every SVG and Mermaid diagram is followed by a single
   sentence stating what it explains; machine traceability (`model_view`, `status`,
   `limits`) stays in frontmatter `diagrams:`.
3. **Anti-Scope & Design Questions**: Every template defines explicit exclusions
   (`anti_scope`) and concrete engineering review questions (`design_questions`), returned
   by `plan_document` and `check_documents`.
4. **Backward compatibility**: Immutable packs `1.0.0`, `1.1.0`, `1.2.0`, and `1.3.0`
   remain under `compatibility/` and continue to validate seamlessly in mixed projects.
