"""Stdio MCP adapter for one selected project and document contract.

The adapter contains no authoring rules. It delegates to the shared core and
refuses calls if the versioned profile, rules, or templates change after launch.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import inspect
from pathlib import Path
from typing import Any, Callable

from mcp.server import MCPServer
from mcp.server.mcpserver.exceptions import ResourceError, ResourceNotFoundError, ToolError

from . import core


@dataclass(frozen=True)
class _Binding:
    project_root: Path
    profile_root: Path
    contract_sha256: str
    schema_version: str


_binding: _Binding | None = None

class BoundMCPServer(MCPServer):
    async def call_tool(self, name, arguments, context=None):
        # Preflight raw JSON before SDK coercion or live pack reads. This keeps
        # all request-shape errors in the same public envelope as Python/CLI.
        if _binding is not None and _binding.schema_version in ("1.2", "1.3", "2.0") and name in (
            "get_contract", "plan_document", "create_document", "update_section",
            "attach_figure", "check_documents",
        ):
            selectors = ("target_root", "project_root", "profile_root", "profile")
            _reject_selectors(*(arguments.get(key) for key in selectors))
            try:
                inspect.signature(globals()[name]).bind(**arguments)
            except TypeError as error:
                raise _tool_error(core.DocumentKitError("invalid-request", str(error))) from error
            from .structured import preflight
            try:
                preflight(name, schema_version=_binding.schema_version, **{key:value for key,value in arguments.items() if key not in selectors})
            except core.DocumentKitError as error:
                raise _tool_error(error) from error
        return await super().call_tool(name, arguments, context)


mcp = BoundMCPServer(
    "xdesign-doc-kit",
    version="0.1.0",
    instructions=(
        "Read the selected contract before authoring. Plan each document, supply "
        "engineering content, then check the project. Structural results do not "
        "replace SysML compiler checks or engineering review."
    ),
)


def _error_envelope(code: str, message: str, diagnostics: list[dict[str, Any]] | None = None) -> str:
    findings = diagnostics or [
        {"rule": "input", "code": code, "file": "", "line": None, "detail": message}
    ]
    return json.dumps(
        {
            "ok": False,
            "error": {"code": code, "message": message},
            "diagnostics": findings,
        },
        ensure_ascii=False,
        sort_keys=True,
    )


def _tool_error(error: core.DocumentKitError) -> ToolError:
    return ToolError(json.dumps(error.as_dict(), ensure_ascii=False, sort_keys=True))


def _selected() -> _Binding:
    if _binding is None:
        raise RuntimeError("MCP server has no selected project/profile binding")
    return _binding


def _reject_selectors(
    target_root: str | None,
    project_root: str | None,
    profile_root: str | None,
    profile: str | None,
) -> None:
    if any(value is not None for value in (target_root, project_root, profile_root, profile)):
        raise ToolError(
            _error_envelope(
                "invalid-request",
                "This MCP process is bound to one project and contract at launch; root/profile tool arguments are refused",
            )
        )


def _live_contract() -> dict[str, Any]:
    selected = _selected()
    result = core.get_contract(selected.profile_root)
    if result["contract_sha256"] != selected.contract_sha256:
        raise core.DocumentKitError(
            "contract-drift",
            "The selected profile, rules, or templates changed after MCP launch; restart with a reviewed contract",
        )
    return result


def _tool_call(operation: Callable[..., dict[str, Any]], *args: Any, **kwargs: Any) -> dict[str, Any]:
    from .io_boundary import LAUNCH_PIN, LAUNCH_SCHEMA
    selected = _selected()
    token = LAUNCH_PIN.set(selected.contract_sha256)
    schema_token = LAUNCH_SCHEMA.set(selected.schema_version)
    try:
        return operation(*args, profile_root=selected.profile_root, **kwargs)
    except core.DocumentKitError as error:
        raise _tool_error(error) from error
    finally:
        LAUNCH_PIN.reset(token)
        LAUNCH_SCHEMA.reset(schema_token)



@mcp.tool()
def get_contract(
    target_root: str | None = None,
    project_root: str | None = None,
    profile_root: str | None = None,
    profile: str | None = None,
) -> dict[str, Any]:
    """Read the pinned profile, rules, templates, and contract digest."""
    _reject_selectors(target_root, project_root, profile_root, profile)
    try:
        return _live_contract()
    except core.DocumentKitError as error:
        raise _tool_error(error) from error


@mcp.tool()
def plan_document(
    document_class: str,
    name: str,
    target_root: str | None = None,
    project_root: str | None = None,
    profile_root: str | None = None,
    profile: str | None = None,
    template_id: str | None = None,
    layer: str | None = None,
    language: str | None = None,
) -> dict[str, Any]:
    """Resolve a class route, required metadata, and ordered sections without writing."""
    _reject_selectors(target_root, project_root, profile_root, profile)
    return _tool_call(core.plan_document, _selected().project_root, document_class, name,
                      template_id=template_id, layer=layer, language=language)


@mcp.tool()
def create_document(
    document_class: str,
    name: str,
    metadata: dict[str, Any],
    sections: dict[str, dict[str, Any]],
    target_root: str | None = None,
    project_root: str | None = None,
    profile_root: str | None = None,
    profile: str | None = None,
    template_id: str | None = None,
    layer: str | None = None,
    expected_contract_sha256: str | None = None,
    language: str | None = None,
) -> dict[str, Any]:
    """Write a complete new document from caller-supplied engineering content."""
    _reject_selectors(target_root, project_root, profile_root, profile)
    selected = _selected()
    return _tool_call(
        core.create_document,
        selected.project_root,
        document_class,
        name,
        metadata,
        sections,
        expected_contract_sha256=expected_contract_sha256 if expected_contract_sha256 is not None else selected.contract_sha256,
        layer=layer,
        template_id=template_id,
        language=language,
    )


@mcp.tool()
def update_section(
    document_class: str,
    name: str,
    section_key: str,
    content: str,
    expected_sha256: str,
    fields: dict[str, str] | None = None,
    target_root: str | None = None,
    project_root: str | None = None,
    profile_root: str | None = None,
    profile: str | None = None,
    layer: str | None = None,
    expected_contract_sha256: str | None = None,
    language: str | None = None,
) -> dict[str, Any]:
    """Update one anchored section only when its document hash is current."""
    _reject_selectors(target_root, project_root, profile_root, profile)
    selected = _selected()
    return _tool_call(
        core.update_section,
        selected.project_root,
        document_class,
        name,
        section_key,
        content,
        expected_sha256,
        fields=fields,
        expected_contract_sha256=expected_contract_sha256 if expected_contract_sha256 is not None else selected.contract_sha256,
        layer=layer,
        language=language,
    )


@mcp.tool()
def attach_figure(
    document_class: str,
    name: str,
    section_key: str,
    figure: dict[str, Any],
    expected_sha256: str,
    target_root: str | None = None,
    project_root: str | None = None,
    profile_root: str | None = None,
    profile: str | None = None,
    concern: str | None = None,
    layer: str | None = None,
    expected_contract_sha256: str | None = None,
    decision: dict[str, Any] | None = None,
    language: str | None = None,
) -> dict[str, Any]:
    """Embed an existing canonical SVG with the six required figure fields."""
    _reject_selectors(target_root, project_root, profile_root, profile)
    selected = _selected()
    return _tool_call(
        core.attach_figure,
        selected.project_root,
        document_class,
        name,
        section_key,
        figure,
        expected_sha256,
        expected_contract_sha256=expected_contract_sha256 if expected_contract_sha256 is not None else selected.contract_sha256,
        layer=layer,
        concern=concern,
        decision=decision,
        language=language,
    )


@mcp.tool()
def check_documents(
    document_class: str | None = None,
    target_root: str | None = None,
    project_root: str | None = None,
    profile_root: str | None = None,
    profile: str | None = None,
    selection: dict[str, Any] | None = None,
    language: str | None = None,
) -> dict[str, Any]:
    """Return deterministic findings for the bound project's document set."""
    _reject_selectors(target_root, project_root, profile_root, profile)
    return _tool_call(core.check_documents, _selected().project_root,
                      document_class=document_class, selection=selection, language=language)


