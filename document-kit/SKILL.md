---
name: sysml-document-authoring
description: Author and verify reader-first SysML-backed requirements, architecture, module design, boundary protocol, and verification documents with YAML frontmatter separation and diagram-readability checks.
---

# SysML Document Authoring (Schema 2.0)

Use this skill when authoring or updating SysML-backed engineering documents. It works
identically across Python, JSON CLI (`xdesign-doc-kit`), and stdio MCP
(`xdesign-doc-mcp`).

## 1. Select the Right Template Before Writing

Read `profile.json`, `RULES.md`, and `catalog/shared/routing.md`. Schema 2.0 provides
six focused bilingual (`en` and `zh-CN`) templates:

| Class | `template_id` | Default | Use when |
| --- | --- | --- | --- |
| `requirements` | `system-requirements` | Yes | Defining goals, non-goals, delivery targets, and testable requirements |
| `architecture` | `architecture-overview` | Yes | Explaining a product/system in 3 minutes (Input -> System -> Output, layers, core flow, principles) |
| `architecture` | `subsystem-pipeline` | No | Detailing a multi-stage compiler/data/runtime pipeline, its IR layers, and stage invariants |
| `design` | `module-design` | Yes | Specifying a module's physical header/directory walls, core data structures, registries, and validation gates |
| `interface` | `boundary-protocol` | Yes | Specifying a cross-boundary ABI/SPI/wire/container protocol, ownership, and version compatibility |
| `verification` | `verification-plan` | Yes | Planning environments, correctness/perf oracles, and test cases (without execution logs) |

Select `language="en"` (default) or `language="zh-CN"` explicitly when calling
`plan_document` and `create_document`. Always inspect the selected variant's `guide.md`,
`anti_scope`, and `design_questions` returned by `plan_document` before drafting prose.

## 2. Authoring Sequence

1. **Plan first**: Call `plan_document` to obtain the safe destination path, ordered
   sections, `anti_scope` exclusions, `design_questions`, and `diagram_rules`.
2. **Put machine metadata in frontmatter**: Pass `status`, `revision`, `model_sources`,
   and optional `related_links`, `trace`, and `diagrams` in `metadata`. Never paste
   metadata walls, raw JSON, or `**Field:**` forms into section prose.
3. **Write for human engineers**:
   - Lead with Input -> System -> Output and explicit **Non-Goals**;
   - Respect `anti_scope`: link out to experiment logs, hardware register sheets, or
     error catalogs instead of dumping them into overview/architecture pages;
   - Answer every item in `design_questions` naturally inside prose, tables, or diagrams;
   - Use 4-space nested list indentation or bold sub-headings (never 2-space nested lists).
4. **Draw clean diagrams**:
   - Use `flowchart LR` for I/O overviews and `flowchart TB` for layered architectures
     (parallel peers horizontal, sequential stages vertical);
   - Never draw subgraph-to-subgraph edges (`subgraphA --> subgraphB`); connect concrete
     nodes directly;
   - Keep each diagram within the node budget (`<= 20` nodes) and follow it with **one
     concise causal caption sentence** (`> **Figure <ID> — <Title>:** ...` or
     `> **图 <ID> — <标题>：** ...`);
   - Register matching `diagrams` metadata (`id`, `kind`, `model_view`, `status`,
     `limits`) in frontmatter, or use `attach_figure` (supports both SVG and Mermaid).
5. **Validate syntactically AND visually**:
   - Run `check_documents` to catch broken links, duplicate anchors, Mermaid subgraph
     edges, node overload, 2-space nested lists, bloated captions, or frontmatter drift;
   - Run the project's SysML compiler and strict docs build (`mkdocs build --strict`),
     then inspect the rendered page to confirm layout and visual direction;
   - Hand `design_review_checklist` (`anti_scope` + `design_questions`) to an
     independent reviewer for semantic judgment.

## 3. Compatibility

Immutable packs `1.0.0`, `1.1.0`, `1.2.0`, and `1.3.0` remain under `compatibility/`.
Running `check_documents`, `update_section`, or `attach_figure` with the `2.0.0` pack
automatically resolves legacy registered pages under their original effective release
without mutating their identity.
