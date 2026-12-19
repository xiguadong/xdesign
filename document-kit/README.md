# Document Kit (Schema 2.0 — Reader-First)

This directory is a versioned authoring and validation kit for SysML-backed engineering
documents. Schema 2.0 (`xdesign-sysml-docs@2.0.0`, digest version `"4"`) redesigns the
template catalog around **human readability and engineering depth**:

- **Frontmatter vs prose separation**: Identity, status, revision, `model_sources`,
  cross-layer `trace` links, and diagram metadata (`model_view`, `status`, `limits`)
  live in deterministic YAML frontmatter. The Markdown body contains zero `**Field:**`
  form walls and zero raw JSON blobs.
- **Six focused bilingual templates (`en` + `zh-CN`)**: Consolidated from 21 repetitive
  forms down to 6 real-world engineering templates (`system-requirements`,
  `architecture-overview`, `subsystem-pipeline`, `module-design`, `boundary-protocol`,
  `verification-plan`), each with realistic examples, explicit `anti_scope` exclusions,
  and mandatory `design_questions` for semantic review.
- **One-line causal diagram captions & layout hygiene**: Supports both canonical SVGs
  and inline Mermaid diagrams with a single-line caption in the body, while
  deterministically catching Mermaid v11 subgraph-edge flips, overcrowded diagrams,
  legacy 6-field caption walls, and 2-space nested list collapses.
- **Full backward compatibility**: Byte-exact closures for `1.0.0`, `1.1.0`, `1.2.0`,
  and `1.3.0` remain under `compatibility/` and validate seamlessly alongside 2.0 pages.

| Path | Purpose |
| --- | --- |
| `profile.json` | Machine-readable schema 2.0 routes, diagram rules, and compatibility bindings |
| `RULES.md` | Normative `DOC-001`–`DOC-010` reader-first authoring rules |
| `SKILL.md` | Provider-neutral authoring and verification workflow |
| `catalog/` | Six bilingual entry packages (`template`, `guide`, `example`, `fixture`), routing, sources, and mixed fixture |
| `templates/figure-block.{en,zh-CN}.md` | Concise single-line figure caption templates |
| `compatibility/` | Immutable retained `1.0.0`, `1.1.0`, `1.2.0`, and `1.3.0` closures |
| `API.md` | Python, JSON CLI, and stdio MCP consumer reference |
| `xdesign_doc_kit/` | Shared stdlib-only core, v2 engine, CLI, and MCP adapter |
| `tests/` | Schema 2.0 suite plus retained 1.0–1.3 regression suites |

## Quick Usage

Install into a project-local `cache/` virtual environment (Python 3.11+, zero runtime
dependencies for Python/CLI; optional `[mcp]` extra for stdio MCP):

```sh
python3 -m venv /path/to/project/cache/document-kit-venv
PIP_CACHE_DIR=/path/to/project/cache/pip \
  /path/to/project/cache/document-kit-venv/bin/pip install '/path/to/document-kit'
```

Plan, create, attach figures (SVG or Mermaid), and check documents via CLI:

```sh
xdesign-doc-kit plan-document --target-root /path/to/project \
  --profile-root /path/to/document-kit \
  --class architecture --name backend-overview --language zh-CN

xdesign-doc-kit check-documents --target-root /path/to/project \
  --profile-root /path/to/document-kit
```

Structural checks verify frontmatter identity, anchors, links, model locators, diagram
captions, Mermaid subgraph-edge hygiene, and list indentation, and return
`design_review_checklist` (`anti_scope` + `design_questions`). Run the SysML compiler,
strict docs build, visual rendering check, and independent semantic review separately.