def _resource_contract() -> dict[str, Any]:
    try:
        return _live_contract()
    except core.DocumentKitError as error:
        raise ResourceError(json.dumps(error.as_dict(), ensure_ascii=False, sort_keys=True)) from error


def _resource_failure(error: core.DocumentKitError) -> ResourceError:
    return ResourceError(json.dumps(error.as_dict(), ensure_ascii=False, sort_keys=True))


def _declared_resource_text(contract: dict[str, Any], template_id: str,
                            language: str, resource_kind: str) -> str:
    """Resolve and read only the snapshot already verified against the launch pin."""
    from .bilingual import declared_resource
    snapshot = {
        "profile": contract["profile"],
        "entries_by_id": {entry["template_id"]: entry for entry in contract["catalog"]["entries"]},
        "resources": {path: text.encode("utf-8") for path, text in contract["resource_bytes"].items()},
    }
    _, data = declared_resource(snapshot, template_id, language, resource_kind)
    return data.decode("utf-8")


@mcp.resource("xdesign-doc-kit://contract", mime_type="application/json")
def contract_resource() -> str:
    """Complete selected contract as JSON."""
    return json.dumps(_resource_contract(), ensure_ascii=False, sort_keys=True)


@mcp.resource("xdesign-doc-kit://rules", mime_type="text/markdown")
def rules_resource() -> str:
    """Human-readable rule explanation for the selected profile."""
    return str(_resource_contract()["rules"])


