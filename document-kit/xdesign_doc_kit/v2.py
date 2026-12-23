"""Schema 2.0 reader-first SysML documentation contract engine.

Separates machine-checked identity, traceability, and diagram metadata into YAML
frontmatter so the Markdown body stays concise, narrative-driven, and directly
readable by engineers. Adds deterministic readability and diagram-hygiene checks
(Mermaid subgraph-edge detection, node budget, two-space nested list detection,
concise one-line figure captions, and frontmatter/body diagram alignment).
"""

from __future__ import annotations

import hashlib
import json
import re
from collections import Counter
from pathlib import Path, PurePosixPath
from typing import Any, Mapping

from .compatibility import (
    DocumentKitError,
    _error,
    _read_pack_file,
    _reject_symlinks,
    _safe_rel,
    _text,
    _unique_pairs,
    diagnostic,
    digest_v4,
    identity,
)

LANGUAGES = ("en", "zh-CN")
DEFAULT_LANGUAGE = "en"
RESOURCE_KINDS = ("template", "guide", "example", "fixture")
ZERO = "0" * 64

BUNDLED_INVENTORY = {
    "system-requirements": "requirements",
    "architecture-overview": "architecture",
    "subsystem-pipeline": "architecture",
    "module-design": "design",
    "boundary-protocol": "interface",
    "verification-plan": "verification",
}

TRACE_KEYS = ("requirements", "architecture", "design", "interfaces", "verification")
DIAGRAM_KINDS = ("svg", "mermaid")
DIAGRAM_STATUSES = ("renderable-now", "planned", "designed-only", "implemented", "external-tool")

CHECK_IDS_V2 = {
    "route",
    "frontmatter",
    "headings",
    "anchors",
    "placeholders",
    "links",
    "model-locators",
    "diagram-captions",
    "diagram-metadata",
    "mermaid-layout",
    "list-indentation",
    "no-body-json",
    "sources",
    "license",
    "markdown-security",
    "fixtures",
}

CAPTION_POLICY = {
    "en": {
        "figure_label": "Figure",
        "colon": ":",
        "related_label": "Related",
        "caption_re": re.compile(r"^>\s*\*\*Figure\s+([A-Z][0-9]+)-([0-9]+)\s+—\s+(.+?):\*\*\s+(.+?)\s*$"),
    },
    "zh-CN": {
        "figure_label": "图",
        "colon": "：",
        "related_label": "关联文档",
        "caption_re": re.compile(r"^>\s*\*\*图\s+([A-Z][0-9]+)-([0-9]+)\s+—\s+(.+?)：\*\*\s+(.+?)\s*$"),
    },
}

LEGACY_CAPTION_FIELD_RE = re.compile(
    r"^>\s*\*\*(?:Question|Model view|Companions|Status|Reading|Limits|问题|模型视图|配套材料|状态|解读|限制):\*\*"
)
LEGACY_METADATA_WALL_RE = re.compile(
    r"^>\s*(?:Status|状态):.+?\|\s*(?:Revision|修订):.+?\|\s*(?:Model sources|模型来源):"
)
BODY_JSON_DECISION_RE = re.compile(
    r"^\*\*(?:Diagram decisions?|图示决策):\*\*\s*\[",
)
RAW_JSON_ARRAY_RE = re.compile(r'^\s*\[\s*\{\s*"concern"\s*:')
MERMAID_FENCE_RE = re.compile(r"^\s*```mermaid\s*$")
FENCE_CLOSE_RE = re.compile(r"^\s*```\s*$")
MERMAID_SUBGRAPH_RE = re.compile(r"^\s*subgraph\s+([A-Za-z_][A-Za-z0-9_-]*)(?:\s*\[|\s*$)")
MERMAID_ARROW_RE = re.compile(r"<-->|-->|-\.->|==>|<==>|~~~|---|-\.\s+[^.]+\s+\.->|--\s+[^-]+\s+-->")
MERMAID_SKIP_PREFIXES = (
    "flowchart", "graph", "subgraph", "end", "classDef", "class ", "style ",
    "linkStyle", "direction ", "click ", "%%",
)
LIST_ITEM_RE = re.compile(r"^( *)(?:[-*+]|\d+\.)\s+\S")

YAML_PLAIN_SAFE_RE = re.compile(r"^[A-Za-z0-9_./@#+=,-][A-Za-z0-9_./@#+=, -]*$")
YAML_RESERVED_WORDS = {"true", "false", "null", "yes", "no", "on", "off", "~"}


def _yaml_scalar(value: str) -> str:
    if (
        not value
        or value != value.strip()
        or "\n" in value
        or "\r" in value
        or value.lower() in YAML_RESERVED_WORDS
        or re.fullmatch(r"[+-]?(?:\d+(?:\.\d+)?|0x[0-9a-fA-F]+)", value) is not None
        or ": " in value
        or value.endswith(":")
        or " #" in value
        or value.startswith(("#", "-", "?", "*", "&", "!", "|", ">", "'", '"', "%", "@", "`", "[", "{", ","))
        or not YAML_PLAIN_SAFE_RE.fullmatch(value)
    ):
        return json.dumps(value, ensure_ascii=False)
    return value


def _parse_yaml_scalar(raw: str, relative: str, line_no: int) -> str:
    text = raw.strip()
    if not text:
        raise _error("invalid-frontmatter", "Empty YAML scalar value", "DOC-002", relative, line_no)
    if text.startswith('"'):
        try:
            value = json.loads(text)
        except ValueError as error:
            raise _error("invalid-frontmatter", f"Malformed quoted YAML string: {error}", "DOC-002", relative, line_no) from error
        if not isinstance(value, str):
            raise _error("invalid-frontmatter", "Frontmatter scalar must be a string", "DOC-002", relative, line_no)
        return value
    if text.startswith("'"):
        if len(text) < 2 or not text.endswith("'"):
            raise _error("invalid-frontmatter", "Unterminated single-quoted YAML scalar", "DOC-002", relative, line_no)
        return text[1:-1].replace("''", "'")
    if text.startswith(("&", "*", "!", "[", "{")):
        raise _error("invalid-frontmatter", "Unsupported YAML syntax in frontmatter", "DOC-002", relative, line_no)
    return text


def _split_yaml_kv(content: str, relative: str, line_no: int) -> tuple[str, str]:
    match = re.match(r"^([A-Za-z_][A-Za-z0-9_-]*):(?:\s+(.*)|\s*)$", content)
    if match is None:
        raise _error("invalid-frontmatter", f"Malformed YAML mapping line: {content}", "DOC-002", relative, line_no)
    return match.group(1), (match.group(2) or "")


