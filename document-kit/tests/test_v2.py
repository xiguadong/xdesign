"""Schema 2.0 reader-first contract, readability checks, CLI parity, and v1.x compatibility tests."""

from __future__ import annotations

import copy
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

KIT = Path(__file__).resolve().parents[1]
REPO = KIT.parent
CACHE = Path(os.environ.get("XDESIGN_DOC_KIT_TEST_CACHE", str(REPO / "cache/document-kit-v2-tests")))
ZERO = "0" * 64

if str(KIT) not in sys.path:
    sys.path.insert(0, str(KIT))

from xdesign_doc_kit import (  # noqa: E402
    DocumentKitError,
    attach_figure,
    check_documents,
    create_document,
    get_contract,
    plan_document,
    update_section,
)
from xdesign_doc_kit.v2 import (  # noqa: E402
    list_indentation_findings,
    mermaid_findings,
    parse_frontmatter,
)


def _tempdir():
    CACHE.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=CACHE)


def _materialize(target: Path, fixture: dict, pack: Path = KIT) -> None:
    for item in fixture.get("models", []) + fixture.get("figures", []):
        dest = target / item["target"]
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes((pack / item["pack"]).read_bytes())


class SchemaV2ContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.contract = get_contract(KIT)
        cls.digest = cls.contract["contract_sha256"]
        cls.entries = {e["template_id"]: e for e in cls.contract["catalog"]["entries"]}

    def test_v2_inventory_digest_and_inverse_discovery(self):
        self.assertTrue(self.contract["ok"])
        self.assertEqual(self.contract["profile"]["schema_version"], "2.0")
        self.assertEqual(self.contract["version"], "2.0.0")
        self.assertEqual(self.contract["contract_digest_version"], "4")
        self.assertNotEqual(self.digest, ZERO)
        self.assertEqual(self.contract["language_policy"], {"supported_ids": ["en", "zh-CN"], "default": "en"})
        self.assertEqual(
            set(self.entries),
            {
                "system-requirements",
                "architecture-overview",
                "subsystem-pipeline",
                "module-design",
                "boundary-protocol",
                "verification-plan",
            },
        )
        self.assertEqual(len(self.contract["resource_index"]), 48)
        self.assertEqual(len(self.contract["shared_resource_index"]), 7)
        declared = {i["path"] for i in self.contract["resource_index"] + self.contract["shared_resource_index"]}
        metadata = {self.contract["profile"]["catalog"]["manifest"]}
        discovered = {
            p.relative_to(KIT).as_posix()
            for root in (KIT / "catalog", KIT / "templates")
            for p in root.rglob("*")
            if p.is_file()
        }
        self.assertEqual(discovered, declared | metadata)

        for entry in self.entries.values():
            for lang in ("en", "zh-CN"):
                variant = entry["variants"][lang]
                self.assertTrue(variant["anti_scope"])
                self.assertTrue(variant["design_questions"])
                self.assertTrue(variant["required_sections"])

    def test_v2_all_12_isolated_fixtures_match_examples_and_pass_checks(self):
        for tid, entry in self.entries.items():
            for lang in ("en", "zh-CN"):
                with self.subTest(template_id=tid, language=lang), _tempdir() as tmp:
                    target = Path(tmp)
                    fix_path = KIT / entry["variants"][lang]["resources"]["fixture"]
                    fixture = json.loads(fix_path.read_text(encoding="utf-8"))
                    _materialize(target, fixture)

                    plan = plan_document(
                        target,
                        fixture["document_class"],
                        fixture["name"],
                        profile_root=KIT,
                        template_id=tid,
                        language=lang,
                    )
                    self.assertTrue(plan["ok"])
                    self.assertEqual(plan["anti_scope"], entry["variants"][lang]["anti_scope"])
                    self.assertEqual(plan["design_questions"], entry["variants"][lang]["design_questions"])

                    created = create_document(
                        target,
                        fixture["document_class"],
                        fixture["name"],
                        fixture["metadata"],
                        fixture["sections"],
                        profile_root=KIT,
                        expected_contract_sha256=self.digest,
                        template_id=tid,
                        language=lang,
                    )
                    self.assertTrue(created["ok"])
                    self.assertEqual(created["language"], lang)
                    self.assertEqual(created["effective_identity"]["contract_digest_version"], "4")

                    # Byte-exact comparison against stored example after one-field sentinel substitution
                    stored = (KIT / fixture["expected_document"]).read_bytes()
                    self.assertEqual(stored.count(ZERO.encode("ascii")), 1)
                    expected = stored.replace(ZERO.encode("ascii"), self.digest.encode("ascii"), 1)
                    actual = (target / created["path"]).read_bytes()
                    self.assertEqual(actual, expected)

                    report = check_documents(target, profile_root=KIT)
                    self.assertTrue(report["ok"], report["diagnostics"])
                    self.assertIn(created["path"], report["design_review_checklist"])
                    self.assertEqual(
                        report["design_review_checklist"][created["path"]]["design_questions"],
                        entry["variants"][lang]["design_questions"],
                    )

    def test_v2_mixed_12_doc_project_and_safe_cross_directory_links(self):
        mixed = json.loads((KIT / "catalog/shared/mixed/fixture.json").read_text(encoding="utf-8"))
        with _tempdir() as tmp:
            target = Path(tmp)
            _materialize(target, mixed)
            created_paths = {}
            for doc in mixed["documents"]:
                res = create_document(
                    target,
                    doc["document_class"],
                    doc["name"],
                    doc["metadata"],
                    doc["sections"],
                    profile_root=KIT,
                    expected_contract_sha256=self.digest,
                    template_id=doc["template_id"],
                    language=doc["language"],
                )
                created_paths[(doc["template_id"], doc["language"])] = res

            # Update architecture-overview/en to add a real cross-directory link ../design/pulseir-opset.md#D01
            ov = created_paths[("architecture-overview", "en")]
            updated = update_section(
                target,
                "architecture",
                "pulsecore-overview",
                "reading",
                "- See [PulseIR Module Design](../design/pulseir-opset.md#D01) and [Verification Plan](../verification/pulsecore-verification.md#V01).",
                ov["sha256"],
                profile_root=KIT,
                expected_contract_sha256=self.digest,
                language="en",
            )
            self.assertTrue(updated["ok"])
            report = check_documents(target, profile_root=KIT)
            self.assertTrue(report["ok"], report["diagnostics"])
            self.assertEqual(len(report["checked_paths"]), 12)

            # Reject path escaping docs_root
            with self.assertRaises(DocumentKitError) as err:
                update_section(
                    target,
                    "architecture",
                    "pulsecore-overview",
                    "reading",
                    "- Bad [escape](../../../etc/passwd).",
                    updated["sha256"],
                    profile_root=KIT,
                    expected_contract_sha256=self.digest,
                )
            self.assertIn(err.exception.code, ("unsafe-path", "invalid-link"))

    def test_v2_attach_figure_supports_both_mermaid_and_svg_with_1_line_captions(self):
        entry = self.entries["system-requirements"]
        fixture = json.loads((KIT / entry["variants"]["zh-CN"]["resources"]["fixture"]).read_text(encoding="utf-8"))
        with _tempdir() as tmp:
            target = Path(tmp)
            _materialize(target, fixture)
            # Also copy an SVG asset under docs/requirements/assets/
            svg_dst = target / "docs/requirements/assets/scope-map.svg"
            svg_dst.parent.mkdir(parents=True, exist_ok=True)
            svg_dst.write_bytes((KIT / "catalog/shared/mixed/assets/module-layering.svg").read_bytes())

            created = create_document(
                target,
                "requirements",
                fixture["name"],
                fixture["metadata"],
                fixture["sections"],
                profile_root=KIT,
                template_id="system-requirements",
                language="zh-CN",
            )

            # 1. Attach inline Mermaid diagram
            after_mermaid = attach_figure(
                target,
                "requirements",
                fixture["name"],
                "scope",
                {
                    "title": "输入与非目标边界",
                    "caption": "模型直接进入后端编译与运行，明确排除前端量化与静默回退。",
                    "mermaid": "flowchart LR\n    A[Pre-Quantized Model] --> B[PulseCore Backend]\n    B --> C[Output Tensors]",
                    "model_view": "PulseCoreModel::PulseCoreSystem",
                    "status": "designed-only",
                    "limits": "仅展示需求边界，不含内部模块细节。",
                },
                created["sha256"],
                profile_root=KIT,
                language="zh-CN",
            )
            self.assertTrue(after_mermaid["ok"])
            self.assertEqual(after_mermaid["figure_number"], "R101-1")

            # 2. Attach canonical SVG diagram
            after_svg = attach_figure(
                target,
                "requirements",
                fixture["name"],
                "scope",
                {
                    "title": "模块隔离视图",
                    "caption": "物理目录边界确保公共接口与底层插件互不污染。",
                    "asset": "assets/scope-map.svg",
                    "model_view": "PulseCoreModel::PulseIRCore",
                    "status": "renderable-now; designed-only",
                    "limits": "示意图仅表达依赖方向。",
                },
                after_mermaid["sha256"],
                profile_root=KIT,
                language="zh-CN",
            )
            self.assertTrue(after_svg["ok"])
            self.assertEqual(after_svg["figure_number"], "R101-2")

            page_text = (target / created["path"]).read_text(encoding="utf-8")
            fm, body, _ = parse_frontmatter(page_text)
            self.assertEqual([d["id"] for d in fm["diagrams"]], ["R101-1", "R101-2"])
            self.assertEqual([d["kind"] for d in fm["diagrams"]], ["mermaid", "svg"])
            self.assertIn("> **图 R101-1 — 输入与非目标边界：** 模型直接进入后端编译与运行", body)
            self.assertIn("> **图 R101-2 — 模块隔离视图：** 物理目录边界确保公共接口与底层插件互不污染。", body)
            self.assertNotIn("**问题:**", body)
            self.assertNotIn("**Question:**", body)

            report = check_documents(target, profile_root=KIT)
            self.assertTrue(report["ok"], report["diagnostics"])

    def test_v2_readability_and_diagram_hygiene_checks_catch_all_antipatterns(self):
        entry = self.entries["system-requirements"]
        fixture = json.loads((KIT / entry["variants"]["en"]["resources"]["fixture"]).read_text(encoding="utf-8"))

        # 1. Mermaid subgraph-to-subgraph edge (Mermaid v11 flip trap)
        bad_subgraph = copy.deepcopy(fixture)
        bad_subgraph["metadata"]["diagrams"] = [{
            "id": "R01-1", "kind": "mermaid", "model_view": "PulseCoreModel::PulseCoreSystem",
            "status": "designed-only", "limits": "Test diagram.",
        }]
        bad_subgraph["sections"]["scope"]["content"] += (
            "\n\n```mermaid\nflowchart TB\n    subgraph L1[Entries]\n        A[API]\n    end\n"
            "    subgraph L2[Core]\n        B[Compiler]\n    end\n    L1 --> L2\n```\n\n"
            "> **Figure R01-1 — Bad Subgraph Edge:** Connects subgraphs directly."
        )
        with _tempdir() as tmp:
            target = Path(tmp)
            _materialize(target, bad_subgraph)
            with self.assertRaises(DocumentKitError) as err:
                create_document(target, "requirements", "bad-sg", bad_subgraph["metadata"],
                                bad_subgraph["sections"], profile_root=KIT, template_id="system-requirements")
            self.assertEqual(err.exception.code, "mermaid-subgraph-edge")

        # 2. Mermaid node overload (> 20 nodes)
        many_nodes = "\n".join(f"    N{i}[Node {i}] --> N{i + 1}[Node {i + 1}]" for i in range(22))
        findings, _ = mermaid_findings(f"```mermaid\nflowchart LR\n{many_nodes}\n```".splitlines(), 1, "doc.md", max_nodes=20)
        self.assertEqual([f["code"] for f in findings], ["mermaid-node-overload"])

        # 3. 2-space nested list collapse vs 4-space nested list pass
        two_space = ["- Parent item", "  - Collapsed child item"]
        four_space = ["- Parent item", "    - Properly nested child item"]
        self.assertEqual([f["code"] for f in list_indentation_findings(two_space, 10, "doc.md")], ["markdown-two-space-nested-list"])
        self.assertEqual(list_indentation_findings(four_space, 10, "doc.md"), [])

        # 4. Legacy 6-field caption wall bloat rejected in v2 body
        bad_caption = copy.deepcopy(fixture)
        bad_caption["metadata"]["diagrams"] = [{
            "id": "R01-1", "kind": "mermaid", "model_view": "PulseCoreModel::PulseCoreSystem",
            "status": "designed-only", "limits": "Test diagram.",
        }]
        bad_caption["sections"]["scope"]["content"] += (
            "\n\n```mermaid\nflowchart LR\n    A[In] --> B[Out]\n```\n\n"
            "> **Figure R01-1 — Clean Title:** Concise summary.\n"
            "> **Question:** Legacy bloated field.\n"
            "> **Limits:** Should be in frontmatter."
        )
        with _tempdir() as tmp:
            target = Path(tmp)
            _materialize(target, bad_caption)
            with self.assertRaises(DocumentKitError) as err:
                create_document(target, "requirements", "bad-cap", bad_caption["metadata"],
                                bad_caption["sections"], profile_root=KIT, template_id="system-requirements")
            self.assertEqual(err.exception.code, "diagram-caption-bloat")

        # 5. Missing frontmatter diagram metadata for body diagram
        missing_meta = copy.deepcopy(fixture)
        missing_meta["sections"]["scope"]["content"] += (
            "\n\n```mermaid\nflowchart LR\n    A[In] --> B[Out]\n```\n\n"
            "> **Figure R01-1 — Missing Meta:** No frontmatter diagram entry."
        )
        with _tempdir() as tmp:
            target = Path(tmp)
            _materialize(target, missing_meta)
            with self.assertRaises(DocumentKitError) as err:
                create_document(target, "requirements", "missing-meta", missing_meta["metadata"],
                                missing_meta["sections"], profile_root=KIT, template_id="system-requirements")
            self.assertEqual(err.exception.code, "diagram-metadata-mismatch")

        # 6. Raw JSON decision blob in prose body rejected
        bad_json = copy.deepcopy(fixture)
        bad_json["sections"]["scope"]["content"] += '\n\n**Diagram decisions:** [{"concern":"c","applies":true}]'
        with _tempdir() as tmp:
            target = Path(tmp)
            _materialize(target, bad_json)
            with self.assertRaises(DocumentKitError) as err:
                create_document(target, "requirements", "bad-json", bad_json["metadata"],
                                bad_json["sections"], profile_root=KIT, template_id="system-requirements")
            self.assertEqual(err.exception.code, "raw-json-in-body")

        # 7. Legacy body form fields rejected on create
        bad_fields = copy.deepcopy(fixture)
        bad_fields["sections"]["scope"]["fields"] = {"system_boundary": "old form style"}
        with _tempdir() as tmp:
            target = Path(tmp)
            _materialize(target, bad_fields)
            with self.assertRaises(DocumentKitError) as err:
                create_document(target, "requirements", "bad-fields", bad_fields["metadata"],
                                bad_fields["sections"], profile_root=KIT, template_id="system-requirements")
            self.assertEqual(err.exception.code, "invalid-request")

    def test_v2_cli_parity_end_to_end(self):
        entry = self.entries["architecture-overview"]
        fixture = json.loads((KIT / entry["variants"]["zh-CN"]["resources"]["fixture"]).read_text(encoding="utf-8"))
        env = {**os.environ, "PYTHONPATH": str(KIT), "PYTHONDONTWRITEBYTECODE": "1", "TMPDIR": str(CACHE)}
        with _tempdir() as tmp:
            root = Path(tmp)
            target = root / "proj"
            target.mkdir()
            _materialize(target, fixture)
            payload = root / "create.json"
            payload.write_text(json.dumps({"metadata": fixture["metadata"], "sections": fixture["sections"]}, ensure_ascii=False), encoding="utf-8")

            cmd = [
                sys.executable, "-m", "xdesign_doc_kit", "create-document",
                "--profile-root", str(KIT), "--target-root", str(target),
                "--class", "architecture", "--name", fixture["name"],
                "--template-id", "architecture-overview", "--language", "zh-CN",
                "--expected-contract-sha256", self.digest, "--input", str(payload),
            ]
            proc = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            created = json.loads(proc.stdout)
            self.assertTrue(created["ok"])
            self.assertEqual(created["version"], "2.0.0")

            chk = subprocess.run(
                [sys.executable, "-m", "xdesign_doc_kit", "check-documents", "--profile-root", str(KIT), "--target-root", str(target)],
                env=env, capture_output=True, text=True, timeout=30,
            )
            self.assertEqual(chk.returncode, 0, chk.stdout + chk.stderr)
            report = json.loads(chk.stdout)
            self.assertTrue(report["ok"])
            self.assertIn(created["path"], report["design_review_checklist"])

    def test_v2_mixed_five_release_compatibility_v10_through_v20(self):
        """Projects combining v1.0, v1.1, v1.2, v1.3, and v2.0 pages validate and update cleanly."""
        with _tempdir() as tmp:
            target = Path(tmp)
            # Create v1.0, v1.1, v1.2 pages
            for idx, ver in enumerate(("1.0.0", "1.1.0", "1.2.0")):
                pack = KIT / "compatibility" / f"v{ver}"
                input_pack = KIT / "compatibility/v1.1.0" if ver == "1.0.0" else pack
                fix = json.loads((input_pack / "catalog/fixtures/generic-requirements.json").read_text(encoding="utf-8"))
                fix["name"] = f"legacy-{ver.replace('.', '-')}"
                for sidx, sec in enumerate(fix["sections"].values()):
                    sec["anchor"] = f"R{5000 + idx * 100 + sidx}"
                _materialize(target, fix, input_pack)
                c = get_contract(pack)
                if ver == "1.0.0":
                    create_document(target, "requirements", fix["name"], fix["metadata"], fix["sections"], pack, c["contract_sha256"])
                else:
                    create_document(target, "requirements", fix["name"], fix["metadata"], fix["sections"], pack, c["contract_sha256"], fix["template_id"])

            # Create v1.3 zh-CN page
            pack13 = KIT / "compatibility/v1.3.0"
            c13 = get_contract(pack13)
            fix13 = json.loads((pack13 / "catalog/entries/generic-requirements/zh-CN/fixture.json").read_text(encoding="utf-8"))
            fix13["name"] = "legacy-1-3-0"
            for sidx, sec in enumerate(fix13["sections"].values()):
                sec["anchor"] = f"R{5400 + sidx}"
            _materialize(target, fix13, pack13)
            created13 = create_document(
                target, "requirements", fix13["name"], fix13["metadata"], fix13["sections"],
                profile_root=pack13, expected_contract_sha256=c13["contract_sha256"],
                template_id="generic-requirements", language="zh-CN",
            )

            # Create v2.0 zh-CN page
            fix20 = json.loads((KIT / "catalog/entries/architecture-overview/zh-CN/fixture.json").read_text(encoding="utf-8"))
            _materialize(target, fix20, KIT)
            created20 = create_document(
                target, "architecture", fix20["name"], fix20["metadata"], fix20["sections"],
                profile_root=KIT, expected_contract_sha256=self.digest,
                template_id="architecture-overview", language="zh-CN",
            )

            # Whole-project check under v2.0.0 validates all 5 releases!
            report = check_documents(target, profile_root=KIT)
            self.assertTrue(report["ok"], report["diagnostics"])
            versions = {v["version"] for v in report["effective_identity_by_path"].values()}
            self.assertEqual(versions, {"1.0.0", "1.1.0", "1.2.0", "1.3.0", "2.0.0"})

            # Updating the retained v1.3.0 page via v2.0.0 preserves its v1.3.0 identity
            upd13 = update_section(
                target, "requirements", "legacy-1-3-0", "purpose",
                "保留 v1.3.0 身份的平滑章节更新。", created13["sha256"],
                profile_root=KIT, language="zh-CN",
            )
            self.assertEqual(upd13["effective_identity"]["version"], "1.3.0")
            self.assertIn(created20["path"], report["design_review_checklist"])


if __name__ == "__main__":
    unittest.main()
