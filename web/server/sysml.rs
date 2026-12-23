//! Read-only SysML v2 workspace inspector for the Wish SysML Board.
//!
//! Scans `mbse/model/*.sysml` and `mbse/wishes/*.sysml` under the selected
//! project root without invoking external binaries or mutating files.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path};

const MAX_SYSML_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
struct CodeBindingInfo {
    repo: String,
    path: String,
    symbols: String,
    status: String,
    commit: String,
}

#[derive(Clone, Debug)]
struct TestBindingInfo {
    repo: String,
    path: String,
    selector: String,
    level: String,
    command: String,
}

#[derive(Clone, Debug)]
struct DocSectionInfo {
    document: String,
    section: String,
}

/// Mask SysML comments (`/* ... */`, `// ...`) and double-quoted string literals
/// with ASCII spaces while preserving exact byte offsets and newlines.
fn mask_sysml(source: &str) -> Vec<u8> {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            out[i] = b' ';
            out[i + 1] = b' ';
            i += 2;
            while i < n {
                if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    i += 2;
                    break;
                }
                if bytes[i] != b'\n' {
                    out[i] = b' ';
                }
                i += 1;
            }
        } else if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            while i < n && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
        } else if bytes[i] == b'"' {
            out[i] = b' ';
            i += 1;
            while i < n {
                let c = bytes[i];
                if c == b'\\' && i + 1 < n {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    i += 2;
                    continue;
                }
                if c != b'\n' {
                    out[i] = b' ';
                }
                i += 1;
                if c == b'"' {
                    break;
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

fn find_matching_brace(masked: &[u8], open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, &b) in masked.iter().enumerate().skip(open_idx) {
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn line_number(source: &str, byte_offset: usize) -> usize {
    source[..byte_offset.min(source.len())]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1
}

fn parse_string_attrs(body: &str) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    let bytes = body.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        // Skip comments
        if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &body[start..i];
            let mut j = i;
            while j < n && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < n && bytes[j] == b'=' {
                j += 1;
                while j < n && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < n && bytes[j] == b'"' {
                    j += 1;
                    let mut val = String::new();
                    while j < n {
                        let c = bytes[j];
                        if c == b'\\' && j + 1 < n {
                            val.push(bytes[j + 1] as char);
                            j += 2;
                            continue;
                        }
                        if c == b'"' {
                            j += 1;
                            break;
                        }
                        val.push(c as char);
                        j += 1;
                    }
                    attrs.insert(ident.to_string(), val);
                    i = j;
                    continue;
                }
            }
            continue;
        }
        i += 1;
    }
    attrs
}

fn extract_first_doc(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if &bytes[i..i + 3] == b"doc"
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            && bytes[i + 3].is_ascii_whitespace()
        {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j] == b'/' && bytes[j + 1] == b'*' {
                let start = j + 2;
                let mut k = start;
                while k + 1 < bytes.len() && !(bytes[k] == b'*' && bytes[k + 1] == b'/') {
                    k += 1;
                }
                let raw = &body[start..k.min(body.len())];
                return raw
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
            }
        }
        i += 1;
    }
    String::new()
}

fn extract_doc_section(body: &str) -> Option<DocSectionInfo> {
    let masked = mask_sysml(body);
    let masked_str = std::str::from_utf8(&masked).ok()?;
    let idx = masked_str.find("DocSection")?;
    let at_pos = masked_str[..idx].rfind('@')?;
    if !masked_str[at_pos + 1..idx]
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
    {
        return None;
    }
    let open = masked_str[idx..].find('{')? + idx;
    let close = find_matching_brace(&masked, open)?;
    let attrs = parse_string_attrs(&body[open + 1..close]);
    let document = attrs.get("document")?.clone();
    let section = attrs.get("section")?.clone();
    Some(DocSectionInfo { document, section })
}