def parse_frontmatter(text: str, relative: str = "") -> tuple[dict[str, Any], str, int]:
    """Parse strict deterministic YAML frontmatter into a Python dict.

    Supports nested mappings, lists of string scalars, and lists of flat string
    mappings—exactly the subset emitted by `render_frontmatter`.
    """
    lines = text.splitlines()
    if not lines or lines[0] != "---":
        raise _error("registry-mismatch", "Schema 2.0 managed document must begin with YAML frontmatter", "DOC-002", relative, 1)
    closing = None
    for idx in range(1, len(lines)):
        if lines[idx] == "---":
            closing = idx
            break
    if closing is None:
        raise _error("invalid-frontmatter", "Unterminated YAML frontmatter block", "DOC-002", relative, 1)

    fm_lines = lines[1:closing]
    body = "\n".join(lines[closing + 1:])
    if text.endswith("\n"):
        body += "\n"
    body_start_line = closing + 2  # 1-based line number of first body line

    result: dict[str, Any] = {}
    i = 0
    total = len(fm_lines)

    while i < total:
        raw = fm_lines[i]
        line_no = i + 2
        if "\t" in raw:
            raise _error("invalid-frontmatter", "Tabs are forbidden in YAML frontmatter", "DOC-002", relative, line_no)
        if not raw.strip() or raw.lstrip().startswith("#"):
            i += 1
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        if indent != 0:
            raise _error("invalid-frontmatter", "Unexpected indentation at top level of frontmatter", "DOC-002", relative, line_no)
        key, rest = _split_yaml_kv(raw, relative, line_no)
        if key in result:
            raise _error("invalid-frontmatter", f"Duplicate frontmatter key: {key}", "DOC-002", relative, line_no)
        if rest:
            result[key] = _parse_yaml_scalar(rest, relative, line_no)
            i += 1
            continue

        # Look ahead at nested block (indent >= 2)
        i += 1
        nested_lines: list[tuple[int, str]] = []
        while i < total:
            nxt = fm_lines[i]
            nxt_no = i + 2
            if "\t" in nxt:
                raise _error("invalid-frontmatter", "Tabs are forbidden in YAML frontmatter", "DOC-002", relative, nxt_no)
            if not nxt.strip():
                i += 1
                continue
            nxt_indent = len(nxt) - len(nxt.lstrip(" "))
            if nxt_indent == 0:
                break
            nested_lines.append((nxt_no, nxt))
            i += 1
        if not nested_lines:
            raise _error("invalid-frontmatter", f"Empty block for frontmatter key: {key}", "DOC-002", relative, line_no)

        first_content = nested_lines[0][1]
        if first_content.startswith("  - "):
            # List of scalars or list of dicts
            items: list[Any] = []
            j = 0
            while j < len(nested_lines):
                item_no, item_raw = nested_lines[j]
                if not item_raw.startswith("  - "):
                    raise _error("invalid-frontmatter", f"Expected list item under {key}", "DOC-002", relative, item_no)
                after = item_raw[4:]
                if re.match(r"^[A-Za-z_][A-Za-z0-9_-]*:(?:\s+.*|\s*)$", after):
                    obj: dict[str, str] = {}
                    fk, fv = _split_yaml_kv(after, relative, item_no)
                    if not fv:
                        raise _error("invalid-frontmatter", f"Missing scalar value for {fk}", "DOC-002", relative, item_no)
                    obj[fk] = _parse_yaml_scalar(fv, relative, item_no)
                    j += 1
                    while j < len(nested_lines) and nested_lines[j][1].startswith("    "):
                        sub_no, sub_raw = nested_lines[j]
                        if len(sub_raw) - len(sub_raw.lstrip(" ")) != 4:
                            raise _error("invalid-frontmatter", "List item mapping must use 4-space indent", "DOC-002", relative, sub_no)
                        sk, sv = _split_yaml_kv(sub_raw[4:], relative, sub_no)
                        if sk in obj:
                            raise _error("invalid-frontmatter", f"Duplicate key {sk} in {key} item", "DOC-002", relative, sub_no)
                        if not sv:
                            raise _error("invalid-frontmatter", f"Missing scalar value for {sk}", "DOC-002", relative, sub_no)
                        obj[sk] = _parse_yaml_scalar(sv, relative, sub_no)
                        j += 1
                    items.append(obj)
                else:
                    items.append(_parse_yaml_scalar(after, relative, item_no))
                    j += 1
            result[key] = items
        else:
            # Nested mapping (values may be scalars or lists of scalars, e.g., trace)
            mapping: dict[str, Any] = {}
            j = 0
            while j < len(nested_lines):
                sub_no, sub_raw = nested_lines[j]
                if len(sub_raw) - len(sub_raw.lstrip(" ")) != 2:
                    raise _error("invalid-frontmatter", f"Expected 2-space mapping indent under {key}", "DOC-002", relative, sub_no)
                sk, sv = _split_yaml_kv(sub_raw[2:], relative, sub_no)
                if sk in mapping:
                    raise _error("invalid-frontmatter", f"Duplicate nested key {sk} in {key}", "DOC-002", relative, sub_no)
                if sv:
                    mapping[sk] = _parse_yaml_scalar(sv, relative, sub_no)
                    j += 1
                else:
                    j += 1
                    sub_list: list[str] = []
                    while j < len(nested_lines) and nested_lines[j][1].startswith("    - "):
                        li_no, li_raw = nested_lines[j]
                        sub_list.append(_parse_yaml_scalar(li_raw[6:], relative, li_no))
                        j += 1
                    if not sub_list:
                        raise _error("invalid-frontmatter", f"Expected list items under {key}.{sk}", "DOC-002", relative, sub_no)
                    mapping[sk] = sub_list
            result[key] = mapping

    return result, body, body_start_line


def render_frontmatter(effective: Mapping[str, Any], metadata: Mapping[str, Any]) -> str:
    """Emit deterministic YAML frontmatter carrying all machine-checked metadata."""
    lines = [
        "---",
        "document_kit:",
        f"  profile: {_yaml_scalar(effective['profile_id'] + '@' + effective['version'])}",
        f"  class: {_yaml_scalar(effective['document_class'])}",
        f"  template: {_yaml_scalar(effective['template_id'])}",
        f"  language: {_yaml_scalar(effective['language'])}",
        f"  contract_sha256: {json.dumps(effective['contract_sha256'])}",
        f"  digest_version: {json.dumps(str(effective['contract_digest_version']))}",
        f"status: {_yaml_scalar(str(metadata['status']).strip())}",
        f"revision: {json.dumps(str(metadata['revision']).strip(), ensure_ascii=False)}",
        "model_sources:",
    ]
    for source in metadata["model_sources"]:
        lines.append(f"  - {_yaml_scalar(source)}")

    trace = metadata.get("trace") or {}
    ordered_trace = [key for key in TRACE_KEYS if trace.get(key)]
    if ordered_trace:
        lines.append("trace:")
        for key in ordered_trace:
            lines.append(f"  {key}:")
            for target in trace[key]:
                lines.append(f"    - {_yaml_scalar(target)}")

    diagrams = metadata.get("diagrams") or []
    if diagrams:
        lines.append("diagrams:")
        for item in diagrams:
            lines.append(f"  - id: {_yaml_scalar(item['id'])}")
            lines.append(f"    kind: {_yaml_scalar(item['kind'])}")
            if item.get("concern"):
                lines.append(f"    concern: {_yaml_scalar(item['concern'])}")
            if item.get("asset"):
                lines.append(f"    asset: {_yaml_scalar(item['asset'])}")
            lines.append(f"    model_view: {_yaml_scalar(item['model_view'])}")
            lines.append(f"    status: {_yaml_scalar(item['status'])}")
            if item.get("companions"):
                lines.append(f"    companions: {_yaml_scalar(item['companions'])}")
            lines.append(f"    limits: {_yaml_scalar(item['limits'])}")

    lines.append("---")
    return "\n".join(lines)


def frontmatter_identity(text: str, relative: str = "") -> dict[str, Any] | None:
    """Extract schema 2.0 effective identity from YAML frontmatter, or None if not v2."""
    if not text.startswith("---\n"):
        return None
    fm, _, _ = parse_frontmatter(text, relative)
    dk = fm.get("document_kit")
    if not isinstance(dk, dict):
        return None
    profile_raw = dk.get("profile")
    if not isinstance(profile_raw, str) or "@" not in profile_raw:
        raise _error("registry-mismatch", "Malformed document_kit.profile in frontmatter", "DOC-002", relative, 1)
    profile_id, version = profile_raw.split("@", 1)
    return {
        "profile_id": profile_id,
        "version": version,
        "document_class": dk.get("class"),
        "template_id": dk.get("template"),
        "language": dk.get("language"),
        "contract_sha256": dk.get("contract_sha256"),
        "contract_digest_version": dk.get("digest_version"),
    }


def validate_v2_metadata(metadata: Any, allow_empty_model_sources: bool = False) -> dict[str, Any]:
    if not isinstance(metadata, dict):
        raise _error("missing-metadata", "Metadata must be an object", "DOC-002")
    required = {"title", "status", "revision", "model_sources"}
    optional = {"related_links", "trace", "diagrams"}
    if not required.issubset(metadata) or not set(metadata).issubset(required | optional):
        raise _error(
            "missing-metadata",
            "Schema 2.0 metadata requires title, status, revision, model_sources and optional related_links/trace/diagrams",
            "DOC-002",
        )
    title = _text(metadata["title"], "title", "missing-metadata")
    status = _text(metadata["status"], "status", "missing-metadata")
    revision = _text(metadata["revision"], "revision", "missing-metadata")
    sources = metadata["model_sources"]
    if not isinstance(sources, list) or (not allow_empty_model_sources and not sources) \
            or any(not isinstance(item, str) or not item.strip() for item in sources):
        raise _error("missing-metadata", "model_sources must be a nonempty list of model paths", "DOC-002")

    normalized: dict[str, Any] = {
        "title": title,
        "status": status,
        "revision": revision,
        "model_sources": [item.strip() for item in sources],
    }

    if "related_links" in metadata and metadata["related_links"] is not None:
        links = metadata["related_links"]
        if not isinstance(links, list):
            raise _error("invalid-request", "related_links must be a list of {label, target} objects")
        norm_links = []
        for item in links:
            if not isinstance(item, dict) or set(item) != {"label", "target"}:
                raise _error("invalid-request", "Each related link needs label and target")
            norm_links.append({
                "label": _text(item["label"], "related_links.label", "invalid-request"),
                "target": _text(item["target"], "related_links.target", "invalid-request"),
            })
        normalized["related_links"] = norm_links

    if "trace" in metadata and metadata["trace"] is not None:
        trace = metadata["trace"]
        if not isinstance(trace, dict) or not set(trace).issubset(set(TRACE_KEYS)):
            raise _error("invalid-request", f"trace keys must be a subset of {list(TRACE_KEYS)}")
        norm_trace: dict[str, list[str]] = {}
        for key, targets in trace.items():
            if not isinstance(targets, list) or any(not isinstance(t, str) or not t.strip() for t in targets):
                raise _error("invalid-request", f"trace.{key} must be a list of nonempty strings")
            if targets:
                norm_trace[key] = [t.strip() for t in targets]
        if norm_trace:
            normalized["trace"] = norm_trace

    if "diagrams" in metadata and metadata["diagrams"] is not None:
        diagrams = metadata["diagrams"]
        if not isinstance(diagrams, list):
            raise _error("invalid-request", "diagrams must be a list of diagram metadata objects")
        norm_diagrams = []
        seen_ids: set[str] = set()
        for item in diagrams:
            norm = _validate_diagram_record(item)
            if norm["id"] in seen_ids:
                raise _error("duplicate-figure", f"Duplicate diagram metadata id: {norm['id']}", "DOC-005")
            seen_ids.add(norm["id"])
            norm_diagrams.append(norm)
        if norm_diagrams:
            normalized["diagrams"] = norm_diagrams

    return normalized


