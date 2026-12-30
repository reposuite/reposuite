#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

// Mirror gateway internal/contract/contract.go CloudPairInvitePath and
// host_registry.go's POST registration (gateway revision 992e9c8).
const GATEWAY_PAIR_INVITE_ROUTE: &str = "POST /v1/cloud/pair-invite";

struct Gateway(PathBuf, UnixListener, Child);

impl Gateway {
    fn start(name: &str, state: &str) -> Self {
        Self::command(name, state, &[])
    }

    fn command(name: &str, state: &str, args: &[&str]) -> Self {
        let root = std::env::temp_dir().join(format!("rs-{}-{name}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join("reposuite");
        fs::create_dir_all(dir.join("gateway/cloud")).unwrap();
        fs::write(dir.join("gateway/cloud/gateway.json"), state).unwrap();
        if name == "bad-saved-cancel" || name == "bad-saved-reset" { fs::write(dir.join("gateway/cloud/cli-pair-attempt.json"), b"not-json").unwrap(); }
        if name == "cancel-wrong-endpoint" {
            fs::write(dir.join("gateway/cloud/cli-pair-attempt.json"), r#"{"pair_id":"id","pair_secret":"fixture-secret","initiation_id":null,"pair_server":"wss://original.invalid/gateway","deadline_unix":4102444800}"#).unwrap();
        } else if serde_json::from_str::<serde_json::Value>(state).ok().is_some_and(|v| v["pair_id"].is_string() && v["pair_secret"].is_string()) {
            fs::write(dir.join("gateway/cloud/cli-pair-attempt.json"), state).unwrap();
        }
        fs::write(
            dir.join("gateway.env"),
            "REPOSUITE_CLOUD_WSS=wss://test.invalid/gateway\n",
        )
        .unwrap();
        let socket = UnixListener::bind(dir.join("gateway.sock")).unwrap();
        socket.set_nonblocking(true).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_reposuite"))
            .arg("pair")
            .args(args)
            .env_clear()
            .env("HOME", &root)
            .env("PATH", &root)
            .env("XDG_RUNTIME_DIR", &root)
            .env("XDG_DATA_HOME", &root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self(root, socket, child)
    }

    fn reply(&self, route: &str, body: &str) {
        self.respond(route, "200 OK", body);
    }

    fn conflict(&self, route: &str, code: &str) {
        self.respond(
            route,
            "409 Conflict",
            &serde_json::json!({"error":{"code":code,"message":"opaque"}}).to_string(),
        );
    }

    fn respond(&self, route: &str, status: &str, body: &str) {
        self.respond_checked(route, status, body, None);
    }

    fn respond_checked(&self, route: &str, status: &str, body: &str, invite: Option<&str>) {
        if route == "POST /v1/cloud/pair-begin" && status == "200 OK" {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
                if let Some(id) = value["pair_id"].as_str() {
                    let state = serde_json::json!({"pair_id":id,"pair_secret":"fixture-secret","pair_server":"wss://test.invalid/gateway"});
                    fs::write(self.0.join("reposuite/gateway/cloud/gateway.json"), state.to_string()).unwrap();
                }
            }
        }
        let start = Instant::now();
        let mut conn = loop {
            if let Ok((conn, _)) = self.1.accept() {
                break conn;
            }
            assert!(start.elapsed() < Duration::from_secs(6), "expected {route}");
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut request = Vec::new();
        loop {
            let mut buf = [0; 4096];
            let n = conn.read(&mut buf).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buf[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = std::str::from_utf8(&request[..end]).unwrap();
                assert_eq!(headers.lines().next(), Some(format!("{route} HTTP/1.1").as_str()));
                let len: usize = headers.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().unwrap())
                }).unwrap();
                if request.len() >= end + 4 + len {
                    if route == "POST /v1/cloud/pair-reset" {
                        let payload: serde_json::Value = serde_json::from_slice(&request[end + 4..end + 4 + len]).unwrap();
                        assert_eq!(payload, serde_json::json!({}));
                    }
                    if let Some(invite) = invite {
                        let payload: serde_json::Value = serde_json::from_slice(&request[end + 4..end + 4 + len]).unwrap();
                        assert_eq!(payload["invite"], invite);
                    }
                    break;
                }
            }
        }
        write!(
            conn,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    }

    fn begin_initiated(&self, token: &str) {
        let start = Instant::now();
        let mut conn = loop {
            if let Ok((conn, _)) = self.1.accept() { break conn; }
            assert!(start.elapsed() < Duration::from_secs(6));
            std::thread::sleep(Duration::from_millis(10));
        };
        conn.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut request = Vec::new();
        loop {
            let mut buf = [0; 4096];
            let n = conn.read(&mut buf).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buf[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = std::str::from_utf8(&request[..end]).unwrap();
                assert!(headers.starts_with("POST /v1/cloud/pair-begin"));
                let len: usize = headers.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if name.eq_ignore_ascii_case("content-length") { value.trim().parse().ok() } else { None }
                }).unwrap();
                if request.len() >= end + 4 + len {
                    let body: serde_json::Value = serde_json::from_slice(&request[end + 4..end + 4 + len]).unwrap();
                    assert!(body["initiation_token"] == token);
                    break;
                }
            }
        }
        let body = r#"{"pair_id":"id","expires_in":600}"#;
        fs::write(self.0.join("reposuite/gateway/cloud/gateway.json"), r#"{"pair_id":"id","pair_secret":"fixture-secret","initiation_id":"pi_test","pair_server":"wss://test.invalid/gateway"}"#).unwrap();
        write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }

    fn attempt_reply(&self, status: &str, body: &str) { self.attempt_response("POST /v1/cloud/pair-status", status, body); }
    fn attempt_response(&self, route: &str, status: &str, body: &str) {
        let start=Instant::now();
        let mut conn=loop { if let Ok((c,_))=self.1.accept(){break c} assert!(start.elapsed()<Duration::from_secs(6)); std::thread::sleep(Duration::from_millis(10)); };
        conn.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut request=Vec::new();
        loop {
            let mut buf=[0;4096];let n=conn.read(&mut buf).unwrap();assert!(n>0);request.extend_from_slice(&buf[..n]);
            if let Some(end)=request.windows(4).position(|w|w==b"\r\n\r\n") {
                let headers=std::str::from_utf8(&request[..end]).unwrap();
                assert!(headers.starts_with(route));
                let len:usize=headers.lines().find_map(|line| {let (k,v)=line.split_once(':')?;if k.eq_ignore_ascii_case("content-length"){v.trim().parse().ok()}else{None}}).unwrap();
                if request.len()>=end+4+len {let payload:serde_json::Value=serde_json::from_slice(&request[end+4..end+4+len]).unwrap();assert_eq!(payload["pair_id"],"id");break;}
            }
        }
        write!(conn,"HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).unwrap();
    }

    fn begin(&self, seconds: u64) {
        self.reply(
            "POST /v1/cloud/pair-begin",
            &serde_json::json!({
                "pair_id":"id","verification_url_complete":"https://test.invalid/pair?r=id",
                "user_code":"ABC", "expires_in": seconds
            })
            .to_string(),
        );
    }

    fn finish(&mut self, code: i32) -> String {
        let start = Instant::now();
        while self.2.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(self.2.wait().unwrap().code(), Some(code));
        let mut output = String::new();
        self.2
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        self.2
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        output
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.2.kill();
        let _ = self.2.wait();
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn initiation_waits_for_approval_and_completes() {
    let token = "a".repeat(64);
    let mut g = Gateway::command("initiated", "{}", &["--initiate", &token]);
    g.begin_initiated(&token);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    use std::os::unix::fs::PermissionsExt;
    let path = g.0.join("reposuite/gateway/cloud/cli-pair-attempt.json");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["initiation_id"], "pi_test");
    assert_eq!(saved["pair_secret"], "fixture-secret");
    assert!(saved["deadline_unix"].as_u64().unwrap() > 0);
    g.attempt_reply("200 OK", r#"{"status":"authorized"}"#);
    fs::write(g.0.join("reposuite/gateway/cloud/gateway.json"), DURABLE).unwrap();
    g.attempt_reply("200 OK", r#"{"status":"claimed"}"#);
    g.reply("GET /v1/cloud/status", r#"{"paired":true,"online":true}"#);
    let output = g.finish(0);
    assert!(output.contains("approve the new pairing request in the App"));
    assert!(output.contains("ONLINE"));
    assert!(!output.contains(&token));
    assert!(!output.contains("enter the required code"));
}

#[test]
fn ctrl_c_cancels() {
    let mut g = Gateway::start("interrupt", "{}");
    g.begin(600);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(g.2.stdout.as_mut().unwrap());
    let mut prompt = String::new();
    while !prompt.contains("Ctrl-C") {
        assert_ne!(reader.read_line(&mut prompt).unwrap(), 0);
    }
    unsafe {
        assert_eq!(libc::kill(g.2.id() as i32, libc::SIGINT), 0);
    }
    g.attempt_response("POST /v1/cloud/pair-cancel", "200 OK", r#"{"ok":true}"#);
    assert!(g.finish(1).contains("interrupted"));
}

#[test]
fn expiry_stops_before_poll() {
    let mut g = Gateway::start("expiry", "{}");
    g.begin(1);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    g.reply("POST /v1/cloud/pair-cancel", r#"{"ok":true}"#);
    assert!(g.finish(1).contains("timed out"));
}

#[test]
fn claimed_without_credentials_fails_immediately() {
    let mut g = Gateway::start("lost", "{}");
    g.begin(600);
    g.reply("POST /v1/cloud/pair-status", r#"{"status":"claimed"}"#);
    assert!(g.finish(1).contains("recovery required"));
}

const DURABLE: &str = r#"{"gateway":"gw","credential":"secret"}"#;

#[test]
fn restart_waits_for_saved_invite_without_resubmitting() {
    let mut g = Gateway::start(
        "resume",
        r#"{"pending_invite":"inv_id.secret","invite_server":"wss://test.invalid/gateway"}"#,
    );
    let out = g.finish(1);
    assert!(out.contains("cannot be verified") && !out.contains("ONLINE"));
}

#[test]
fn mismatched_invite_server_is_still_a_pending_binding() {
    let state = r#"{"pending_invite":"inv_id.secret","invite_server":"wss://wrong.invalid/gateway"}"#;
    let mut g = Gateway::start("resume-wrong-server", state);
    assert!(g.finish(1).contains("cannot be verified"));

    let token = "a".repeat(64);
    let mut g = Gateway::command("init-wrong-server", state, &["--initiate", &token]);
    assert!(g.finish(1).contains("already paired or pairing in progress"));
}

#[test]
fn restart_checks_connectivity_for_durable_credentials() {
    let mut g = Gateway::start("durable", DURABLE);
    let out = g.finish(1);
    assert!(out.contains("cannot be verified") && !out.contains("ONLINE"));
}

#[test]
fn resume_is_scoped_to_saved_attempt() {
    let state = r#"{"pair_id":"id","pair_secret":"private","pair_server":"wss://test.invalid/gateway","deadline_unix":4102444800,"gateway":"GW","credential":"credential"}"#;
    let mut g = Gateway::start("resume-scoped", state);
    g.attempt_reply("409 Conflict", r#"{"error":{"code":"pair_attempt_stale","message":"stale"}}"#);
    let out = g.finish(1);
    assert!(out.contains("stale") && !out.contains("ONLINE") && !out.contains("private"));
    let mut g = Gateway::start("resume-own", state);
    g.attempt_reply("200 OK", r#"{"status":"claimed"}"#);
    g.reply("GET /v1/cloud/status", r#"{"paired":true,"online":true}"#);
    assert!(g.finish(0).contains("ONLINE"));
}

#[test]
fn resumed_pending_attempt_respects_saved_deadline() {
    let state = r#"{"pair_id":"id","pair_secret":"private","pair_server":"wss://test.invalid/gateway","deadline_unix":0}"#;
    let mut g = Gateway::start("resume-expired", state);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    assert!(g.finish(1).contains("expired"));
}

#[test]
fn resume_rejects_receipt_without_deadline() {
    let state = r#"{"pair_id":"id","pair_secret":"private","pair_server":"wss://test.invalid/gateway"}"#;
    let mut g = Gateway::start("resume-no-deadline", state);
    let out = g.finish(1);
    assert!(out.contains("saved pairing attempt is invalid") && !out.contains("ONLINE"));
}

#[test]
fn cli_restart_resumes_its_durable_attempt() {
    let mut g = Gateway::start("cli-restart-own", "{}");
    g.begin(600);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    g.2.kill().unwrap();
    g.2.wait().unwrap();
    g.2 = Command::new(env!("CARGO_BIN_EXE_reposuite")).arg("pair")
        .env_clear().env("HOME", &g.0).env("PATH", &g.0)
        .env("XDG_RUNTIME_DIR", &g.0).env("XDG_DATA_HOME", &g.0)
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    g.attempt_reply("200 OK", r#"{"status":"authorized"}"#);
    fs::write(g.0.join("reposuite/gateway/cloud/gateway.json"), DURABLE).unwrap();
    g.attempt_reply("200 OK", r#"{"status":"claimed"}"#);
    g.reply("GET /v1/cloud/status", r#"{"paired":true,"online":true}"#);
    assert!(g.finish(0).contains("ONLINE"));
}

#[test]
fn test_gateway_rejects_production_link_without_displaying_it() {
    let mut g = Gateway::start("origin", "{}");
    g.reply("POST /v1/cloud/pair-begin", r#"{"pair_id":"id","verification_url_complete":"https://app.reposuite.com/pair?r=id","user_code":"ABC","expires_in":600}"#);
    g.reply("POST /v1/cloud/pair-cancel", r#"{"ok":true}"#);
    let output = g.finish(1);
    assert!(output.contains("invalid pairing URL"));
    assert!(!output.contains("app.reposuite.com"));
}

#[test]
fn status_retries_connecting_then_stops_on_recovery_conflict() {
    let mut g = Gateway::start("status-conflict", "{}");
    g.begin(600);
    g.conflict("POST /v1/cloud/pair-status", "pair_connecting");
    g.conflict("POST /v1/cloud/pair-status", "pair_recovery_required");
    let out = g.finish(1);
    assert!(
        out.contains("pair_recovery_required")
            && out.contains("Control")
            && out.contains("reposuite pair --cancel")
    );
}

#[test]
fn manual_cancel_bypasses_resume_and_requires_confirmation() {
    let mut g = Gateway::command("cancel", DURABLE, &["--cancel"]);
    g.reply("POST /v1/cloud/pair-cancel", r#"{"ok":true}"#);
    assert!(g.finish(0).contains("pairing cancelled"));
    let mut g = Gateway::command("unconfirmed", "{}", &["--cancel"]);
    g.reply("POST /v1/cloud/pair-cancel", "{}");
    assert!(g.finish(1).contains("did not confirm"));
}

#[test]
fn malformed_saved_attempt_never_cancels_unscoped() {
    let mut g = Gateway::command("bad-saved-cancel", "{}", &["--cancel"]);
    assert!(g.finish(1).contains("saved pairing attempt is invalid"));
}

#[test]
fn manual_cancel_reports_distinct_conflicts() {
    for (code, guidance) in [
        ("pair_registration_consumed", "reconcile the registration"),
        ("pair_check_control", "reposuite pair --reset"),
        ("pair_connecting", "reposuite status"),
        ("pair_rejected", "Start again"),
        ("pair_recovery_required", "Check registration in Control"),
    ] {
        let mut g = Gateway::command(code, "{}", &["--cancel"]);
        g.conflict("POST /v1/cloud/pair-cancel", code);
        let out = g.finish(1);
        assert!(out.contains(code) && out.contains(guidance));
        assert!(!out.contains("pairing cancelled"));
    }
}

// The gateway owns cleanup; this fixture models its successful response.
// Gateway tests cover the real synchronized state transition.
#[test]
fn cancel_wrong_endpoint_then_pair_again() {
    let state = r#"{"pair_id":"id","pair_secret":"fixture-secret","pair_server":"wss://original.invalid/gateway","pair_expires_at":"2099-01-01T00:00:00Z","pending_invite":"inv_old.secret","invite_server":"wss://original.invalid/gateway","gateway":"","credential":"","epoch":0}"#;
    let mut g = Gateway::command("cancel-wrong-endpoint", state, &["--cancel"]);
    let cloud = g.0.join("reposuite/gateway/cloud");
    // The fixture's receipt uses save_pair_attempt's schema, separate from gateway.json.
    fs::write(cloud.join("gateway.json"), r#"{"gateway":"","credential":"","epoch":0}"#).unwrap();
    g.attempt_response("POST /v1/cloud/pair-cancel", "200 OK", r#"{"ok":true}"#);
    assert!(g.finish(0).contains("pairing cancelled"));
    assert!(!cloud.join("cli-pair-attempt.json").exists());
    let state: serde_json::Value = serde_json::from_slice(&fs::read(cloud.join("gateway.json")).unwrap()).unwrap();
    assert!(state["pending_invite"].as_str().unwrap_or("").is_empty());
    assert!(state["pair_id"].as_str().unwrap_or("").is_empty());

    g.2 = Command::new(env!("CARGO_BIN_EXE_reposuite"))
        .args(["pair", "--invite", "inv_0123456789abcdef.secret"])
        .env_clear().env("HOME", &g.0).env("PATH", &g.0)
        .env("XDG_RUNTIME_DIR", &g.0).env("XDG_DATA_HOME", &g.0)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    g.respond_checked(GATEWAY_PAIR_INVITE_ROUTE, "200 OK", r#"{"status":"authorized"}"#, Some("inv_0123456789abcdef.secret"));
    fs::write(cloud.join("gateway.json"), DURABLE).unwrap();
    g.reply("GET /v1/cloud/status", r#"{"paired":true,"online":true}"#);
    assert!(g.finish(0).contains("cloud ONLINE"));
}

#[test]
fn invalid_session_preserves_cancel_conflict() {
    let mut g = Gateway::start("mismatch", "{}");
    g.reply("POST /v1/cloud/pair-begin", r#"{"pair_id":"other","verification_url_complete":"https://test.invalid/pair?r=id","user_code":"ABC","expires_in":600}"#);
    g.conflict("POST /v1/cloud/pair-cancel", "pair_registration_consumed");
    let out = g.finish(1);
    assert!(out.contains("invalid pairing URL") && out.contains("pair_registration_consumed"));
    assert!(!out.contains("https://"));
}

#[test]
fn initiation_errors_never_print_token() {
    let token = "a".repeat(64);
    for (name,args) in [("equals",vec![format!("--initiate={token}")]),("missing-label",vec!["--label".into(),"--initiate".into(),token.clone()])] {
        let root=std::env::temp_dir().join(format!("rs-{}-{}",std::process::id(),name));
        fs::create_dir_all(&root).unwrap();
        let out=Command::new(env!("CARGO_BIN_EXE_reposuite")).arg("pair").args(&args).env("HOME",&root).output().unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stdout).contains(&token));
        assert!(!String::from_utf8_lossy(&out.stderr).contains(&token));
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn initiation_rejects_existing_binding() {
    let token="a".repeat(64);
    for (name,state) in [("init-durable",DURABLE),("init-pending",r#"{"pending_invite":"inv_id.secret","invite_server":"wss://test.invalid/gateway"}"#)] {
        let mut g=Gateway::command(name,state,&["--initiate",&token]);
        let output=g.finish(1);
        assert!(output.contains("already paired or pairing in progress"));
        assert!(!output.contains("ONLINE"));
        assert!(!output.contains(&token));
    }
}

#[test]
fn initiation_stale_waiter_cannot_report_online() {
    let token="a".repeat(64);
    let mut g=Gateway::command("stale-init", "{}", &["--initiate",&token]);
    g.begin_initiated(&token);
    g.attempt_reply("409 Conflict",r#"{"error":{"code":"pair_attempt_stale","message":"Pairing attempt is no longer current."}}"#);
    let output=g.finish(1);
    assert!(!output.contains("ONLINE"));
    assert!(output.contains("no longer current"));
}

#[test]
fn manual_waiter_rejects_replaced_attempt() {
    let mut g=Gateway::start("manual-stale", "{}");
    g.begin(600);
    g.attempt_reply("409 Conflict",r#"{"error":{"code":"pair_attempt_stale","message":"Pairing attempt is no longer current."}}"#);
    let out=g.finish(1);assert!(!out.contains("ONLINE"));assert!(out.contains("no longer current"));
}

#[test]
fn short_lifetime_polls_before_expiry_and_waits_for_online_after_authorization() {
    let mut g=Gateway::start("short-approved", "{}");
    g.begin(2);
    for _ in 0..5 {g.attempt_reply("200 OK",r#"{"status":"authorized"}"#);}
    fs::write(g.0.join("reposuite/gateway/cloud/gateway.json"),DURABLE).unwrap();
    g.attempt_reply("200 OK",r#"{"status":"claimed"}"#);
    g.reply("GET /v1/cloud/status", r#"{"paired":true,"online":true}"#);
    assert!(g.finish(0).contains("ONLINE"));
}

#[test]
fn transport_refusal_is_reported_during_poll_and_owner_cancel() {
    let mut g=Gateway::start("poll-redirect", "{}");
    g.begin(600);
    g.attempt_reply("409 Conflict",r#"{"error":{"code":"pair_initiation_transport","message":"Pairing transport refused."}}"#);
    let out=g.finish(1);assert!(out.contains("transport refused"));assert!(!out.contains("ONLINE"));
    let mut g=Gateway::command("cancel-redirect", "{}", &["--cancel"]);
    g.respond("POST /v1/cloud/pair-cancel","409 Conflict",r#"{"error":{"code":"pair_initiation_transport","message":"Pairing transport refused."}}"#);
    let out=g.finish(1);assert!(out.contains("transport refused"));assert!(!out.contains("pairing cancelled"));
}

#[test]
fn initiation_rejects_saved_attempt_without_binding() {
    let token = "a".repeat(64);
    let state = r#"{"pair_id":"id","pair_secret":"private","pair_server":"wss://test.invalid/gateway","deadline_unix":4102444800}"#;
    let mut g = Gateway::command("init-saved", state, &["--initiate", &token]);
    let output = g.finish(1);
    assert!(output.contains("pairing in progress"));
    assert!(!output.contains("ONLINE"));
}

#[test]
fn initiation_does_not_echo_gateway_error() {
    let token = "a".repeat(64);
    let mut g = Gateway::command("init-error-echo", "{}", &["--initiate", &token]);
    g.respond("POST /v1/cloud/pair-begin", "400 Bad Request", &serde_json::json!({"error":{"code": token, "message": token}}).to_string());
    let output = g.finish(1);
    assert!(!output.contains(&token));
}

#[test]
fn claimed_attempt_reports_unconfirmed_connectivity() {
    let token = "a".repeat(64);
    let mut g = Gateway::command("claimed-offline", "{}", &["--initiate", &token]);
    g.begin_initiated(&token);
    g.attempt_reply("200 OK", r#"{"status":"pending"}"#);
    fs::write(g.0.join("reposuite/gateway/cloud/gateway.json"), DURABLE).unwrap();
    g.attempt_reply("200 OK", r#"{"status":"claimed"}"#);
    for _ in 0..20 {
        g.reply("GET /v1/cloud/status", r#"{"paired":true,"online":false}"#);
    }
    let output = g.finish(2);
    assert!(output.contains("connectivity not yet confirmed"));
    assert!(!output.contains("ONLINE"));
    assert!(!output.contains(&token));
}


#[test]
fn invite_failure_paths_keep_canary_private() {
    let invite = "inv_test.CanarySecret_987654321";
    for (name, args, input, status, body) in [
        ("stdin-error", vec!["--invite", "-"], Some(invite), "400 Bad Request", format!("{{\"error\":{{\"code\":\"{invite}\",\"message\":\"{invite}\"}}}}")),
        ("stdin-raw", vec!["--invite", "-"], Some(invite), "500 Internal Server Error", format!("upstream rejected {invite}")),
        ("legacy-error", vec!["--invite", invite], None, "409 Conflict", format!("{{\"error\":{{\"code\":\"pair_rejected\",\"message\":\"{invite}\"}}}}")),
        ("implicit-stdin", vec!["--invite"], Some(invite), "400 Bad Request", format!("{invite}")),
    ] {
        let mut g = Gateway::command(name, "{}", &args);
        let mut stdin = g.2.stdin.take().unwrap();
        if let Some(input) = input {
            writeln!(stdin, "{input}").unwrap();
        }
        g.respond_checked(GATEWAY_PAIR_INVITE_ROUTE, status, &body, Some(invite));
        let output = g.finish(1);
        drop(stdin);
        assert!(!output.contains(invite), "secret leaked in {name}");
    }
    let mut g = Gateway::command("malformed-invite", "{}", &["--invite", "-"]);
    writeln!(g.2.stdin.take().unwrap(), "{invite}!").unwrap();
    let output = g.finish(1);
    assert!(output.contains("malformed invite"));
    assert!(!output.contains(invite));
}

#[test]
fn manual_stdin_invite_reaches_online() {
    let invite = "inv_test.CanarySecret_987654321";
    for (name, args) in [
        ("stdin-success", vec!["--invite", "-"]),
        ("implicit-stdin-success", vec!["--invite"]),
    ] {
        let mut g = Gateway::command(name, "{}", &args);
        let mut stdin = g.2.stdin.take().unwrap();
        writeln!(stdin, "{invite}").unwrap();
        g.respond_checked(GATEWAY_PAIR_INVITE_ROUTE, "200 OK", r#"{"status":"authorized"}"#, Some(invite));
        fs::write(g.0.join("reposuite/gateway/cloud/gateway.json"), DURABLE).unwrap();
        g.reply("GET /v1/cloud/status", r#"{"paired":true,"online":true}"#);
        let output = g.finish(0);
        drop(stdin);
        assert!(output.contains("cloud ONLINE"));
        assert!(!output.contains(invite));
    }
}

#[test]
fn doctor_withholds_sensitive_cloud_error() {
    let secret = "CanarySecret_987654321";
    let root = std::env::temp_dir().join(format!("rs-{}-doctor-secret", std::process::id()));
    fs::create_dir_all(root.join("reposuite")).unwrap();
    let socket = UnixListener::bind(root.join("reposuite/gateway.sock")).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_reposuite"))
        .arg("doctor").env_clear().env("HOME", &root).env("PATH", &root)
        .env("XDG_RUNTIME_DIR", &root).env("XDG_DATA_HOME", &root)
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let (mut conn, _) = socket.accept().unwrap();
    let mut request = [0; 4096];
    assert!(conn.read(&mut request).unwrap() > 0);
    let body = serde_json::json!({"enabled":true,"paired":false,"last_error":format!("authorization failed: {secret}")}).to_string();
    write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!String::from_utf8_lossy(&out.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(secret));
    assert!(String::from_utf8_lossy(&out.stdout).contains("details withheld"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reset_abandons_current_attempt_and_removes_receipt_only_after_confirmation() {
    let state = r#"{"pair_id":"id","pair_secret":"fixture-secret","pair_server":"wss://original.invalid/gateway","pending_invite":"inv_old.secret","hello_started":true}"#;
    let mut g = Gateway::command("reset-uncertain", state, &["--reset"]);
    let receipt = g.0.join("reposuite/gateway/cloud/cli-pair-attempt.json");
    g.respond("POST /v1/cloud/pair-reset", "200 OK", r#"{"ok":true}"#);
    assert!(g.finish(0).contains("old Control registration may still exist"));
    assert!(!receipt.exists());
    let mut g = Gateway::command("reset-fails", state, &["--reset"]);
    let receipt = g.0.join("reposuite/gateway/cloud/cli-pair-attempt.json");
    g.conflict("POST /v1/cloud/pair-reset", "pair_connecting");
    assert!(g.finish(1).contains("cannot reset pairing"));
    assert!(receipt.exists());
    let mut g = Gateway::command("bad-saved-reset", "{}", &["--reset"]);
    let receipt = g.0.join("reposuite/gateway/cloud/cli-pair-attempt.json");
    g.reply("POST /v1/cloud/pair-reset", r#"{"ok":true}"#);
    assert_eq!(g.finish(0).contains("old Control registration may still exist"), true);
    assert!(!receipt.exists());
}