fn extract_annotations_in_body(body: &str, name: &str) -> Vec<BTreeMap<String, String>> {
    let masked = mask_sysml(body);
    let masked_str = match std::str::from_utf8(&masked) {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    let mut out = vec![];
    let mut cursor = 0;
    while let Some(rel) = masked_str[cursor..].find(name) {
        let idx = cursor + rel;
        cursor = idx + name.len();
        let Some(at_pos) = masked_str[..idx].rfind('@') else {
            continue;
        };
        if !masked_str[at_pos + 1..idx]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
        {
            continue;
        }
        let Some(open_rel) = masked_str[cursor..].find('{') else {
            continue;
        };
        if !masked_str[cursor..cursor + open_rel]
            .chars()
            .all(|c| c.is_ascii_whitespace())
        {
            continue;
        }
        let open = cursor + open_rel;
        if let Some(close) = find_matching_brace(&masked, open) {
            out.push(parse_string_attrs(&body[open + 1..close]));
            cursor = close + 1;
        }
    }
    out
}

fn is_word_boundary(bytes: &[u8], start: usize, end: usize) -> bool {
    let left_ok =
        start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
    let right_ok =
        end >= bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
    left_ok && right_ok
}

fn next_ident(bytes: &[u8], mut pos: usize) -> Option<(String, usize)> {
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() {
        return None;
    }
    if bytes[pos] == b'\'' {
        pos += 1;
        let start = pos;
        while pos < bytes.len() && bytes[pos] != b'\'' {
            pos += 1;
        }
        let s = String::from_utf8_lossy(&bytes[start..pos]).to_string();
        return Some((s, (pos + 1).min(bytes.len())));
    }
    if !(bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_') {
        return None;
    }
    let start = pos;
    while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
        pos += 1;
    }
    Some((
        String::from_utf8_lossy(&bytes[start..pos]).to_string(),
        pos,
    ))
}

fn next_qualified_ident(bytes: &[u8], mut pos: usize) -> Option<(String, usize)> {
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let start = pos;
    while pos < bytes.len()
        && (bytes[pos].is_ascii_alphanumeric()
            || matches!(bytes[pos], b'_' | b':' | b'.' | b'\''))
    {
        pos += 1;
    }
    if pos == start {
        return None;
    }
    let raw = String::from_utf8_lossy(&bytes[start..pos])
        .replace('\'', "");
    Some((raw, pos))
}

fn leaf_name(qualified: &str) -> String {
    qualified
        .rsplit("::")
        .next()
        .unwrap_or(qualified)
        .rsplit('.')
        .next()
        .unwrap_or(qualified)
        .trim()
        .to_string()
}

