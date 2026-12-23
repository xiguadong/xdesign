# Reader-First SysML Documentation Authoring Rules

> Release: `xdesign-sysml-docs` 2.0.0 (`schema_version = "2.0"`, digest version `"4"`).
> The adjacent `profile.json` is the machine-readable route, metadata, diagram, and
> validation specification. Rule IDs `DOC-001` through `DOC-010` remain stable across
> versions; schema 2.0 separates machine metadata from human narrative and adds
> deterministic diagram-layout and Markdown readability checks.

This kit exists so an engineer can understand a system in minutes and build or review
code without guessing. Machine identity, traceability links, and diagram metadata live
in **YAML frontmatter**; the Markdown body stays clear, structured prose, compact tables,
and readable diagrams.

Prior immutable releases (`1.0.0`, `1.1.0`, `1.2.0`, `1.3.0`) remain selectable under
`compatibility/`. A mixed project containing older pages continues to validate and
update without forced migration.

## Core Design Principles

1. **Machine metadata belongs in frontmatter; prose belongs to human readers.**
   Never dump status walls, form-field boilerplate (`**Field:** ...`), raw JSON arrays,
   or six-field caption blocks into the narrative body.
2. **Write for cognitive flow, not methodology checklists.**
   Titles name the system or module—never append methodology tags such as
   `(C4 View, ADR & V-Model)`. Open an overview with **Input -> System -> Output** and
   explicit **Non-Goals**.
3. **Enforce Anti-Scope per layer.**
   Every template declares what is *forbidden* at that abstraction layer (for example,
   benchmark microsecond logs, register bit-packing equations, or exhaustive error-code
   tables do not belong in an architecture overview; link to their owning page).
4. **Answer hard engineering questions before coding.**
   Each template ships a `design_questions` checklist covering input-validation gates,
   data ownership and anti-pollution walls, registration/extension mechanisms, and failure
   lifecycles. Structural passes never substitute for semantic review against these
   questions.

## Reusable Rules (`DOC-001`–`DOC-010`)

### DOC-001 — One home and a safe document path

Choose the owning class (`requirements`, `architecture`, `design`, `interface`, or
`verification`) and resolve its project-relative path from `profile.json`. Filenames use
lowercase semantic kebab-case. Reject absolute paths, `..`, symlinks, and duplicate
authoritative copies across classes; link to the owning page instead.

### DOC-002 — Clean structure, YAML frontmatter, and readable Markdown

A schema 2.0 managed page begins with deterministic YAML frontmatter carrying
`document_kit` identity, `status`, `revision`, `model_sources`, optional `trace`, and
optional `diagrams`. The body has:

- Exactly one nonempty H1 title and an optional single-line `> Related: ...` navigation
  bar;
- Ordered H2 headings matching the selected template variant, each preceded by a
  standalone globally unique `<a id="..."></a>` anchor (never renumbered, never placed
  inside visible heading text);
- Natural engineering prose, tables, and diagrams—no per-section `**Field:**` forms,
  no raw JSON blobs, and no 2-space nested lists (use 4-space indentation or bold
  sub-headings so Python-Markdown/MkDocs preserves list hierarchy).

### DOC-003 — Engineering claims, non-goals, and design depth

State explicit **Non-Goals** alongside goals. Explain boundaries, alternatives, and
tradeoffs clearly. For module designs and interfaces, explicitly state how untrusted
inputs are validated, what is forbidden from leaking into core data structures, and how
extensions register. A code pointer names an implementation target—never an executed
verification pass.

### DOC-004 — Model-to-document trace

Record `model_sources` and optional `trace` links in YAML frontmatter. Keep SysML
`@DocSection` and `@DocFigure` locators synchronized with document paths, anchors, and
assets. Compiler checks and path audits never establish semantic adequacy.

### DOC-005 — Readable diagrams with one-line captions

Both canonical model-rendered SVGs (`assets/<slug>.svg`) and inline Mermaid diagrams are
supported. Every diagram in a managed document must obey:

- **Direction matches mental model**:
  - `Input -> System -> Output` overviews use `flowchart LR`;
  - Layered architectures use `flowchart TB` where **parallel peers run horizontally**
    and **sequential pipelines run vertically**;
- **Mermaid anti-flip rule**: Never connect subgraphs directly (`subgraphA --> subgraphB`),
  which causes Mermaid v11 to flip inner subgraph direction. Always connect concrete
  nodes directly;
- **Visual complexity budget**: Keep each diagram focused (`<= 20` nodes by default);
  split overcrowded views instead of dumping internal class lists into one diagram;
- **One-line causal caption**: Follow every SVG or Mermaid block with one blank line and
  one concise blockquote caption (`> **Figure <ID> — <Title>:** <one sentence>` or
  `> **图 <ID> — <标题>：** <一句话说明>`). Store machine metadata (`model_view`,
  `status`, `limits`, optional `companions`/`concern`) in frontmatter `diagrams:`.
  Legacy six-field multi-line caption walls are rejected in schema 2.0 body prose.

### DOC-006 — Navigable links and concise cross-references

Use project-relative model paths and file-relative Markdown links with descriptive text.
Every local link and fragment must resolve. Prefer one concise top navigation line plus
targeted inline links over duplicating another document's details.

### DOC-007 — Verification plan vs execution evidence

Verification pages define planned scope, environments, oracles, test cases, and pass
criteria. Unexecuted cases remain planned. Immutable commands, logs, metrics, and
verdicts live in the project's evidence store or execution records—never mixed into
architecture or verification design pages.

### DOC-008 — No placeholder acceptance

Unresolved `{{...}}`, `TODO`, `TBD`, or `FIXME` tokens fail structural checks. Never
fabricate evidence or claims to satisfy a gate.

### DOC-009 — Separate syntactic checks and semantic review

Deterministic checks report file, line, rule ID, and code (including Mermaid layout,
list indentation, caption conciseness, and frontmatter/body diagram alignment).
`check_documents` also emits `design_review_checklist` containing the template's
`anti_scope` and `design_questions`. An independent reviewer must judge semantic depth,
anti-scope compliance, and rendered diagram readability separately.

### DOC-010 — Design before implementation

Establish requirements, SysML model, readable architecture/design/protocol pages, and
planned verification cases before implementation. Link code and tests back to design
anchors and reassess whenever design changes.