def _validate_diagram_record(item: Any) -> dict[str, str]:
    if not isinstance(item, dict):
        raise _error("invalid-request", "Each diagram metadata record must be an object", "DOC-005")
    required = {"id", "kind", "model_view", "status", "limits"}
    optional = {"asset", "concern", "companions"}
    if not required.issubset(item) or not set(item).issubset(required | optional):
        raise _error(
            "invalid-request",
            "Diagram metadata requires id, kind, model_view, status, limits and optional asset/concern/companions",
            "DOC-005",
        )
    did = _text(item["id"], "diagrams.id", "figure-block")
    if re.fullmatch(r"[A-Z][0-9]+-[0-9]+", did) is None:
        raise _error("figure-block", f"Invalid diagram ID format: {did}", "DOC-005")
    kind = _text(item["kind"], "diagrams.kind", "figure-block")
    if kind not in DIAGRAM_KINDS:
        raise _error("figure-block", f"Diagram kind must be svg or mermaid, got: {kind}", "DOC-005")
    status = _text(item["status"], "diagrams.status", "figure-status")
    primary = status.split(";", 1)[0].strip()
    if primary not in DIAGRAM_STATUSES:
        raise _error("figure-status", f"Unknown diagram status: {status}", "DOC-005")
    record = {
        "id": did,
        "kind": kind,
        "model_view": _text(item["model_view"], "diagrams.model_view", "figure-block"),
        "status": status,
        "limits": _text(item["limits"], "diagrams.limits", "figure-block"),
    }
    if kind == "svg":
        asset = _text(item.get("asset"), "diagrams.asset", "figure-block")
        if re.fullmatch(r"assets/[a-z0-9]+(?:-[a-z0-9]+)*\.svg", asset) is None:
            raise _error("unsafe-path", f"SVG asset must match assets/<slug>.svg: {asset}", "DOC-005")
        record["asset"] = asset
    elif item.get("asset") is not None:
        raise _error("figure-block", "Mermaid diagram metadata must not declare an SVG asset", "DOC-005")
    if item.get("concern") is not None:
        record["concern"] = _text(item["concern"], "diagrams.concern", "figure-block")
    if item.get("companions") is not None:
        record["companions"] = _text(item["companions"], "diagrams.companions", "figure-block")
    return record


def render_v2_document(
    contract: Mapping[str, Any],
    spec: Mapping[str, Any],
    effective: Mapping[str, Any],
    metadata: Mapping[str, Any],
    sections: Mapping[str, Any],
) -> tuple[str, dict[str, str]]:
    """Render a clean, reader-first schema 2.0 Markdown document."""
    from .core import CONTENT_END, CONTENT_START

    norm_meta = validate_v2_metadata(metadata)
    required_sections = spec["required_sections"]
    expected_keys = {s["key"] for s in required_sections}
    if not isinstance(sections, dict) or set(sections) != expected_keys:
        raise _error("invalid-request", f"Sections must supply exact keys: {sorted(expected_keys)}", "DOC-002")

    anchor_re = re.compile(contract["profile"]["anchor_policy"]["format"])
    anchors: dict[str, str] = {}
    section_blocks: list[str] = []
    for section in required_sections:
        key = section["key"]
        raw_sec = sections[key]
        if not isinstance(raw_sec, dict) or not {"anchor", "content"}.issubset(raw_sec) \
                or not set(raw_sec).issubset({"anchor", "content", "fields"}):
            raise _error("invalid-request", f"Section {key} requires anchor and content", "DOC-002")
        if raw_sec.get("fields"):
            raise _error(
                "invalid-request",
                f"Schema 2.0 section {key} forbids body form fields; put machine metadata in frontmatter",
                "DOC-002",
            )
        anchor = _text(raw_sec["anchor"], f"{key}.anchor", "missing-anchor")
        if anchor_re.fullmatch(anchor) is None:
            raise _error("missing-anchor", f"Invalid anchor {anchor} in section {key}", "DOC-002")
        if anchor.casefold() in {a.casefold() for a in anchors.values()}:
            raise _error("duplicate-anchor", f"Duplicate section anchor: {anchor}", "DOC-002")
        anchors[key] = anchor
        content = _text(raw_sec["content"], f"{key}.content", "empty-content")
        block = "\n".join([
            f'<a id="{anchor}"></a>',
            "",
            f"## {section['heading']}",
            "",
            CONTENT_START.format(key=key),
            content,
            CONTENT_END.format(key=key),
        ])
        section_blocks.append(block)

    parts = [
        render_frontmatter(effective, norm_meta),
        "",
        f"# {norm_meta['title']}",
    ]
    related = norm_meta.get("related_links") or []
    if related:
        policy = CAPTION_POLICY[effective["language"]]
        sep = "：" if effective["language"] == "zh-CN" else ": "
        rendered_links = " | ".join(f"[{item['label']}]({item['target']})" for item in related)
        parts.extend(["", f"> {policy['related_label']}{sep}{rendered_links}"])
    for block in section_blocks:
        parts.extend(["", block])
    return "\n".join(parts) + "\n", anchors


def _mermaid_node_id(token: str) -> str | None:
    cleaned = token.strip()
    if not cleaned:
        return None
    # Strip edge label pipes |...|
    if cleaned.startswith("|"):
        end_pipe = cleaned.find("|", 1)
        if end_pipe > 0:
            cleaned = cleaned[end_pipe + 1:].strip()
    if cleaned.endswith("|") and "|" in cleaned[:-1]:
        cleaned = cleaned[:cleaned.rfind("|")].strip()
    # Strip class shorthand :::cls
    cleaned = re.sub(r":::[A-Za-z0-9_-]+", "", cleaned).strip()
    match = re.match(r"^([A-Za-z_][A-Za-z0-9_-]*)", cleaned)
    return match.group(1) if match else None


def mermaid_findings(
    body_lines: list[str],
    body_start_line: int,
    relative: str,
    max_nodes: int = 20,
) -> tuple[list[dict[str, Any]], list[tuple[int, int]]]:
    """Inspect all fenced Mermaid blocks for layout anti-patterns and complexity.

    Returns `(findings, blocks)` where `blocks` is a list of `(start_idx, end_idx)`
    0-based indices into `body_lines` for every Mermaid fence.
    """
    findings: list[dict[str, Any]] = []
    blocks: list[tuple[int, int]] = []
    i = 0
    n = len(body_lines)
    while i < n:
        if MERMAID_FENCE_RE.match(body_lines[i]):
            start = i
            j = i + 1
            while j < n and not FENCE_CLOSE_RE.match(body_lines[j]):
                j += 1
            if j >= n:
                findings.append(diagnostic(
                    "DOC-005", "mermaid-layout", relative,
                    "Unterminated mermaid code fence", body_start_line + start,
                ))
                break
            blocks.append((start, j))
            inner = body_lines[start + 1:j]
            header = next((row.strip() for row in inner if row.strip() and not row.strip().startswith("%%")), "")
            if header.startswith(("flowchart", "graph")):
                subgraphs: set[str] = set()
                for row in inner:
                    sg = MERMAID_SUBGRAPH_RE.match(row)
                    if sg:
                        subgraphs.add(sg.group(1))
                nodes: set[str] = set()
                for offset, row in enumerate(inner):
                    stripped = row.strip()
                    if not stripped or stripped.startswith(MERMAID_SKIP_PREFIXES):
                        continue
                    abs_line = body_start_line + start + 1 + offset
                    if MERMAID_ARROW_RE.search(stripped):
                        segments = MERMAID_ARROW_RE.split(stripped)
                        for seg in segments:
                            for branch in seg.split("&"):
                                nid = _mermaid_node_id(branch)
                                if nid:
                                    if nid in subgraphs:
                                        findings.append(diagnostic(
                                            "DOC-005",
                                            "mermaid-subgraph-edge",
                                            relative,
                                            f"Mermaid edge connects subgraph '{nid}' directly; connect concrete nodes to prevent Mermaid v11 direction flips",
                                            abs_line,
                                        ))
                                    else:
                                        nodes.add(nid)
                    else:
                        # Standalone node declaration e.g. A["Label"]:::cls
                        nid = _mermaid_node_id(stripped)
                        if nid and nid not in subgraphs and stripped != "end":
                            nodes.add(nid)
                if len(nodes) > max_nodes:
                    findings.append(diagnostic(
                        "DOC-005",
                        "mermaid-node-overload",
                        relative,
                        f"Mermaid diagram has {len(nodes)} nodes (limit {max_nodes}); split into focused views for readability",
                        body_start_line + start,
                    ))
            i = j + 1
        else:
            i += 1
    return findings, blocks