fn list_sysml_files(dir: &Path, project_root: &Path) -> Vec<(String, String)> {
    let mut entries = vec![];
    let Ok(read_dir) = fs::read_dir(dir) else {
        return entries;
    };
    let mut paths: Vec<_> = read_dir
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("sysml"))
        .collect();
    paths.sort();
    for path in paths {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_SYSML_BYTES {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(project_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        entries.push((rel, content));
    }
    entries
}

fn first_package_name(source: &str) -> String {
    let masked = mask_sysml(source);
    let bytes = masked.as_slice();
    let mut i = 0;
    while i + 7 < bytes.len() {
        if &bytes[i..i + 7] == b"package" && is_word_boundary(bytes, i, i + 7) {
            if let Some((name, _)) = next_ident(bytes, i + 7) {
                return name;
            }
        }
        i += 1;
    }
    String::new()
}

/// Safely read a project-relative `.sysml` file under `mbse/` for the source viewer.
pub fn read_mbse_file(project_root: &Path, rel_path: &str) -> Result<Value, (u16, &'static str, String)> {
    if rel_path.is_empty() || rel_path.contains('\\') || !rel_path.ends_with(".sysml") {
        return Err((400, "invalid_request", "path must be a relative .sysml file under mbse/".into()));
    }
    let rel = Path::new(rel_path);
    let mut comps = rel.components();
    match comps.next() {
        Some(Component::Normal(first)) if first == "mbse" => {}
        _ => return Err((400, "invalid_request", "path must stay inside mbse/".into())),
    }
    if comps.any(|c| !matches!(c, Component::Normal(_))) {
        return Err((400, "invalid_request", "path must not contain traversal segments".into()));
    }
    let full = project_root.join(rel);
    let canonical_root = fs::canonicalize(project_root)
        .map_err(|e| (500, "io_error", format!("cannot resolve project root: {e}")))?;
    let canonical_file = fs::canonicalize(&full)
        .map_err(|_| (404, "not_found", format!("SysML file not found: {rel_path}")))?;
    if !canonical_file.starts_with(&canonical_root) {
        return Err((400, "invalid_request", "path escapes project root".into()));
    }
    let meta = fs::metadata(&canonical_file)
        .map_err(|_| (404, "not_found", format!("SysML file not found: {rel_path}")))?;
    if !meta.is_file() || meta.len() > MAX_SYSML_BYTES {
        return Err((400, "invalid_request", "file is not a readable SysML source".into()));
    }
    let content = fs::read_to_string(&canonical_file)
        .map_err(|e| (500, "io_error", format!("failed reading SysML file: {e}")))?;
    let lines = content.lines().count();
    Ok(json!({
        "path": rel_path,
        "package": first_package_name(&content),
        "lines": lines,
        "bytes": meta.len(),
        "content": content,
    }))
}

/// Build the complete read-only SysML model + wish trace summary for `GET /api/sysml`.
pub fn inspect_project(project_root: &Path) -> Value {
    let model_files = list_sysml_files(&project_root.join("mbse/model"), project_root);
    let wish_files = list_sysml_files(&project_root.join("mbse/wishes"), project_root);

    let mut model_file_meta = Vec::new();
    let mut delivery_targets = Vec::new();
    let mut requirements: Vec<Value> = Vec::new();
    let mut req_index: BTreeMap<String, usize> = BTreeMap::new();
    let mut components = Vec::new();
    let mut verifications = Vec::new();

    let mut satisfy_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut verify_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut derived_by_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut code_bindings_total = 0usize;
    let mut test_bindings_total = 0usize;

    // 1. Parse mbse/model/*.sysml
    for (rel, source) in &model_files {
        let pkg = first_package_name(source);
        model_file_meta.push(json!({
            "path": rel,
            "package": pkg,
            "lines": source.lines().count(),
            "bytes": source.len(),
        }));

        let masked = mask_sysml(source);
        let bytes = masked.as_slice();
        let n = bytes.len();

        // Extract `item <name> : DeliveryTarget { ... }`
        let mut i = 0;
        while i + 4 < n {
            if &bytes[i..i + 4] == b"item" && is_word_boundary(bytes, i, i + 4) {
                if let Some((sym, after_name)) = next_ident(bytes, i + 4) {
                    if sym != "def" {
                        if let Some(open_rel) = bytes[after_name..].iter().position(|&b| b == b'{' || b == b';') {
                            let open = after_name + open_rel;
                            let header = &source[after_name..open];
                            if bytes[open] == b'{' && header.contains("DeliveryTarget") {
                                if let Some(close) = find_matching_brace(bytes, open) {
                                    let body = &source[open + 1..close];
                                    let attrs = parse_string_attrs(body);
                                    let approved = body.contains("humanApproved = true");
                                    delivery_targets.push(json!({
                                        "symbol": sym,
                                        "target_id": attrs.get("targetId").cloned().unwrap_or_else(|| sym.clone()),
                                        "summary": attrs.get("targetSummary").cloned().unwrap_or_default(),
                                        "metric": attrs.get("metric").cloned().unwrap_or_default(),
                                        "threshold": attrs.get("threshold").cloned().unwrap_or_default(),
                                        "observability_method": attrs.get("observabilityMethod").cloned().unwrap_or_default(),
                                        "correctness_guard": attrs.get("correctnessGuard").cloned().unwrap_or_default(),
                                        "rationale": attrs.get("rationale").cloned().unwrap_or_default(),
                                        "human_approved": approved,
                                        "file": rel,
                                        "line": line_number(source, i),
                                    }));
                                    i = close + 1;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            i += 1;
        }

        // Extract `requirement <name> ... { ... }` (skip `requirement def` and `verify requirement`)
        i = 0;
        while i + 11 < n {
            if &bytes[i..i + 11] == b"requirement" && is_word_boundary(bytes, i, i + 11) {
                let prefix_trim = std::str::from_utf8(&bytes[..i]).unwrap_or("").trim_end();
                let is_verify_req = prefix_trim.ends_with("verify")
                    && prefix_trim
                        .as_bytes()
                        .len()
                        .checked_sub(7)
                        .map(|p| !(prefix_trim.as_bytes()[p].is_ascii_alphanumeric() || prefix_trim.as_bytes()[p] == b'_'))
                        .unwrap_or(true);
                if !is_verify_req {
                    if let Some((name, after_name)) = next_ident(bytes, i + 11) {
                        if name != "def" {
                            if let Some(term_rel) = bytes[after_name..].iter().position(|&b| b == b'{' || b == b';') {
                                let open = after_name + term_rel;
                                let (body, next_i) = if bytes[open] == b'{' {
                                    if let Some(close) = find_matching_brace(bytes, open) {
                                        (&source[open + 1..close], close + 1)
                                    } else {
                                        ("", open + 1)
                                    }
                                } else {
                                    ("", open + 1)
                                };
                                let attrs = parse_string_attrs(body);
                                let doc_sec = extract_doc_section(body).map(|d| json!({"document": d.document, "section": d.section}));
                                let doc_text = extract_first_doc(body);
                                if !req_index.contains_key(&name) {
                                    let idx = requirements.len();
                                    req_index.insert(name.clone(), idx);
                                    requirements.push(json!({
                                        "name": name,
                                        "file": rel,
                                        "line": line_number(source, i),
                                        "doc": doc_text,
                                        "rationale": attrs.get("rationale").cloned().unwrap_or_default(),
                                        "acceptance_criterion": attrs.get("acceptanceCriterion").cloned().unwrap_or_default(),
                                        "doc_section": doc_sec,
                                        "satisfied_by": [],
                                        "verified_by": [],
                                        "derived_by_wishes": [],
                                    }));
                                }
                                i = next_i;
                                continue;
                            }
                        }
                    }
                }
            }
            i += 1;
        }

        // Extract `satisfy <req> by <satisfier>;`
        i = 0;
        while i + 7 < n {
            if &bytes[i..i + 7] == b"satisfy" && is_word_boundary(bytes, i, i + 7) {
                if let Some((target, after_target)) = next_qualified_ident(bytes, i + 7) {
                    if let Some((kw, after_kw)) = next_ident(bytes, after_target) {
                        if kw == "by" {
                            if let Some(semi_rel) = bytes[after_kw..].iter().position(|&b| b == b';') {
                                let satisfier = source[after_kw..after_kw + semi_rel].trim().to_string();
                                let req_leaf = leaf_name(&target);
                                let entry = satisfy_map.entry(req_leaf).or_default();
                                if !entry.contains(&satisfier) {
                                    entry.push(satisfier);
                                }
                                i = after_kw + semi_rel + 1;
                                continue;
                            }
                        }
                    }
                }
            }
            i += 1;
        }

        // Extract `part def`, `interface def`, `port def` components
        for &(kw, kind) in &[("part", "part"), ("interface", "interface"), ("port", "port")] {
            let kbytes = kw.as_bytes();
            let mut pos = 0;
            while pos + kbytes.len() < n {
                if &bytes[pos..pos + kbytes.len()] == kbytes && is_word_boundary(bytes, pos, pos + kbytes.len()) {
                    if let Some((maybe_def, after_def)) = next_ident(bytes, pos + kbytes.len()) {
                        if maybe_def == "def" {
                            if let Some((name, after_name)) = next_ident(bytes, after_def) {
                                if let Some(open_rel) = bytes[after_name..].iter().position(|&b| b == b'{' || b == b';') {
                                    let open = after_name + open_rel;
                                    let (body, next_pos) = if bytes[open] == b'{' {
                                        if let Some(close) = find_matching_brace(bytes, open) {
                                            (&source[open + 1..close], close + 1)
                                        } else {
                                            ("", open + 1)
                                        }
                                    } else {
                                        ("", open + 1)
                                    };
                                    let cbs: Vec<CodeBindingInfo> = extract_annotations_in_body(body, "CodeBinding")
                                        .into_iter()
                                        .map(|a| CodeBindingInfo {
                                            repo: a.get("repo").cloned().unwrap_or_default(),
                                            path: a.get("path").cloned().unwrap_or_default(),
                                            symbols: a.get("symbols").cloned().unwrap_or_default(),
                                            status: a.get("status").cloned().unwrap_or_default(),
                                            commit: a.get("commit").cloned().unwrap_or_default(),
                                        })
                                        .collect();
                                    code_bindings_total += cbs.len();
                                    let doc_sec = extract_doc_section(body).map(|d| json!({"document": d.document, "section": d.section}));
                                    components.push(json!({
                                        "name": name,
                                        "qualified_name": if pkg.is_empty() { name.clone() } else { format!("{pkg}::{name}") },
                                        "kind": kind,
                                        "package": pkg,
                                        "file": rel,
                                        "line": line_number(source, pos),
                                        "doc": extract_first_doc(body),
                                        "doc_section": doc_sec,
                                        "code_bindings": cbs.iter().map(|b| json!({
                                            "repo": b.repo,
                                            "path": b.path,
                                            "symbols": b.symbols,
                                            "status": b.status,
                                            "commit": b.commit,
                                        })).collect::<Vec<_>>(),
                                    }));
                                    pos = next_pos;
                                    continue;
                                }
                            }
                        }
                    }
                }
                pos += 1;
            }
        }

        // Extract `verification def <Name> { ... verify requirement ... :> <Req>; }`
        i = 0;
        while i + 12 < n {
            if &bytes[i..i + 12] == b"verification" && is_word_boundary(bytes, i, i + 12) {
                if let Some((maybe_def, after_def)) = next_ident(bytes, i + 12) {
                    if maybe_def == "def" {
                        if let Some((name, after_name)) = next_ident(bytes, after_def) {
                            if let Some(open_rel) = bytes[after_name..].iter().position(|&b| b == b'{') {
                                let open = after_name + open_rel;
                                if let Some(close) = find_matching_brace(bytes, open) {
                                    let body = &source[open + 1..close];
                                    let body_masked = mask_sysml(body);
                                    let bbytes = body_masked.as_slice();
                                    let mut verified = Vec::new();
                                    let mut j = 0;
                                    while j + 6 < bbytes.len() {
                                        if &bbytes[j..j + 6] == b"verify" && is_word_boundary(bbytes, j, j + 6) {
                                            if let Some((kw2, after_kw2)) = next_ident(bbytes, j + 6) {
                                                if kw2 == "requirement" {
                                                    if let Some((_, after_alias)) = next_ident(bbytes, after_kw2) {
                                                        if let Some(sp_rel) = bbytes[after_alias..].windows(2).position(|w| w == b":>") {
                                                            if let Some((target, after_t)) = next_qualified_ident(bbytes, after_alias + sp_rel + 2) {
                                                                let req_leaf = leaf_name(&target);
                                                                if !verified.contains(&req_leaf) {
                                                                    verified.push(req_leaf.clone());
                                                                }
                                                                let qv = if pkg.is_empty() { name.clone() } else { format!("{pkg}::{name}") };
                                                                let entry = verify_map.entry(req_leaf).or_default();
                                                                if !entry.contains(&qv) {
                                                                    entry.push(qv);
                                                                }
                                                                j = after_t;
                                                                continue;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        j += 1;
                                    }
                                    let tbs: Vec<TestBindingInfo> = extract_annotations_in_body(body, "TestBinding")
                                        .into_iter()
                                        .map(|a| TestBindingInfo {
                                            repo: a.get("repo").cloned().unwrap_or_default(),
                                            path: a.get("path").cloned().unwrap_or_default(),
                                            selector: a.get("selector").cloned().unwrap_or_default(),
                                            level: a.get("level").cloned().unwrap_or_default(),
                                            command: a.get("command").cloned().unwrap_or_default(),
                                        })
                                        .collect();
                                    test_bindings_total += tbs.len();
                                    let doc_sec = extract_doc_section(body).map(|d| json!({"document": d.document, "section": d.section}));
                                    verifications.push(json!({
                                        "name": name,
                                        "qualified_name": if pkg.is_empty() { name.clone() } else { format!("{pkg}::{name}") },
                                        "file": rel,
                                        "line": line_number(source, i),
                                        "doc": extract_first_doc(body),
                                        "doc_section": doc_sec,
                                        "verifies": verified,
                                        "test_bindings": tbs.iter().map(|b| json!({
                                            "repo": b.repo,
                                            "path": b.path,
                                            "selector": b.selector,
                                            "level": b.level,
                                            "command": b.command,
                                        })).collect::<Vec<_>>(),
                                    }));
                                    i = close + 1;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            i += 1;
        }
    }

    // 2. Parse mbse/wishes/*.sysml
    let mut wishes = Vec::new();
    for (rel, source) in &wish_files {
        let stem = Path::new(rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let pkg = first_package_name(source);
        let masked = mask_sysml(source);
        let bytes = masked.as_slice();
        let mut derives = Vec::new();
        let mut seen = BTreeSet::new();
        let mut i = 0;
        while i + 10 < bytes.len() {
            if &bytes[i..i + 10] == b"dependency" && is_word_boundary(bytes, i, i + 10) {
                if let Some(semi_rel) = bytes[i..].iter().position(|&b| b == b';') {
                    let stmt = &source[i..i + semi_rel];
                    if let Some(to_idx) = stmt.rfind(" to ") {
                        let target = stmt[to_idx + 4..].trim();
                        let leaf = leaf_name(target);
                        if !leaf.is_empty() && seen.insert(leaf.clone()) {
                            derives.push(leaf.clone());
                            let entry = derived_by_map.entry(leaf).or_default();
                            if !entry.contains(&stem) {
                                entry.push(stem.clone());
                            }
                        }
                    }
                    i += semi_rel + 1;
                    continue;
                }
            }
            i += 1;
        }
        wishes.push(json!({
            "wish_id": stem,
            "package": pkg,
            "file": rel,
            "doc": extract_first_doc(source),
            "derives": derives,
            "lines": source.lines().count(),
        }));
    }

    // 3. Attach satisfy / verify / wish back-references to requirements
    let mut satisfied_count = 0usize;
    let mut verified_count = 0usize;
    for req in &mut requirements {
        let name = req["name"].as_str().unwrap_or("").to_string();
        let sats = satisfy_map.get(&name).cloned().unwrap_or_default();
        let vers = verify_map.get(&name).cloned().unwrap_or_default();
        let wlist = derived_by_map.get(&name).cloned().unwrap_or_default();
        if !sats.is_empty() {
            satisfied_count += 1;
        }
        if !vers.is_empty() {
            verified_count += 1;
        }
        req["satisfied_by"] = json!(sats);
        req["verified_by"] = json!(vers);
        req["derived_by_wishes"] = json!(wlist);
    }

    json!({
        "summary": {
            "model_files": model_file_meta.len(),
            "wish_files": wishes.len(),
            "delivery_targets": delivery_targets.len(),
            "requirements": requirements.len(),
            "satisfied_requirements": satisfied_count,
            "verified_requirements": verified_count,
            "components": components.len(),
            "verifications": verifications.len(),
            "code_bindings": code_bindings_total,
            "test_bindings": test_bindings_total,
        },
        "model_files": model_file_meta,
        "delivery_targets": delivery_targets,
        "requirements": requirements,
        "components": components,
        "verifications": verifications,
        "wishes": wishes,
    })
}