@mcp.resource("xdesign-doc-kit://catalog", mime_type="application/json")
def catalog_resource() -> str:
    """Catalog entries and source register identical to get_contract."""
    return json.dumps(_resource_contract()["catalog"], ensure_ascii=False, sort_keys=True)


@mcp.resource("xdesign-doc-kit://template/{document_class}", mime_type="text/markdown")
def template_resource(document_class: str) -> str:
    """Generic default Markdown template for one document class."""
    contract = _resource_contract()
    if document_class not in contract["profile"]["document_classes"]:
        raise ResourceNotFoundError(f"Unknown document class: {document_class}")
    return str(contract["templates"][document_class])


@mcp.resource("xdesign-doc-kit://template/{document_class}/{template_id}", mime_type="text/markdown")
def selected_template_resource(document_class: str, template_id: str) -> str:
    """Exact English-default Markdown template for one selected catalog entry."""
    contract = _resource_contract()
    entries = {entry["template_id"]: entry for entry in contract["catalog"]["entries"]}
    entry = entries.get(template_id)
    if entry is None or entry["document_class"] != document_class:
        raise ResourceNotFoundError(f"Unknown template selection: {document_class}/{template_id}")
    return str(contract["templates"][template_id])


@mcp.resource("xdesign-doc-kit://template/{document_class}/{template_id}/{language}", mime_type="text/markdown")
def language_template_resource(document_class: str, template_id: str, language: str) -> str:
    """Exact template bytes for an explicitly selected language."""
    contract = _resource_contract()
    if contract["profile"]["schema_version"] not in ("1.3", "2.0"):
        raise _resource_failure(core.DocumentKitError("invalid-request", "Language-addressed resources require schema 1.3 or 2.0"))
    entries = {entry["template_id"]: entry for entry in contract["catalog"]["entries"]}
    entry = entries.get(template_id)
    if entry is None or entry["document_class"] != document_class:
        raise ResourceNotFoundError(f"Unknown template selection: {document_class}/{template_id}")
    try:
        return _declared_resource_text(contract, template_id, language, "template")
    except core.DocumentKitError as error:
        raise _resource_failure(error) from error


@mcp.resource("xdesign-doc-kit://entry/{template_id}/{language}/{resource_kind}", mime_type="text/markdown")
def entry_resource(template_id: str, language: str, resource_kind: str) -> str:
    """Exact bytes for a declared template, guide, example, or fixture variant."""
    contract = _resource_contract()
    if contract["profile"]["schema_version"] not in ("1.3", "2.0"):
        raise _resource_failure(core.DocumentKitError("invalid-request", "Language-addressed resources require schema 1.3 or 2.0"))
    try:
        return _declared_resource_text(contract, template_id, language, resource_kind)
    except core.DocumentKitError as error:
        if error.code == "resource-not-found":
            raise ResourceNotFoundError(error.message) from error
        raise _resource_failure(error) from error


def main(argv: list[str] | None = None) -> int:
    """Run the server using only launch-selected project and contract paths."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project-root", required=True, help="Selected project root")
    parser.add_argument("--profile", required=True, help="Pinned profile directory or profile.json")
    arguments = parser.parse_args(argv)
    try:
        project_root = core._root(arguments.project_root, "Project root")
        profile_path = Path(arguments.profile).expanduser().absolute()
    except (OSError, core.DocumentKitError) as error:
        parser.error(f"selected project or profile is unavailable: {error}")
    if profile_path.is_file() and profile_path.name != "profile.json":
        parser.error("--profile must name a profile directory or profile.json")
    profile_root = profile_path.parent if profile_path.is_file() else profile_path
    if not project_root.is_dir() or not profile_root.is_dir():
        parser.error("project root and profile directory must exist")
    try:
        contract = core.get_contract(profile_root)
    except core.DocumentKitError as error:
        parser.error(f"{error.code}: {error.message}")
    global _binding
    _binding = _Binding(project_root, profile_root, contract["contract_sha256"], contract["profile"]["schema_version"])
    mcp.run(transport="stdio")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