def list_indentation_findings(body_lines: list[str], body_start_line: int, relative: str) -> list[dict[str, Any]]:
    """Detect 2- or 3-space nested lists that Python-Markdown/MkDocs collapses."""
    findings: list[dict[str, Any]] = []
    in_fence = False
    prev_was_list = False
    for idx, line in enumerate(body_lines):
        if re.match(r"^\s*(`{3,}|~{3,})", line):
            in_fence = not in_fence
            prev_was_list = False
            continue
        if in_fence:
            continue
        match = LIST_ITEM_RE.match(line)
        if match:
            indent = len(match.group(1))
            if prev_was_list and indent in (2, 3):
                findings.append(diagnostic(
                    "DOC-002",
                    "markdown-two-space-nested-list",
                    relative,
                    "Use 4-space nested list indentation or bold sub-headings so Python-Markdown/MkDocs preserves hierarchy",
                    body_start_line + idx,
                ))
            prev_was_list = True
        elif line.strip():
            # Continuation paragraph indented >= 2 keeps list context; otherwise reset
            if not line.startswith("  "):
                prev_was_list = False
    return findings


def v2_managed_findings(
    relative: str,
    text: str,
    spec: Mapping[str, Any],
    contract: Mapping[str, Any],
    target: Path,
    known_models: list[str],
    effective: Mapping[str, Any],
) -> list[dict[str, Any]]:
    """Run all deterministic structural, traceability, and readability checks for schema 2.0."""
    from .catalog import _markdown_security_findings
    from .core import ANCHOR, CONTENT_END, CONTENT_START, IMAGE, _masked_lines, _model_sources, _rel_target

    findings: list[dict[str, Any]] = []
    try:
        fm, body, body_start_line = parse_frontmatter(text, relative)
    except DocumentKitError as error:
        return list(error.diagnostics)

    # 1. Verify frontmatter identity matches registry / effective identity
    dk = fm.get("document_kit")
    expected_dk = {
        "profile": f"{effective['profile_id']}@{effective['version']}",
        "class": effective["document_class"],
        "template": effective["template_id"],
        "language": effective["language"],
        "contract_sha256": effective["contract_sha256"],
        "digest_version": str(effective["contract_digest_version"]),
    }
    if not isinstance(dk, dict) or dk != expected_dk:
        findings.append(diagnostic(
            "DOC-002", "registry-mismatch", relative,
            "Frontmatter document_kit identity is missing or differs from registry", 1,
        ))

    # 2. Verify metadata & model sources
    try:
        norm_meta = validate_v2_metadata({
            "title": "placeholder-title",
            "status": fm.get("status"),
            "revision": fm.get("revision"),
            "model_sources": fm.get("model_sources"),
            **({"trace": fm["trace"]} if "trace" in fm else {}),
            **({"diagrams": fm["diagrams"]} if "diagrams" in fm else {}),
        })
        _model_sources(target, contract["profile"], norm_meta["model_sources"], known_models)
    except DocumentKitError as error:
        for item in error.diagnostics:
            findings.append(diagnostic(item["rule"], item["code"], relative, item["detail"], item["line"] or 1))
        norm_meta = {"diagrams": []}

    # 3. Markdown security on body (allows safe relative links staying inside docs_root)
    docs_root = contract["profile"]["project"]["docs_root"].rstrip("/")
    for item in _markdown_security_findings(body, relative, None):
        if item["code"] == "unsafe-path" and "Non-normalized or traversing Markdown destination:" in item["detail"]:
            raw_dest = item["detail"].split(":", 1)[1].strip()
            resolved = _rel_target(relative, raw_dest)
            if (
                resolved is not None
                and resolved[0]
                and (resolved[0] == docs_root or resolved[0].startswith(docs_root + "/"))
                and not raw_dest.lower().endswith(".svg")
            ):
                continue
        line = (body_start_line + item["line"] - 1) if item.get("line") else None
        findings.append(diagnostic(item["rule"], item["code"], relative, item["detail"], line))

    body_lines = body.splitlines()
    masked = _masked_lines(body)

    # 4. Reject legacy body form bloat / raw JSON decisions
    for idx, line in enumerate(masked):
        abs_line = body_start_line + idx
        if LEGACY_METADATA_WALL_RE.match(line):
            findings.append(diagnostic(
                "DOC-002", "body-form-field-bloat", relative,
                "Move Status/Revision/Model sources metadata out of body into YAML frontmatter", abs_line,
            ))
        if BODY_JSON_DECISION_RE.match(line) or RAW_JSON_ARRAY_RE.match(line):
            findings.append(diagnostic(
                "DOC-002", "raw-json-in-body", relative,
                "Raw JSON diagram decisions are forbidden in body; store diagram metadata in YAML frontmatter", abs_line,
            ))

    # 5. Unresolved placeholders
    for pattern in contract["profile"]["validation"]["placeholder_patterns"]:
        regex = re.compile(pattern)
        for idx, line in enumerate(masked):
            if regex.search(line):
                findings.append(diagnostic(
                    "DOC-008", "unresolved-placeholder", relative,
                    "Unresolved placeholder remains", body_start_line + idx,
                ))

    # 6. List indentation hygiene
    findings.extend(list_indentation_findings(body_lines, body_start_line, relative))

    # 7. Headings, anchors, and section content boundaries
    h1 = [(body_start_line + idx, line[2:].strip()) for idx, line in enumerate(masked) if line.startswith("# ")]
    if len(h1) != 1 or not h1[0][1]:
        findings.append(diagnostic(
            "DOC-002", "section-headings", relative,
            "Managed page must have exactly one nonempty H1", h1[0][0] if h1 else body_start_line,
        ))
    h2 = [(idx, line[3:].strip()) for idx, line in enumerate(masked) if line.startswith("## ")]
    expected_headings = [section["heading"] for section in spec["required_sections"]]
    if [heading for _, heading in h2] != expected_headings:
        findings.append(diagnostic(
            "DOC-002", "section-headings", relative,
            "H2 headings differ from the required ordered chapters",
            (body_start_line + h2[0][0]) if h2 else body_start_line,
        ))

    anchor_re = re.compile(contract["profile"]["anchor_policy"]["format"])
    h2_anchors: list[tuple[int, str | None]] = []
    for index, section in enumerate(spec["required_sections"]):
        key = section["key"]
        if index >= len(h2):
            continue
        h2_idx = h2[index][0]
        h2_abs = body_start_line + h2_idx
        before = h2_idx - 1
        while before >= 0 and not masked[before].strip():
            before -= 1
        prev_line = masked[before] if before >= 0 else ""
        anchor_match = ANCHOR.fullmatch(prev_line)
        carrying = anchor_match.group(1) if anchor_match and anchor_re.fullmatch(anchor_match.group(1)) else None
        h2_anchors.append((h2_idx, carrying))
        if carrying is None:
            findings.append(diagnostic(
                "DOC-002", "missing-anchor", relative,
                f"Section {key} needs a profile-compliant anchor before H2", h2_abs,
            ))
        end_idx = h2[index + 1][0] if index + 1 < len(h2) else len(masked)
        block = masked[h2_idx + 1:end_idx]
        start_marker = CONTENT_START.format(key=key)
        end_marker = CONTENT_END.format(key=key)
        starts = [off for off, row in enumerate(block) if row.strip() == start_marker]
        ends = [off for off, row in enumerate(block) if row.strip() == end_marker]
        if len(starts) != 1 or len(ends) != 1 or ends[0] <= starts[0] \
                or not "\n".join(body_lines[h2_idx + 1 + starts[0] + 1:h2_idx + 1 + ends[0]]).strip():
            findings.append(diagnostic(
                "DOC-003", "empty-content", relative,
                f"Section {key} prose is empty or content boundaries are damaged", h2_abs,
            ))

    # 8. Mermaid layout checks + concise single-line captions + frontmatter diagram alignment
    max_nodes = int(contract["profile"].get("diagram_rules", {}).get("max_mermaid_nodes", 20))
    m_findings, mermaid_blocks = mermaid_findings(body_lines, body_start_line, relative, max_nodes=max_nodes)
    findings.extend(m_findings)

    def carrying_anchor_for(line_idx: int) -> str | None:
        owner = None
        for h_idx, anc in h2_anchors:
            if h_idx < line_idx:
                owner = anc
            else:
                break
        return owner

    caption_re = CAPTION_POLICY[effective["language"]]["caption_re"]
    body_diagrams: dict[str, dict[str, Any]] = {}
    seen_assets: set[str] = set()
    caption_line_indices: set[int] = set()

    def check_caption_after(end_idx: int, kind: str, asset_title: str | None = None, asset_path: str | None = None) -> None:
        abs_line = body_start_line + end_idx
        caption_idx = end_idx + 2 if end_idx + 2 < len(body_lines) and not body_lines[end_idx + 1].strip() else None
        match = caption_re.fullmatch(body_lines[caption_idx].rstrip()) if caption_idx is not None else None
        if match is None:
            findings.append(diagnostic(
                "DOC-005", "diagram-caption-missing", relative,
                f"{kind.upper()} diagram must be immediately followed by a single-line concise caption",
                abs_line,
            ))
            return
        caption_line_indices.add(caption_idx)
        # Reject legacy 6-field caption walls immediately after the caption line
        probe = caption_idx + 1
        while probe < len(body_lines) and body_lines[probe].startswith(">"):
            if LEGACY_CAPTION_FIELD_RE.match(body_lines[probe]):
                findings.append(diagnostic(
                    "DOC-005", "diagram-caption-bloat", relative,
                    "Legacy multi-field caption wall is forbidden in schema 2.0 body; keep 1 concise sentence and put metadata in frontmatter",
                    body_start_line + probe,
                ))
                break
            probe += 1

        sec_id, ordinal_str, cap_title = match.group(1), match.group(2), match.group(3)
        did = f"{sec_id}-{ordinal_str}"
        carrying = carrying_anchor_for(end_idx)
        if carrying is None or carrying.casefold() != sec_id.casefold() or int(ordinal_str) < 1:
            findings.append(diagnostic(
                "DOC-005", "figure-block", relative,
                f"Diagram ID {did} does not match carrying section anchor {carrying}",
                body_start_line + caption_idx,
            ))
        if kind == "svg" and asset_title is not None and cap_title != asset_title:
            findings.append(diagnostic(
                "DOC-005", "figure-block", relative,
                f"Figure caption title differs from SVG alt text for {did}",
                body_start_line + caption_idx,
            ))
        if did in body_diagrams:
            findings.append(diagnostic(
                "DOC-005", "duplicate-figure", relative,
                f"Repeated diagram ID: {did}", body_start_line + caption_idx,
            ))
        else:
            body_diagrams[did] = {"kind": kind, "asset": asset_path, "line": body_start_line + caption_idx}

    # Check every SVG embed
    for idx, line in enumerate(masked):
        img = IMAGE.fullmatch(line)
        if img is None:
            continue
        asset = img.group(2).strip()
        abs_line = body_start_line + idx
        if re.fullmatch(r"assets/[a-z0-9]+(?:-[a-z0-9]+)*\.svg", asset) is None:
            findings.append(diagnostic(
                "DOC-005", "figure-block", relative,
                f"Figure asset path must match assets/<slug>.svg: {asset}", abs_line,
            ))
        dest = _rel_target(relative, asset)
        asset_ok = False
        if dest is not None and dest[0]:
            try:
                safe_path = _safe_rel(dest[0], "Figure asset")
                _reject_symlinks(target, safe_path)
                asset_ok = (target / safe_path).is_file()
            except DocumentKitError:
                asset_ok = False
        if not asset_ok:
            findings.append(diagnostic(
                "DOC-005", "missing-figure", relative,
                f"Figure asset does not exist: {asset}", abs_line,
            ))
        if asset in seen_assets:
            findings.append(diagnostic(
                "DOC-005", "duplicate-figure", relative,
                f"Repeated figure asset: {asset}", abs_line,
            ))
        seen_assets.add(asset)
        check_caption_after(idx, "svg", asset_title=img.group(1), asset_path=asset)

    # Check every Mermaid block
    for _, end_idx in mermaid_blocks:
        check_caption_after(end_idx, "mermaid")

    # Detect orphan numbered captions without an adjacent SVG or Mermaid block
    for idx, line in enumerate(masked):
        if idx not in caption_line_indices and caption_re.fullmatch(line.rstrip()):
            findings.append(diagnostic(
                "DOC-005", "figure-block", relative,
                "Numbered diagram caption has no adjacent SVG or Mermaid block",
                body_start_line + idx,
            ))

    # Align body diagrams 1-to-1 with frontmatter diagrams metadata
    fm_diagrams = {item["id"]: item for item in norm_meta.get("diagrams", [])}
    for did, info in body_diagrams.items():
        meta = fm_diagrams.get(did)
        if meta is None:
            findings.append(diagnostic(
                "DOC-005", "diagram-metadata-mismatch", relative,
                f"Body diagram {did} is missing its frontmatter diagrams metadata record",
                info["line"],
            ))
        elif meta["kind"] != info["kind"] or (info["kind"] == "svg" and meta.get("asset") != info["asset"]):
            findings.append(diagnostic(
                "DOC-005", "diagram-metadata-mismatch", relative,
                f"Frontmatter metadata for diagram {did} disagrees with body embed kind/asset",
                info["line"],
            ))
    for did in fm_diagrams:
        if did not in body_diagrams:
            findings.append(diagnostic(
                "DOC-005", "diagram-metadata-mismatch", relative,
                f"Frontmatter diagram metadata {did} has no matching diagram in body",
                1,
            ))

    return findings


