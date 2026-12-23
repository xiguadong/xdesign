//! End-to-end integration tests for Ed25519 identity management, manual key
//! registration (`owner` / `member`), signed single-source writes (HTTP gateway
//! + direct local CLI), anti-replay, revocation, and offline audit verification.

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn xdesign_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xdesign"))
}

fn temp_dir(label: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("cache")
        .join("tests")
        .join(format!("auth-{label}-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&base).expect("create test temp dir");
    base
}

fn run_cli_with_env(
    cwd: &Path,
    identity_dir: &Path,
    targets_file: &Path,
    enforce_signatures: bool,
    args: &[&str],
) -> (i32, String, String) {
    let mut cmd = Command::new(xdesign_bin());
    cmd.args(args)
        .current_dir(cwd)
        .env("XDESIGN_IDENTITY_DIR", identity_dir)
        .env("XDESIGN_TARGETS_FILE", targets_file)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .env_remove("XDESIGN_IDENTITY_KEY");
    if enforce_signatures {
        cmd.env("XDESIGN_ENFORCE_SIGNATURES", "1");
    } else {
        cmd.env_remove("XDESIGN_ENFORCE_SIGNATURES");
    }
    let output = cmd.output().expect("spawn xdesign");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

fn run_cli(
    cwd: &Path,
    identity_dir: &Path,
    targets_file: &Path,
    args: &[&str],
) -> (i32, String, String) {
    run_cli_with_env(cwd, identity_dir, targets_file, true, args)
}

fn parse_json(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|e| panic!("expected JSON, got error {e}:\n{raw}"))
}

struct WebGuard {
    child: Child,
    url: String,
}

impl Drop for WebGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_web_with_opts(
    project_root: &Path,
    store_root: Option<&Path>,
    enforce_signatures: bool,
) -> WebGuard {
    let mut cmd = Command::new(xdesign_bin());
    cmd.args([
        "web",
        "--host",
        "127.0.0.1",
        "--port",
        "0",
        "--project-root",
        project_root.to_str().unwrap(),
    ]);
    if let Some(sr) = store_root {
        cmd.args(["--store-root", sr.to_str().unwrap()]);
    }
    cmd.env_remove("XDESIGN_STORE_ROOT");
    if enforce_signatures {
        cmd.env("XDESIGN_ENFORCE_SIGNATURES", "1");
    } else {
        cmd.env_remove("XDESIGN_ENFORCE_SIGNATURES");
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn xdesign web");
    let stdout = child.stdout.take().expect("capture stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read listening line");
    let url = line
        .trim()
        .strip_prefix("xdesign web listening on ")
        .unwrap_or_else(|| panic!("unexpected web startup line: {line}"))
        .to_owned();
    WebGuard { child, url }
}

fn spawn_web(project_root: &Path) -> WebGuard {
    spawn_web_with_opts(project_root, None, true)
}

fn raw_http_post(url: &str, path: &str, body: &[u8], sig_header: Option<&str>) -> (u16, Value) {
    let addr = url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(addr).expect("connect to web server");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(sig) = sig_header {
        req.push_str(&format!("x-xdesign-signature: {sig}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    stream.flush().unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = std::str::from_utf8(&raw[..sep]).unwrap();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let payload: Value = serde_json::from_slice(&raw[sep + 4..]).unwrap();
    (status, payload)
}

#[test]
fn identity_permissions_and_tamper_detection() {
    let root = temp_dir("identity-perms");
    let id_dir = root.join("alice-id");
    let targets = root.join("targets.json");

    let (code, stdout, stderr) = run_cli(
        &root,
        &id_dir,
        &targets,
        &["identity", "init", "--handle", "alice", "--name", "Alice Zhang"],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let out = parse_json(&stdout);
    assert_eq!(out["ok"], true);
    let key_id = out["data"]["identity"]["key_id"].as_str().unwrap().to_owned();
    let token = out["data"]["identity"]["token"].as_str().unwrap().to_owned();
    let reg_path = PathBuf::from(out["data"]["identity"]["registration_path"].as_str().unwrap());

    // Registration token verifies cleanly.
    let reg = xdesign::auth::identity::IdentityRegistration::from_token(&token)
        .expect("token should verify");
    assert_eq!(reg.handle, "alice");
    assert_eq!(reg.alg, xdesign::auth::ALG_ED25519_V1);

    // Tampering with handle breaks proof-of-possession self-signature.
    let mut tampered = reg.clone();
    tampered.handle = "mallory".into();
    assert!(tampered.verify().is_err(), "tampered handle must fail verification");

    // Registration file on disk is also readable and valid.
    assert!(xdesign::auth::identity::IdentityRegistration::load_from_file(&reg_path).is_ok());

    // Relaxing private key permissions on Unix causes identity load to fail.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let priv_path = id_dir.join(format!("{key_id}.key.json"));
        fs::set_permissions(&priv_path, fs::Permissions::from_mode(0o644)).unwrap();
        let (code, _, err) = run_cli(&root, &id_dir, &targets, &["identity", "show"]);
        assert_ne!(code, 0, "insecure private key permissions must be rejected");
        assert!(
            err.contains("identity_permission"),
            "expected identity_permission error, got: {err}"
        );
        // Restore secure permissions so cleanup/further checks work.
        fs::set_permissions(&priv_path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn end_to_end_single_source_signed_writes_roles_replay_revocation_and_audit() {
    let root = temp_dir("e2e");
    let project = root.join("hole_projects");
    fs::create_dir_all(project.join("mbse/wishes")).unwrap();

    // Separate user identity directories simulating 4 principals:
    // owner (Pengyan), member (Alice), unregistered (Carol), and agent bot.
    let owner_dir = root.join("id-owner");
    let alice_dir = root.join("id-alice");
    let carol_dir = root.join("id-carol");
    let agent_dir = root.join("id-agent");
    let targets = root.join("targets.json");

    // 1. Users generate local identities independently (offline).
    let (c, out_owner, e) = run_cli(
        &project,
        &owner_dir,
        &targets,
        &["identity", "init", "--handle", "pengyan", "--name", "Pengyan"],
    );
    assert_eq!(c, 0, "owner init failed: {e}");
    let owner_json = parse_json(&out_owner);
    let owner_key_id = owner_json["data"]["identity"]["key_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let owner_reg_path = owner_json["data"]["identity"]["registration_path"]
        .as_str()
        .unwrap()
        .to_owned();

    let (c, out_alice, e) = run_cli(
        &project,
        &alice_dir,
        &targets,
        &["identity", "init", "--handle", "alice", "--name", "Alice"],
    );
    assert_eq!(c, 0, "alice init failed: {e}");
    let alice_json = parse_json(&out_alice);
    let alice_key_id = alice_json["data"]["identity"]["key_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let alice_token = alice_json["data"]["identity"]["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let (c, out_carol, e) = run_cli(
        &project,
        &carol_dir,
        &targets,
        &["identity", "init", "--handle", "carol", "--name", "Carol"],
    );
    assert_eq!(c, 0, "carol init failed: {e}");
    let _carol_json = parse_json(&out_carol);

    let (c, out_agent, e) = run_cli(
        &project,
        &agent_dir,
        &targets,
        &[
            "identity",
            "init",
            "--handle",
            "ci-bot",
            "--name",
            "CI Agent",
            "--kind",
            "agent",
        ],
    );
    assert_eq!(c, 0, "agent init failed: {e}");
    let agent_json = parse_json(&out_agent);
    let agent_token = agent_json["data"]["identity"]["token"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Day-0 bootstrap on the authoritative project store.
    let (c, out_boot, e) = run_cli(
        &project,
        &owner_dir,
        &targets,
        &["project", "auth", "init", "--owner", &owner_reg_path],
    );
    assert_eq!(c, 0, "project auth init failed: {e}");
    let boot_json = parse_json(&out_boot);
    assert_eq!(boot_json["data"]["status"]["auth_mode"], "signed_required");
    let store_id = boot_json["data"]["status"]["store_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Second bootstrap must be rejected.
    let (c, _, _) = run_cli(
        &project,
        &owner_dir,
        &targets,
        &["project", "auth", "init", "--owner", &owner_reg_path],
    );
    assert_ne!(c, 0, "duplicate auth init must fail");

    // 3. Start the single-source `xdesign web` gateway.
    let server = spawn_web(&project);

    // 4. Read endpoints require NO signature.
    let status_val = xdesign::auth::client::get_json(&server.url, "/api/auth/status")
        .expect("unsigned GET /api/auth/status must succeed");
    assert_eq!(status_val["auth_mode"], "signed_required");
    assert_eq!(status_val["store_id"], store_id);
    assert_eq!(status_val["active_key_count"], 1);

    // 5. Unsigned POST write MUST be rejected with 401 auth_required.
    let unsigned_body = serde_json::to_vec(&json!({
        "wish_id": "wish-unsigned",
        "title": "Should fail",
        "flow_id": "wish-verify"
    }))
    .unwrap();
    let (http_status, err_body) = raw_http_post(&server.url, "/api/wishes", &unsigned_body, None);
    assert_eq!(http_status, 401);
    assert_eq!(err_body["error"]["code"], "auth_required");

    // 6. Owner manually registers Alice (member) and ci-bot (member, kind=agent) via remote gateway.
    let (c, out_add, e) = run_cli(
        &project,
        &owner_dir,
        &targets,
        &[
            "key",
            "add",
            "--token",
            &alice_token,
            "--role",
            "member",
            "--remote",
            &server.url,
        ],
    );
    assert_eq!(c, 0, "owner key add alice failed: {e}\n{out_add}");

    let (c, out_add_bot, e) = run_cli(
        &project,
        &owner_dir,
        &targets,
        &[
            "key",
            "add",
            "--token",
            &agent_token,
            "--role",
            "member",
            "--remote",
            &server.url,
        ],
    );
    assert_eq!(c, 0, "owner key add bot failed: {e}\n{out_add_bot}");

    // 7. Alice configures a named target and verifies `whoami`.
    let (c, _, e) = run_cli(
        &root,
        &alice_dir,
        &targets,
        &["target", "set", "hole", "--url", &server.url, "--default"],
    );
    assert_eq!(c, 0, "target set failed: {e}");
    let (c, who_out, e) = run_cli(
        &root,
        &alice_dir,
        &targets,
        &["whoami", "--target", "hole"],
    );
    assert_eq!(c, 0, "alice whoami failed: {e}\n{who_out}");
    let who_json = parse_json(&who_out);
    assert_eq!(who_json["data"]["verified"], true);
    assert_eq!(who_json["data"]["handle"], "alice");
    assert_eq!(who_json["data"]["role"], "member");

    // 8. Unregistered Carol cannot write or pass whoami.
    let (c, _, err_carol) = run_cli(
        &root,
        &carol_dir,
        &targets,
        &["whoami", "--remote", &server.url],
    );
    assert_ne!(c, 0, "unregistered Carol must be rejected");
    assert!(err_carol.contains("key_unregistered"), "got: {err_carol}");

    // 9. Member (Alice) cannot add or revoke keys (requires role=owner -> 403).
    let (c, _, err_role) = run_cli(
        &root,
        &alice_dir,
        &targets,
        &[
            "key",
            "revoke",
            &owner_key_id,
            "--remote",
            &server.url,
        ],
    );
    assert_ne!(c, 0, "member must not revoke keys");
    assert!(err_role.contains("insufficient_role"), "got: {err_role}");

    // 10. Owner cannot revoke the last active owner key.
    let (c, _, err_last) = run_cli(
        &root,
        &owner_dir,
        &targets,
        &[
            "key",
            "revoke",
            &owner_key_id,
            "--remote",
            &server.url,
        ],
    );
    assert_ne!(c, 0, "last active owner must be protected");
    assert!(err_last.contains("last_owner_protected"), "got: {err_last}");

    // 11. Registered member Alice creates a wish through the remote signed write gateway.
    let (c, init_out, e) = run_cli(
        &root,
        &alice_dir,
        &targets,
        &[
            "init",
            "wish-signed-01",
            "--flow",
            "wish-verify",
            "--title",
            "Signed wish test",
            "--target",
            "hole",
        ],
    );
    assert_eq!(c, 0, "alice remote init failed: {e}\n{init_out}");
    let init_json = parse_json(&init_out);
    assert_eq!(init_json["wish_id"], "wish-signed-01");
    assert_eq!(init_json["signed_by"]["handle"], "alice");
    assert!(init_json["audit_seq"].as_u64().unwrap() >= 4);

    // 12. Unsigned remote read (`xdesign next`) works even without any identity dir.
    let no_id_dir = root.join("nonexistent-id-dir");
    let (c, next_out, e) = run_cli(
        &root,
        &no_id_dir,
        &targets,
        &["next", "wish-signed-01", "--remote", &server.url],
    );
    assert_eq!(c, 0, "unsigned remote next must succeed: {e}\n{next_out}");
    let next_json = parse_json(&next_out);
    assert_eq!(next_json["work"]["stage_id"], "wish");

    // 13. Agent key attempting a `human` judgment is rejected with 403 human_authority_required.
    let judge_file = root.join("human-judge.json");
    fs::write(
        &judge_file,
        serde_json::to_vec_pretty(&json!({
            "description": "Attempted spoofed human judgment",
            "judgment": {
                "authority": "human",
                "identity": "spoofed-human",
                "outcome": "passed",
                "rationale": "Should be rejected when signed by an agent key"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let (c, out_spoof, err_spoof) = run_cli(
        &root,
        &agent_dir,
        &targets,
        &[
            "check",
            "wish-signed-01",
            "--result",
            judge_file.to_str().unwrap(),
            "--remote",
            &server.url,
        ],
    );
    assert_ne!(c, 0, "agent key must not submit human judgment");
    let combined = format!("{out_spoof}{err_spoof}");
    assert!(
        combined.contains("human_authority_required"),
        "expected human_authority_required, got: {combined}"
    );

    // 14. Tampered payload and replay detection via raw HTTP.
    let alice_priv = xdesign::auth::identity::load_private_identity(&alice_dir, None).unwrap();
    let check_body = serde_json::to_vec(&json!({
        "description": "Alice human approval of wish stage",
        "judgment": {
            "authority": "human",
            "identity": "alice",
            "outcome": "passed",
            "rationale": "Wish is clear and ready for verification"
        }
    }))
    .unwrap();
    let env = xdesign::auth::envelope::sign_envelope(
        &alice_priv,
        &store_id,
        "wish.check",
        "wish-signed-01",
        None,
        &check_body,
    )
    .unwrap();
    let sig_hdr = env.to_header_value().unwrap();

    // Tamper 1 byte in body -> 401 invalid_signature.
    let mut tampered_body = check_body.clone();
    tampered_body.push(b' ');
    let (st, resp) = raw_http_post(
        &server.url,
        "/api/wishes/wish-signed-01/check",
        &tampered_body,
        Some(&sig_hdr),
    );
    assert_eq!(st, 401);
    assert_eq!(resp["error"]["code"], "invalid_signature");

    // Genuine signed request succeeds.
    let (st, resp) = raw_http_post(
        &server.url,
        "/api/wishes/wish-signed-01/check",
        &check_body,
        Some(&sig_hdr),
    );
    assert_eq!(st, 200, "valid signed check failed: {resp}");
    assert_eq!(resp["data"]["signed_by"]["handle"], "alice");

    // Exact replay of the same signed request -> 409 replay_detected.
    let (st, resp) = raw_http_post(
        &server.url,
        "/api/wishes/wish-signed-01/check",
        &check_body,
        Some(&sig_hdr),
    );
    assert_eq!(st, 409, "replayed request must be rejected: {resp}");
    assert_eq!(resp["error"]["code"], "replay_detected");

    // 15. Owner revokes Alice; Alice is immediately blocked from further writes.
    let (c, out_rev, e) = run_cli(
        &root,
        &owner_dir,
        &targets,
        &[
            "key",
            "revoke",
            &alice_key_id,
            "--reason",
            "rotated device",
            "--remote",
            &server.url,
        ],
    );
    assert_eq!(c, 0, "owner revoke alice failed: {e}\n{out_rev}");

    let (c, _, err_revoked) = run_cli(
        &root,
        &alice_dir,
        &targets,
        &["whoami", "--remote", &server.url],
    );
    assert_ne!(c, 0, "revoked Alice must be rejected");
    assert!(err_revoked.contains("key_revoked"), "got: {err_revoked}");

    // 16. Direct local CLI write on a signed_required store enforces signing too.
    let wish_file = project.join("mbse/wishes/wish-local-02.sysml");
    fs::write(
        &wish_file,
        "package LocalWish {\n  doc /* Direct CLI signed wish */\n}\n",
    )
    .unwrap();
    // Without identity -> fails.
    let (c, _, err_no_id) = run_cli(
        &project,
        &no_id_dir,
        &targets,
        &["init", "wish-local-02", "--flow", "wish-verify"],
    );
    assert_ne!(c, 0, "direct local init without identity must fail");
    assert!(err_no_id.contains("identity_missing"), "got: {err_no_id}");

    // With registered owner identity -> auto-signs and records audit entry.
    let (c, out_local, err_local) = run_cli(
        &project,
        &owner_dir,
        &targets,
        &["init", "wish-local-02", "--flow", "wish-verify"],
    );
    assert_eq!(c, 0, "direct local owner init failed: {err_local}\n{out_local}");
    let local_json = parse_json(&out_local);
    assert_eq!(local_json["signed_by"]["handle"], "pengyan");

    drop(server);

    // 17. Offline audit chain verification passes even after Alice's key was revoked!
    let (c, audit_out, e) = run_cli(&project, &owner_dir, &targets, &["audit", "verify"]);
    assert_eq!(c, 0, "audit verify failed: {e}\n{audit_out}");
    let audit_json = parse_json(&audit_out);
    assert_eq!(audit_json["data"]["verified"], true);
    assert_eq!(audit_json["data"]["findings"].as_array().unwrap().len(), 0);
    assert!(audit_json["data"]["audit_entries"].as_u64().unwrap() >= 7);

    // 18. Existing `store doctor --verify` stays 100% clean (zero schema/format defects).
    let (c, doc_out, e) = run_cli(
        &project,
        &owner_dir,
        &targets,
        &["store", "doctor", "--verify"],
    );
    assert_eq!(c, 0, "store doctor failed: {e}\n{doc_out}");
    let doc_json = parse_json(&doc_out);
    assert_eq!(
        doc_json["data"]["report"]["findings"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn remote_checkpoint_save_and_multi_identity_target_management() {
    let root = temp_dir("cp-multi-id");
    let project = root.join("project");
    fs::create_dir_all(&project).unwrap();
    let id_dir = root.join("id-dir");
    let targets = root.join("targets.json");

    // Create two local identities and switch active identity with `identity use`.
    let (c, out1, e) = run_cli(
        &project,
        &id_dir,
        &targets,
        &["identity", "init", "--handle", "owner1", "--name", "Owner One"],
    );
    assert_eq!(c, 0, "{e}");
    let k1 = parse_json(&out1)["data"]["identity"]["key_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let k1_reg = parse_json(&out1)["data"]["identity"]["registration_path"]
        .as_str()
        .unwrap()
        .to_owned();

    let (c, out2, e) = run_cli(
        &project,
        &id_dir,
        &targets,
        &[
            "identity",
            "init",
            "--handle",
            "owner2",
            "--name",
            "Owner Two",
            "--no-default",
        ],
    );
    assert_eq!(c, 0, "{e}");
    let k2 = parse_json(&out2)["data"]["identity"]["key_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (c, list_out, e) = run_cli(&project, &id_dir, &targets, &["identity", "list"]);
    assert_eq!(c, 0, "{e}");
    assert_eq!(parse_json(&list_out)["data"]["identities"].as_array().unwrap().len(), 2);

    let (c, _, e) = run_cli(&project, &id_dir, &targets, &["identity", "use", &k2]);
    assert_eq!(c, 0, "{e}");
    let (c, _, e) = run_cli(&project, &id_dir, &targets, &["identity", "use", &k1]);
    assert_eq!(c, 0, "{e}");

    // Bootstrap project auth with k1 as owner and start server.
    let (c, _, e) = run_cli(
        &project,
        &id_dir,
        &targets,
        &["project", "auth", "init", "--owner", &k1_reg],
    );
    assert_eq!(c, 0, "{e}");
    let server = spawn_web(&project);

    // Target set / list / use / rm round-trip.
    let (c, _, e) = run_cli(
        &root,
        &id_dir,
        &targets,
        &["target", "set", "dev2-hole", "--url", &server.url, "--default"],
    );
    assert_eq!(c, 0, "{e}");
    let (c, _, e) = run_cli(
        &root,
        &id_dir,
        &targets,
        &["target", "set", "backup", "--url", &server.url],
    );
    assert_eq!(c, 0, "{e}");
    let (c, _, e) = run_cli(&root, &id_dir, &targets, &["target", "use", "dev2-hole"]);
    assert_eq!(c, 0, "{e}");
    let (c, _, e) = run_cli(&root, &id_dir, &targets, &["target", "rm", "backup"]);
    assert_eq!(c, 0, "{e}");

    // Remote signed checkpoint save succeeds and appears in unsigned GET /api/checkpoints & /api/auth/audit.
    let cp_req = root.join("cp-save.json");
    fs::write(
        &cp_req,
        serde_json::to_vec_pretty(&json!({
            "checkpoint_id": "signed_team_gate",
            "title": "Signed Team Gate",
            "description": "Semantic review gate added through signed write gateway",
            "kind": "semantic",
            "tags": ["auth", "team"],
            "rules": [],
            "inputs": [],
            "executor": null,
            "criteria": ["All requirements carry human rationale."],
            "judges": { "agent": false, "human": true }
        }))
        .unwrap(),
    )
    .unwrap();
    let (c, cp_out, e) = run_cli(
        &root,
        &id_dir,
        &targets,
        &[
            "checkpoint",
            "save",
            "--request",
            cp_req.to_str().unwrap(),
            "--target",
            "dev2-hole",
        ],
    );
    assert_eq!(c, 0, "remote checkpoint save failed: {e}\n{cp_out}");
    let cp_json = parse_json(&cp_out);
    assert_eq!(cp_json["checkpoint"]["checkpoint_id"], "signed_team_gate");
    assert_eq!(cp_json["signed_by"]["handle"], "owner1");

    // Unsigned read endpoints return both the saved checkpoint and verified audit trail.
    let cps = xdesign::auth::client::get_json(&server.url, "/api/checkpoints").unwrap();
    assert!(cps["checkpoints"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["checkpoint_id"] == "signed_team_gate"));
    let audit = xdesign::auth::client::get_json(&server.url, "/api/auth/audit?limit=20").unwrap();
    assert_eq!(audit["verified"], true);
    assert!(audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "checkpoint.save" && e["target"] == "signed_team_gate"));

    drop(server);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unsigned_writes_allowed_by_default_and_project_auth_disable_preserves_audit() {
    let root = temp_dir("unsigned-default");
    let project = root.join("project");
    fs::create_dir_all(project.join("mbse/wishes")).unwrap();
    let owner_dir = root.join("id-owner");
    let no_id_dir = root.join("nonexistent-id");
    let targets = root.join("targets.json");

    // Initialize an owner key and bootstrap auth-registry (recorded as signed_required).
    let (c, out_owner, e) = run_cli_with_env(
        &project,
        &owner_dir,
        &targets,
        false,
        &["identity", "init", "--handle", "owner", "--name", "Owner"],
    );
    assert_eq!(c, 0, "owner init failed: {e}");
    let owner_reg = parse_json(&out_owner)["data"]["identity"]["registration_path"]
        .as_str()
        .unwrap()
        .to_owned();
    let (c, boot_out, e) = run_cli_with_env(
        &project,
        &owner_dir,
        &targets,
        false,
        &["project", "auth", "init", "--owner", &owner_reg],
    );
    assert_eq!(c, 0, "auth init failed: {e}");
    let boot_json = parse_json(&boot_out);
    assert_eq!(boot_json["data"]["status"]["auth_mode"], "local_unsigned");
    assert_eq!(
        boot_json["data"]["status"]["recorded_auth_mode"],
        "signed_required"
    );
    assert_eq!(boot_json["data"]["status"]["signature_enforcement"], false);

    // Direct local CLI write succeeds with NO identity directory even while recorded_auth_mode is signed_required.
    let wish_file = project.join("mbse/wishes/wish-unsigned-01.sysml");
    fs::write(
        &wish_file,
        "package UnsignedWish {\n  doc /* Unsigned local wish */\n}\n",
    )
    .unwrap();
    let (c, init_out, e) = run_cli_with_env(
        &project,
        &no_id_dir,
        &targets,
        false,
        &["init", "wish-unsigned-01", "--flow", "wish-verify"],
    );
    assert_eq!(c, 0, "default unsigned local init must succeed: {e}\n{init_out}");
    assert_eq!(parse_json(&init_out)["wish_id"], "wish-unsigned-01");

    // Web server accepts unsigned POST writes by default.
    let server = spawn_web_with_opts(&project, None, false);
    let unsigned_body = serde_json::to_vec(&json!({
        "wish_id": "wish-unsigned-web",
        "title": "Unsigned web wish",
        "flow_id": "wish-verify"
    }))
    .unwrap();
    let (st, resp) = raw_http_post(&server.url, "/api/wishes", &unsigned_body, None);
    assert_eq!(st, 200, "default unsigned web POST must succeed: {resp}");
    assert_eq!(resp["data"]["wish_id"], "wish-unsigned-web");

    // Remote CLI init also works without an identity directory when server is unsigned.
    let (c, rem_out, e) = run_cli_with_env(
        &root,
        &no_id_dir,
        &targets,
        false,
        &[
            "init",
            "wish-unsigned-remote",
            "--flow",
            "wish-verify",
            "--title",
            "Unsigned remote wish",
            "--remote",
            &server.url,
        ],
    );
    assert_eq!(c, 0, "default unsigned remote init must succeed: {e}\n{rem_out}");
    drop(server);

    // `project auth disable` explicitly transitions recorded_auth_mode to local_unsigned
    // while keeping the historical audit chain verified.
    let (c, dis_out, e) = run_cli_with_env(
        &project,
        &no_id_dir,
        &targets,
        false,
        &[
            "project",
            "auth",
            "disable",
            "--reason",
            "Disable signature enforcement for local iteration",
        ],
    );
    assert_eq!(c, 0, "project auth disable failed: {e}\n{dis_out}");
    let dis_json = parse_json(&dis_out);
    assert_eq!(dis_json["data"]["status"]["auth_mode"], "local_unsigned");
    assert_eq!(
        dis_json["data"]["status"]["recorded_auth_mode"],
        "local_unsigned"
    );

    // Even with XDESIGN_ENFORCE_SIGNATURES=1, a disabled store stays unsigned.
    let wish_file_2 = project.join("mbse/wishes/wish-after-disable.sysml");
    fs::write(
        &wish_file_2,
        "package AfterDisable {\n  doc /* Wish after auth disable */\n}\n",
    )
    .unwrap();
    let (c, after_out, e) = run_cli_with_env(
        &project,
        &no_id_dir,
        &targets,
        true,
        &["init", "wish-after-disable", "--flow", "wish-verify"],
    );
    assert_eq!(c, 0, "disabled store must stay unsigned even under enforce mode: {e}\n{after_out}");

    // Historical audit chain and store doctor remain 100% clean.
    let (c, audit_out, e) =
        run_cli_with_env(&project, &no_id_dir, &targets, false, &["audit", "verify"]);
    assert_eq!(c, 0, "audit verify failed after auth disable: {e}\n{audit_out}");
    assert_eq!(parse_json(&audit_out)["data"]["verified"], true);

    let (c, doc_out, e) = run_cli_with_env(
        &project,
        &no_id_dir,
        &targets,
        false,
        &["store", "doctor", "--verify"],
    );
    assert_eq!(c, 0, "store doctor failed: {e}\n{doc_out}");
    assert_eq!(
        parse_json(&doc_out)["data"]["report"]["findings"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let _ = fs::remove_dir_all(&root);
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(src).unwrap().permissions().mode() & 0o7777;
        fs::set_permissions(dst, fs::Permissions::from_mode(mode)).unwrap();
    }
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path).unwrap();
        if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = meta.permissions().mode() & 0o7777;
                fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode)).unwrap();
            }
        }
    }
}

#[test]
fn load_copied_and_alternate_unsigned_store_end_to_end() {
    let root = temp_dir("load-unsigned-store");
    let project = root.join("project");
    fs::create_dir_all(project.join("mbse/wishes")).unwrap();
    let owner_dir = root.join("id-owner");
    let no_id_dir = root.join("no-id");
    let targets = root.join("targets.json");

    // 1. Seed an original signed store with one wish and auth items.
    let (c, out_owner, e) = run_cli_with_env(
        &project,
        &owner_dir,
        &targets,
        true,
        &["identity", "init", "--handle", "owner", "--name", "Owner"],
    );
    assert_eq!(c, 0, "{e}");
    let owner_reg = parse_json(&out_owner)["data"]["identity"]["registration_path"]
        .as_str()
        .unwrap()
        .to_owned();
    let (c, _, e) = run_cli_with_env(
        &project,
        &owner_dir,
        &targets,
        true,
        &["project", "auth", "init", "--owner", &owner_reg],
    );
    assert_eq!(c, 0, "{e}");
    let wish_file = project.join("mbse/wishes/wish-seed-01.sysml");
    fs::write(
        &wish_file,
        "package SeedWish {\n  doc /* Seed wish for store load test */\n}\n",
    )
    .unwrap();
    let (c, _, e) = run_cli_with_env(
        &project,
        &owner_dir,
        &targets,
        true,
        &["init", "wish-seed-01", "--flow", "wish-verify"],
    );
    assert_eq!(c, 0, "seed init failed: {e}");

    // 2. Copy the .xdesign directory to a new path (new directory & database inodes).
    let copied_store = root.join("copied-store/.xdesign");
    copy_dir_recursive(&project.join(".xdesign"), &copied_store);

    // Direct `store info`, `store doctor --verify`, and `--store-root` CLI work on the copy!
    let (c, info_out, e) = run_cli_with_env(
        &project,
        &no_id_dir,
        &targets,
        false,
        &["store", "info", "--root", copied_store.to_str().unwrap()],
    );
    assert_eq!(c, 0, "store info on copied store must succeed: {e}\n{info_out}");
    let (c, doc_out, e) = run_cli_with_env(
        &project,
        &no_id_dir,
        &targets,
        false,
        &[
            "store",
            "doctor",
            "--verify",
            "--root",
            copied_store.to_str().unwrap(),
        ],
    );
    assert_eq!(c, 0, "store doctor on copied store must succeed: {e}\n{doc_out}");
    assert_eq!(
        parse_json(&doc_out)["data"]["report"]["findings"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // 3. Load from the copied store into a brand-new clean unsigned store (`store load --from`),
    // stripping auth-registry and auth-audit by default.
    let project_b = root.join("project-b");
    fs::create_dir_all(project_b.join("mbse/wishes")).unwrap();
    let loaded_unsigned = project_b.join("alt-unsigned/.xdesign");
    fs::create_dir_all(loaded_unsigned.parent().unwrap()).unwrap();
    let (c, load_out, e) = run_cli_with_env(
        &project_b,
        &no_id_dir,
        &targets,
        false,
        &[
            "store",
            "load",
            "--from",
            copied_store.to_str().unwrap(),
            "--root",
            loaded_unsigned.to_str().unwrap(),
        ],
    );
    assert_eq!(c, 0, "store load failed: {e}\n{load_out}");
    let load_json = parse_json(&load_out);
    assert_eq!(load_json["data"]["auth_stripped"], true);
    assert_eq!(load_json["data"]["skipped_auth_items"], 2);
    assert_eq!(load_json["data"]["item_count"], 1);

    // Loaded unsigned store passes `store doctor --verify` and reports clean `local_unsigned`.
    let (c, doc_loaded, e) = run_cli_with_env(
        &project_b,
        &no_id_dir,
        &targets,
        false,
        &[
            "store",
            "doctor",
            "--verify",
            "--root",
            loaded_unsigned.to_str().unwrap(),
        ],
    );
    assert_eq!(c, 0, "doctor on loaded store failed: {e}\n{doc_loaded}");
    assert_eq!(
        parse_json(&doc_loaded)["data"]["report"]["findings"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let (c, auth_st, e) = run_cli_with_env(
        &project_b,
        &no_id_dir,
        &targets,
        true,
        &[
            "project",
            "auth",
            "status",
            "--store-root",
            loaded_unsigned.to_str().unwrap(),
        ],
    );
    assert_eq!(c, 0, "{e}");
    let st_json = parse_json(&auth_st);
    assert_eq!(st_json["data"]["auth_mode"], "local_unsigned");
    assert_eq!(st_json["data"]["recorded_auth_mode"], "local_unsigned");
    assert_eq!(st_json["data"]["registry_revision"], 0);
    assert_eq!(st_json["data"]["audit_count"], 0);

    // Stage CLI (`next` and `init`) works directly against `--store-root <loaded_unsigned>`.
    let (c, next_out, e) = run_cli_with_env(
        &project_b,
        &no_id_dir,
        &targets,
        false,
        &[
            "next",
            "wish-seed-01",
            "--store-root",
            loaded_unsigned.to_str().unwrap(),
        ],
    );
    assert_eq!(c, 0, "next with --store-root failed: {e}\n{next_out}");
    assert_eq!(parse_json(&next_out)["wish_id"], "wish-seed-01");

    let new_wish = project_b.join("mbse/wishes/wish-alt-02.sysml");
    fs::write(
        &new_wish,
        "package AltWish {\n  doc /* New wish in alternate unsigned store */\n}\n",
    )
    .unwrap();
    let (c, init_alt, e) = run_cli_with_env(
        &project_b,
        &no_id_dir,
        &targets,
        false,
        &[
            "init",
            "wish-alt-02",
            "--flow",
            "wish-verify",
            "--store-root",
            loaded_unsigned.to_str().unwrap(),
        ],
    );
    assert_eq!(c, 0, "init with --store-root failed: {e}\n{init_alt}");
    assert_eq!(parse_json(&init_alt)["wish_id"], "wish-alt-02");

    // `xdesign web --store-root <loaded_unsigned>` serves the loaded unsigned store cleanly.
    let server = spawn_web_with_opts(&project_b, Some(&loaded_unsigned), false);
    let wishes = xdesign::auth::client::get_json(&server.url, "/api/wishes").unwrap();
    let wish_ids: Vec<&str> = wishes["wishes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["wish_id"].as_str())
        .collect();
    assert!(wish_ids.contains(&"wish-seed-01"));
    assert!(wish_ids.contains(&"wish-alt-02"));
    drop(server);

    // 4. `store load --keep-auth` preserves store_id, auth-registry, and verifiable audit chain.
    let loaded_keep_auth = root.join("loaded-keep-auth/.xdesign");
    fs::create_dir_all(loaded_keep_auth.parent().unwrap()).unwrap();
    let (c, keep_out, e) = run_cli_with_env(
        &project_b,
        &no_id_dir,
        &targets,
        false,
        &[
            "store",
            "load",
            "--from",
            copied_store.to_str().unwrap(),
            "--root",
            loaded_keep_auth.to_str().unwrap(),
            "--keep-auth",
        ],
    );
    assert_eq!(c, 0, "store load --keep-auth failed: {e}\n{keep_out}");
    let keep_json = parse_json(&keep_out);
    assert_eq!(keep_json["data"]["auth_stripped"], false);
    assert_eq!(
        keep_json["data"]["destination_store_id"],
        keep_json["data"]["source_store_id"]
    );
    let (c, verify_keep, e) = run_cli_with_env(
        &project_b,
        &no_id_dir,
        &targets,
        false,
        &[
            "audit",
            "verify",
            "--store-root",
            loaded_keep_auth.to_str().unwrap(),
        ],
    );
    assert_eq!(c, 0, "audit verify on --keep-auth store failed: {e}\n{verify_keep}");
    assert_eq!(parse_json(&verify_keep)["data"]["verified"], true);

    let _ = fs::remove_dir_all(&root);
}