def v2_attach_figure_transform(
    source: str,
    target: Path,
    relative: str,
    spec: Mapping[str, Any],
    effective: Mapping[str, Any],
    section_key: str,
    figure: Mapping[str, Any],
    concern: str | None = None,
) -> tuple[str, str]:
    """Attach an SVG or Mermaid diagram with 1-line body caption + frontmatter metadata."""
    from .core import ANCHOR, CONTENT_END, _read_project_file, _section_bounds, _section_span

    if not any(s["key"] == section_key for s in spec["required_sections"]):
        raise _error("invalid-request", f"Unknown section key: {section_key}")
    if not isinstance(figure, dict):
        raise _error("invalid-request", "Schema 2.0 figure must be an object")
    has_asset = "asset" in figure and figure["asset"] is not None
    has_mermaid = "mermaid" in figure and figure["mermaid"] is not None
    if has_asset == has_mermaid:
        raise _error("invalid-request", "Schema 2.0 figure requires exactly one of asset or mermaid")

    allowed = {"title", "caption", "model_view", "status", "limits", "asset", "mermaid", "companions", "concern"}
    if not set(figure).issubset(allowed):
        raise _error("invalid-request", f"Unexpected keys in schema 2.0 figure: {sorted(set(figure) - allowed)}")
    title = _text(figure.get("title"), "figure.title", "figure-block")
    caption = _text(figure.get("caption"), "figure.caption", "figure-block")
    if "\n" in caption or "\r" in caption:
        raise _error("figure-block", "Schema 2.0 figure caption must be a single concise sentence", "DOC-005")

    fm, body, _ = parse_frontmatter(source, relative)
    start, end = _section_span(source, spec, section_key)
    block = source[start:end]
    anchor = next(
        (m.group(1) for row in reversed(source[:start].splitlines()[-3:]) if (m := ANCHOR.fullmatch(row))),
        None,
    )
    if anchor is None:
        raise _error("missing-anchor", f"Section {section_key} lacks an anchor", "DOC-002")

    policy = CAPTION_POLICY[effective["language"]]
    fig_label = policy["figure_label"]
    colon = policy["colon"]
    existing_ordinals = [
        int(m.group(1))
        for m in re.finditer(rf"(?m)^>\s*\*\*{re.escape(fig_label)}\s+{re.escape(anchor)}-(\d+)\s+—", block)
    ]
    ordinal = max(existing_ordinals, default=0) + 1
    did = f"{anchor}-{ordinal}"

    record_input: dict[str, Any] = {
        "id": did,
        "kind": "svg" if has_asset else "mermaid",
        "model_view": figure.get("model_view"),
        "status": figure.get("status"),
        "limits": figure.get("limits"),
    }
    if has_asset:
        asset = _text(figure["asset"], "figure.asset", "figure-block")
        if re.fullmatch(r"assets/[a-z0-9]+(?:-[a-z0-9]+)*\.svg", asset) is None:
            raise _error("unsafe-path", "Figure asset must be semantic assets/<name>.svg", "DOC-005")
        asset_rel = (PurePosixPath(relative).parent / asset).as_posix()
        _read_project_file(target, asset_rel, "missing-figure")
        if f"]({asset})" in source:
            raise _error("duplicate-figure", f"Asset is already embedded: {asset}", "DOC-005")
        record_input["asset"] = asset
        visual = f"![{title}]({asset})"
    else:
        mermaid_src = _text(figure["mermaid"], "figure.mermaid", "figure-block")
        if "```" in mermaid_src:
            raise _error("figure-block", "Mermaid source must not contain triple backticks", "DOC-005")
        visual = f"```mermaid\n{mermaid_src}\n```"

    eff_concern = concern if concern is not None else figure.get("concern")
    if eff_concern is not None:
        record_input["concern"] = eff_concern
    if figure.get("companions") is not None:
        record_input["companions"] = figure["companions"]
    record = _validate_diagram_record(record_input)

    rendered_figure = f"{visual}\n\n> **{fig_label} {did} — {title}{colon}** {caption}"

    # Insert rendered figure into section body
    _, finish = _section_bounds(source, section_key)
    insertion = finish + len(CONTENT_END.format(key=section_key))
    updated_all = source[:insertion] + "\n\n" + rendered_figure + "\n" + source[insertion:]

    # Rebuild frontmatter with appended diagram record
    _, updated_body, _ = parse_frontmatter(updated_all, relative)
    new_diagrams = list(fm.get("diagrams") or []) + [record]
    new_fm = render_frontmatter(
        effective,
        {
            "status": fm["status"],
            "revision": fm["revision"],
            "model_sources": fm["model_sources"],
            **({"trace": fm["trace"]} if "trace" in fm else {}),
            "diagrams": new_diagrams,
        },
    )
    return new_fm + "\n" + updated_body, did


def _validate_v2_sections(value: Any) -> None:
    if not isinstance(value, list) or not value:
        raise _error("invalid-catalog", "Variant required_sections must be a nonempty array", "DOC-002")
    keys = set()
    for section in value:
        if not isinstance(section, dict) or set(section) != {"key", "heading", "guidance"}:
            raise _error("invalid-catalog", "Schema 2.0 section requires key, heading, and guidance", "DOC-002")
        key = section["key"]
        if not isinstance(key, str) or re.fullmatch(r"[a-z]+(?:-[a-z]+)*", key) is None or key in keys:
            raise _error("invalid-catalog", f"Duplicate or invalid section key: {key}", "DOC-002")
        keys.add(key)
        _text(section["heading"], "Variant section heading", "invalid-catalog")
        _text(section["guidance"], "Variant section guidance", "invalid-catalog")


def _validate_v2_template(entry_id: str, variant: Mapping[str, Any], text: str, language: str) -> None:
    sections = variant["required_sections"]
    keys = [s["key"] for s in sections]
    if not text.startswith("{{frontmatter}}\n\n# {{title}}\n"):
        raise _error("invalid-catalog", f"Schema 2.0 template must start with frontmatter + H1: {entry_id}/{language}", "DOC-002")
    if re.findall(r"^## (.+)$", text, re.M) != [s["heading"] for s in sections]:
        raise _error("invalid-catalog", f"Template headings differ for {entry_id}/{language}", "DOC-002")
    if re.findall(r"\{\{section_id:([^}]+)\}\}", text) != keys \
            or re.findall(r"\{\{content:([^}]+)\}\}", text) != keys:
        raise _error("invalid-catalog", f"Template section tokens differ for {entry_id}/{language}", "DOC-002")
    expected = ["frontmatter", "title", "related_links"]
    expected += [f"section_id:{k}" for k in keys]
    expected += [f"content:{k}" for k in keys]
    if Counter(re.findall(r"\{\{([^{}]+)\}\}", text)) != Counter(expected):
        raise _error("invalid-catalog", f"Template tokens differ for {entry_id}/{language}", "DOC-002")


def _v2_indexes(contract: Mapping[str, Any]) -> tuple[list[dict[str, Any]], list[dict[str, Any]], dict[str, str]]:
    from .bilingual import mime_type

    resources = contract["resources"]
    variant_index = []
    for entry in contract["entries_by_id"].values():
        for language in LANGUAGES:
            variant = entry["variants"][language]
            for kind in RESOURCE_KINDS:
                path = variant["resources"][kind]
                variant_index.append({
                    "template_id": entry["template_id"],
                    "document_class": entry["document_class"],
                    "language": language,
                    "kind": kind,
                    "path": path,
                    "sha256": hashlib.sha256(resources[path]).hexdigest(),
                    "mime_type": mime_type(path),
                })
    shared_index = [
        {"path": path, "sha256": hashlib.sha256(resources[path]).hexdigest(), "mime_type": mime_type(path)}
        for path in sorted(contract["shared_resource_paths"], key=lambda v: v.encode("utf-8"))
    ]
    paths = [item["path"] for item in variant_index] + [item["path"] for item in shared_index]
    return variant_index, shared_index, {path: resources[path].decode("utf-8") for path in paths}


def load_v2_contract(root: Path, legacy_loader) -> dict[str, Any]:
    """Load and validate a schema 2.0 reader-first document-kit contract pack."""
    from .bilingual import _reject_hash_keys, select_language
    from .catalog import _markdown_security, _string_list, _validate_source, _validate_usage
    from .routes import request_selection, resolve, validate_family, validate_routes

    resources: dict[str, bytes] = {}
    roles: dict[str, str] = {}

    def add(value: Any, role: str, code: str = "invalid-catalog") -> str:
        relative = _safe_rel(value, "Catalog resource", code).as_posix()
        if relative in roles and roles[relative] != role:
            raise _error(code, f"Resource {relative} has conflicting or duplicate roles", "DOC-002")
        roles[relative] = role
        if relative not in resources:
            try:
                data = _read_pack_file(root, relative)
            except DocumentKitError as error:
                raise _error(code, f"Cannot read catalog resource {relative}: {error.message}", "DOC-002") from error
            try:
                data.decode("utf-8")
            except UnicodeError as error:
                raise _error(code, f"Catalog resource is not UTF-8: {relative}", "DOC-002") from error
            resources[relative] = data
        return relative

    def json_resource(value: Any, role: str, code: str = "invalid-catalog") -> Any:
        relative = add(value, role, code)
        try:
            return json.loads(resources[relative].decode("utf-8"), object_pairs_hook=_unique_pairs)
        except (UnicodeError, ValueError) as error:
            raise _error(code, f"Invalid JSON resource {relative}: {error}", "DOC-002") from error

    profile = json_resource("profile.json", "profile", "invalid-profile")
    if not isinstance(profile, dict) or profile.get("schema_version") != "2.0":
        raise _error("invalid-profile", "Unsupported profile schema")
    required_profile_keys = (
        "profile_id", "version", "rules_file", "skill_file", "document_classes", "project",
        "anchor_policy", "figure_block", "diagram_rules", "validation", "catalog",
        "compatibility_packs", "language_policy",
    )
    for key in required_profile_keys:
        if key not in profile:
            raise _error("invalid-profile", f"Profile is missing {key}")
    if profile["language_policy"] != {"supported_ids": ["en", "zh-CN"], "default": "en"}:
        raise _error("invalid-profile", "Schema 2.0 language_policy must declare exact en/zh-CN IDs and en default")
    _text(profile["profile_id"], "profile_id", "invalid-profile")
    _text(profile["version"], "version", "invalid-profile")

    project = profile["project"]
    if not isinstance(project, dict) or not isinstance(project.get("docs_root"), str):
        raise _error("invalid-profile", "Project documentation root is invalid")
    docs_root = _safe_rel(project["docs_root"], "Documentation root", "invalid-profile").as_posix()
    required_roots = project.get("model_roots")
    optional_roots = project.get("optional_model_roots", [])
    if not isinstance(required_roots, list) or not required_roots or not isinstance(optional_roots, list) \
            or any(not isinstance(item, str) for item in [*required_roots, *optional_roots]):
        raise _error("invalid-profile", "Model roots must be nonempty required and optional path lists")
    if len(set([*required_roots, *optional_roots])) != len(required_roots) + len(optional_roots):
        raise _error("invalid-profile", "Model roots must be unique")
    for path in [*required_roots, *optional_roots]:
        _safe_rel(path, "Model root", "invalid-profile")

    anchors = profile["anchor_policy"]
    if not isinstance(anchors, dict) or not isinstance(anchors.get("format"), str):
        raise _error("invalid-profile", "Anchor policy is invalid")
    try:
        re.compile(anchors["format"])
    except re.error as error:
        raise _error("invalid-profile", f"Anchor format is invalid: {error}") from error

    validation = profile["validation"]
    if not isinstance(validation, dict) or validation.get("identity_location") != "yaml_frontmatter" \
            or not isinstance(validation.get("placeholder_patterns"), list):
        raise _error("invalid-profile", "Schema 2.0 validation policy must declare yaml_frontmatter identity")
    for pattern in validation["placeholder_patterns"]:
        try:
            re.compile(pattern)
        except (TypeError, re.error) as error:
            raise _error("invalid-profile", f"Invalid placeholder pattern: {error}") from error

    diagram_rules = profile["diagram_rules"]
    if not isinstance(diagram_rules, dict) or not isinstance(diagram_rules.get("max_mermaid_nodes"), int) \
            or diagram_rules["max_mermaid_nodes"] < 5:
        raise _error("invalid-profile", "diagram_rules.max_mermaid_nodes must be an integer >= 5")

    figure = profile["figure_block"]
    if not isinstance(figure, dict) or figure.get("style") != "single-line-caption-plus-frontmatter" \
            or not isinstance(figure.get("statuses"), list) or not figure["statuses"] \
            or not isinstance(figure.get("templates"), dict) or set(figure["templates"]) != set(LANGUAGES):
        raise _error("invalid-profile", "Schema 2.0 figure_block policy is invalid")
    if any(figure["templates"][lang] != f"templates/figure-block.{lang}.md" for lang in LANGUAGES):
        raise _error("invalid-profile", "Figure templates must bind each exact language-owned path")

    classes = profile["document_classes"]
    if not isinstance(classes, dict) or not classes:
        raise _error("invalid-profile", "document_classes must be a nonempty object")
    for class_name, spec in classes.items():
        if not isinstance(spec, dict) or re.fullmatch(r"[a-z]+(?:-[a-z]+)*", class_name) is None:
            raise _error("invalid-profile", f"Invalid class {class_name}")
        for key in ("path_template", "filename_pattern", "default_template_id"):
            if key not in spec:
                raise _error("invalid-profile", f"{class_name} is missing {key}")
        route = spec["path_template"]
        if not isinstance(route, str) or route.count("{name}") != 1 or not route.endswith(".md"):
            raise _error("invalid-profile", f"Invalid class route {route}")
        _safe_rel(route.replace("{name}", "sample"), "Class route", "invalid-profile")
        if not route.startswith(docs_root + "/"):
            raise _error("invalid-profile", f"Class route escapes documentation root: {route}")
    validate_routes(profile)

    manifest_info = profile["catalog"]
    if not isinstance(manifest_info, dict) \
            or set(manifest_info) != {"manifest", "sources", "routing_guide", "mixed_fixture", "entry_root"} \
            or manifest_info["entry_root"] != "catalog/entries":
        raise _error("invalid-profile", "Schema 2.0 catalog declarations are invalid")
    manifest = json_resource(manifest_info["manifest"], "manifest")
    sources_doc = json_resource(manifest_info["sources"], "sources")
    routing_guide = add(manifest_info["routing_guide"], "routing-guide")
    mixed_path = add(manifest_info["mixed_fixture"], "mixed-fixture")
    mixed_fixture = json_resource(manifest_info["mixed_fixture"], "mixed-fixture")

    if not isinstance(manifest, dict) or set(manifest) != {"schema_version", "profile_id", "version", "entries"} \
            or manifest.get("schema_version") != "2.0" or manifest.get("profile_id") != profile["profile_id"] \
            or manifest.get("version") != profile["version"] or not isinstance(manifest.get("entries"), list):
        raise _error("invalid-catalog", "Schema 2.0 manifest identity or shape is invalid", "DOC-002")
    if not isinstance(sources_doc, dict) or set(sources_doc) != {"sources"} or not isinstance(sources_doc.get("sources"), list):
        raise _error("invalid-source", "Source register shape is invalid", "DOC-006")
    source_records = sources_doc["sources"]
    source_ids = set()
    for record in source_records:
        _validate_source(record)
        if record["source_id"] in source_ids:
            raise _error("invalid-source", f"Duplicate source ID: {record['source_id']}", "DOC-006")
        source_ids.add(record["source_id"])

    bundled = profile["profile_id"] == "xdesign-sysml-docs" and profile["version"] == "2.0.0"
    entries: dict[str, Any] = {}
    fixtures_by_id: dict[str, dict[str, Any]] = {}
    variant_resource_paths: set[str] = set()
    shared_paths = {manifest_info["sources"], routing_guide, mixed_path, *figure["templates"].values()}
    variant_keys = {
        "title", "scenario", "when_to_use", "when_not_to_use", "anti_scope",
        "design_questions", "required_sections", "resources",
    }

    for entry in manifest["entries"]:
        if not isinstance(entry, dict) or set(entry) != {"template_id", "document_class", "sources", "checks", "variants"}:
            raise _error("invalid-catalog", "Schema 2.0 entry fields differ from required set", "DOC-002")
        entry_id = entry["template_id"]
        if not isinstance(entry_id, str) or re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", entry_id) is None or entry_id in entries:
            raise _error("invalid-catalog", f"Duplicate or invalid template ID: {entry_id}", "DOC-002")
        if not isinstance(entry["document_class"], str) or entry["document_class"] not in classes:
            raise _error("invalid-catalog", f"Unknown entry class for {entry_id}", "DOC-002")
        if not isinstance(entry["sources"], list) or not entry["sources"]:
            raise _error("invalid-source", f"Entry {entry_id} has no sources", "DOC-006")
        for usage in entry["sources"]:
            _validate_usage(usage, source_ids)
        checks = _string_list(entry["checks"], "Entry checks", False)
        if not set(checks).issubset(CHECK_IDS_V2):
            raise _error("invalid-catalog", f"Unimplemented check IDs for {entry_id}", "DOC-002")
        variants = entry["variants"]
        if not isinstance(variants, dict) or set(variants) != set(LANGUAGES):
            raise _error("invalid-catalog", f"Entry {entry_id} must declare exact en and zh-CN variants", "DOC-002")
        fixtures_by_id[entry_id] = {}
        for language in LANGUAGES:
            variant = variants[language]
            if not isinstance(variant, dict) or set(variant) != variant_keys:
                raise _error("invalid-catalog", f"Variant fields differ for {entry_id}/{language}", "DOC-002")
            _text(variant["title"], "title", "invalid-catalog")
            _text(variant["scenario"], "scenario", "invalid-catalog")
            for list_key in ("when_to_use", "when_not_to_use", "anti_scope", "design_questions"):
                _string_list(variant[list_key], list_key, False)
            _validate_v2_sections(variant["required_sections"])
            declarations = variant["resources"]
            if not isinstance(declarations, dict) or set(declarations) != set(RESOURCE_KINDS):
                raise _error("invalid-catalog", f"Variant resources differ for {entry_id}/{language}", "DOC-002")
            for kind in RESOURCE_KINDS:
                ext = "json" if kind == "fixture" else "md"
                expected = f"catalog/entries/{entry_id}/{language}/{kind}.{ext}"
                if declarations[kind] != expected:
                    raise _error("invalid-catalog", f"Declared path differs from canonical variant path: {declarations[kind]}", "DOC-002")
                path = add(declarations[kind], f"variant:{entry_id}:{language}:{kind}")
                variant_resource_paths.add(path)
            _validate_v2_template(entry_id, variant, resources[declarations["template"]].decode("utf-8"), language)
            _markdown_security(resources[declarations["guide"]].decode("utf-8"), declarations["guide"])
            # Security check on example body (after frontmatter)
            _, ex_body, _ = parse_frontmatter(resources[declarations["example"]].decode("utf-8"), declarations["example"])
            _markdown_security(ex_body, declarations["example"])
            fixture = json_resource(declarations["fixture"], f"variant:{entry_id}:{language}:fixture")
            expected_fixture_keys = {
                "profile_id", "version", "contract_digest_version", "language", "document_class",
                "name", "template_id", "metadata", "sections", "models", "figures", "expected_document",
            }
            if not isinstance(fixture, dict) or set(fixture) != expected_fixture_keys:
                raise _error("invalid-catalog", f"Fixture fields differ for {entry_id}/{language}", "DOC-007")
            if fixture["profile_id"] != profile["profile_id"] or fixture["version"] != profile["version"] \
                    or fixture["contract_digest_version"] != "4" or fixture["language"] != language \
                    or fixture["document_class"] != entry["document_class"] or fixture["template_id"] != entry_id \
                    or fixture["expected_document"] != declarations["example"]:
                raise _error("invalid-catalog", f"Fixture identity differs for {entry_id}/{language}", "DOC-007")
            _reject_hash_keys(fixture)
            fixtures_by_id[entry_id][language] = fixture
        if [s["key"] for s in variants["en"]["required_sections"]] != [s["key"] for s in variants["zh-CN"]["required_sections"]]:
            raise _error("invalid-catalog", f"Variant section keys differ for {entry_id}", "DOC-002")
        entries[entry_id] = entry

    if bundled:
        actual_inv = {eid: e["document_class"] for eid, e in entries.items()}
        if actual_inv != BUNDLED_INVENTORY:
            raise _error("invalid-catalog", "Bundled 6-entry schema 2.0 inventory is invalid", "DOC-002")

    for class_name, spec in classes.items():
        default_id = spec["default_template_id"]
        if default_id not in entries or entries[default_id]["document_class"] != class_name:
            raise _error("template-default", f"Invalid default template for {class_name}: {default_id}", "DOC-002")

    def validate_fixture_inputs(items: Any, label: str, is_fig: bool) -> None:
        if not isinstance(items, list):
            raise _error("invalid-catalog", f"{label} must be a list", "DOC-007")
        for item in items:
            if not isinstance(item, dict) or set(item) != {"pack", "target"}:
                raise _error("invalid-catalog", f"{label} item needs pack and target", "DOC-007")
            shared_paths.add(add(item["pack"], "figure" if is_fig else "model"))
            _safe_rel(item["target"], f"{label}.target")

    for eid, entry in entries.items():
        for lang in LANGUAGES:
            fixture = fixtures_by_id[eid][lang]
            validate_fixture_inputs(fixture["models"], f"{eid}/{lang}.models", False)
            validate_fixture_inputs(fixture["figures"], f"{eid}/{lang}.figures", True)
            resolve(profile, request_selection(fixture["document_class"], fixture["name"], None))
            validate_v2_metadata(fixture["metadata"])

    # Validate mixed fixture
    expected_mixed = {"profile_id", "version", "contract_digest_version", "documents", "models", "figures"}
    if not isinstance(mixed_fixture, dict) or set(mixed_fixture) != expected_mixed \
            or mixed_fixture["profile_id"] != profile["profile_id"] or mixed_fixture["version"] != profile["version"] \
            or mixed_fixture["contract_digest_version"] != "4" or not isinstance(mixed_fixture["documents"], list) \
            or not mixed_fixture["documents"]:
        raise _error("invalid-catalog", "Schema 2.0 mixed fixture identity or shape is invalid", "DOC-007")
    _reject_hash_keys(mixed_fixture)
    validate_fixture_inputs(mixed_fixture["models"], "mixed.models", False)
    validate_fixture_inputs(mixed_fixture["figures"], "mixed.figures", True)
    for doc in mixed_fixture["documents"]:
        req = {"document_class", "name", "template_id", "language", "metadata", "sections", "expected_document"}
        if not isinstance(doc, dict) or set(doc) != req:
            raise _error("invalid-catalog", "Mixed document item shape is invalid", "DOC-007")
        lang = select_language({"profile": profile}, doc["language"])
        entry = entries.get(doc["template_id"])
        if entry is None or entry["document_class"] != doc["document_class"] \
                or doc["expected_document"] != entry["variants"][lang]["resources"]["example"]:
            raise _error("invalid-catalog", "Mixed document references unknown template/example", "DOC-007")

    add(profile["rules_file"], "rules", "invalid-profile")
    add(profile["skill_file"], "skill", "invalid-profile")
    add("README.md", "readme", "invalid-profile")
    add("API.md", "consumer-api", "invalid-profile")
    for lang in LANGUAGES:
        add(figure["templates"][lang], "figure-template", "invalid-profile")
    owned_paths = set(resources)

    # Load and bind compatibility packs
    compatibility_contracts = []
    descriptor_pairs = []
    if not isinstance(profile["compatibility_packs"], list):
        raise _error("invalid-profile", "compatibility_packs must be an array")
    child_roots: set[str] = set()
    for descriptor in profile["compatibility_packs"]:
        if not isinstance(descriptor, dict) \
                or set(descriptor) != {"profile_id", "version", "root", "contract_sha256", "contract_digest_version"}:
            raise _error("invalid-profile", "Compatibility descriptor shape is invalid")
        comp_root = _safe_rel(descriptor["root"], "Compatibility root", "invalid-profile").as_posix()
        _reject_symlinks(root, PurePosixPath(comp_root))
        if comp_root in child_roots or any(comp_root.startswith(r + "/") or r.startswith(comp_root + "/") for r in child_roots):
            raise _error("invalid-profile", "Overlapping compatibility roots")
        child_roots.add(comp_root)
        compat = legacy_loader(root / comp_root)
        compatibility_contracts.append(compat)
        descriptor_pairs.append((descriptor, compat, comp_root))
        for rel, val in compat["resources"].items():
            data = val[1] if isinstance(val, tuple) else val
            path = add(f"{comp_root}/{rel}", "compatibility")
            if resources[path] != data:
                raise _error("invalid-catalog", f"Compatibility bytes differ: {path}", "DOC-002")

    contract_sha256 = digest_v4(resources)
    if not isinstance(contract_sha256, str) or re.fullmatch(r"[0-9a-f]{64}", contract_sha256) is None or contract_sha256 == ZERO:
        raise _error("invalid-catalog", "Recomputed v4 contract digest is zero or malformed", "DOC-002")

    # Sentinel verification for stored examples
    example_paths = {e["variants"][l]["resources"]["example"] for e in manifest["entries"] for l in LANGUAGES}
    fixture_paths = {e["variants"][l]["resources"]["fixture"] for e in manifest["entries"] for l in LANGUAGES} | {mixed_path}
    for path in fixture_paths:
        if contract_sha256.encode("ascii") in resources[path] or ZERO.encode("ascii") in resources[path]:
            raise _error("invalid-catalog", f"Fixture must not contain contract digest or sentinel: {path}", "DOC-007", path)
    for entry in manifest["entries"]:
        for lang in LANGUAGES:
            path = entry["variants"][lang]["resources"]["example"]
            data = resources[path]
            ex_id = frontmatter_identity(data.decode("utf-8"), path)
            expected_id = {
                "profile_id": profile["profile_id"],
                "version": profile["version"],
                "document_class": entry["document_class"],
                "template_id": entry["template_id"],
                "language": lang,
                "contract_sha256": ZERO,
                "contract_digest_version": "4",
            }
            if ex_id != expected_id or data.count(ZERO.encode("ascii")) != 1 or contract_sha256.encode("ascii") in data:
                raise _error("invalid-catalog", f"Stored v2 example identity or sentinel is invalid: {path}", "DOC-002", path, 1)
    for path in owned_paths:
        if path not in example_paths and ZERO.encode("ascii") in resources[path]:
            raise _error("invalid-catalog", f"Stored-example sentinel occurs outside example: {path}", "DOC-002", path)

    for descriptor, compat, comp_root in descriptor_pairs:
        if compat["profile"]["profile_id"] != descriptor["profile_id"] \
                or compat["profile"]["version"] != descriptor["version"] \
                or compat["contract_sha256"] != descriptor["contract_sha256"] \
                or compat["contract_digest_version"] != descriptor["contract_digest_version"]:
            raise _error("contract-drift", f"Compatibility contract differs from descriptor: {comp_root}")

    if bundled:
        expected_bindings = {
            "compatibility/v1.0.0": ("xdesign-sysml-docs", "1.0.0", "1fc588f652dec5e36504b9a2c9046539857094177cdfb790d88626174d2926a6", "1"),
            "compatibility/v1.1.0": ("xdesign-sysml-docs", "1.1.0", "e2b827c6e929f4a8d03344a91ca72f2eb837962e916d5e7f0487e315e1440cef", "2"),
            "compatibility/v1.2.0": ("xdesign-sysml-docs", "1.2.0", "a4ab976f05769bff34f3b6d3acd0de1dafb728dcf372d099fc3ac938758cf698", "2"),
            "compatibility/v1.3.0": ("xdesign-sysml-docs", "1.3.0", "cd07b9f3dc2b429dc485d9f401d072028b848d7c8d9144be67916a7d81e56f34", "3"),
        }
        actual_bindings = {
            d["root"]: tuple(d[k] for k in ("profile_id", "version", "contract_sha256", "contract_digest_version"))
            for d in profile["compatibility_packs"]
        }
        if actual_bindings != expected_bindings:
            raise _error("contract-drift", "Bundled schema 2.0 compatibility bindings differ from exact prior releases")

    validate_family(profile, compatibility_contracts)

    figure_templates = {}
    for lang in LANGUAGES:
        path = figure["templates"][lang]
        text = resources[path].decode("utf-8")
        policy = CAPTION_POLICY[lang]
        expected_tokens = Counter(["asset", "title", "title", "section_id", "ordinal", "caption"])
        if Counter(re.findall(r"\{\{([^{}]+)\}\}", text)) != expected_tokens \
                or not text.startswith(f"![{{{{title}}}}]({{{{asset}}}})\n\n> **{policy['figure_label']} "):
            raise _error("invalid-profile", f"Schema 2.0 figure template is invalid for {lang}")
        figure_templates[lang] = text

    templates = {}
    for class_name, spec in classes.items():
        entry = entries[spec["default_template_id"]]
        templates[class_name] = resources[entry["variants"]["en"]["resources"]["template"]].decode("utf-8")
    templates["figure-block"] = figure_templates["en"]

    contract = {
        "root": root,
        "profile": profile,
        "rules": resources[profile["rules_file"]].decode("utf-8"),
        "templates": templates,
        "figure_templates": figure_templates,
        "resources": resources,
        "contract_sha256": contract_sha256,
        "contract_digest_version": "4",
        "entries_by_id": entries,
        "fixtures_by_id": fixtures_by_id,
        "mixed_fixture": mixed_fixture,
        "compatibility_contracts": compatibility_contracts,
        "shared_resource_paths": shared_paths,
        "variant_resource_paths": variant_resource_paths,
        "caption_policy": CAPTION_POLICY,
    }
    resource_index, shared_index, resource_bytes = _v2_indexes(contract)
    contract["resource_index"] = resource_index
    contract["shared_resource_index"] = shared_index
    contract["resource_bytes"] = resource_bytes
    contract["catalog"] = {
        "schema_version": "2.0",
        "profile_id": profile["profile_id"],
        "version": profile["version"],
        "language_policy": profile["language_policy"],
        "entries": manifest["entries"],
        "sources": source_records,
        "resource_index": resource_index,
        "shared_resource_index": shared_index,
    }
    return contract
