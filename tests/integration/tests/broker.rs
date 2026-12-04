//! Broker integration tests (design doc §12, §17.1, §19 phase 3; ADR 0173).
//!
//! Every row §19 names for this phase gets its own test — the trial limit, a
//! webhook with an invalid signature, a replayed webhook and a retried
//! `issue` — and ADR 0173's: a device is its node ID and signs as itself, a
//! license holds four devices, the fifth is refused, and removing one frees
//! its seat.
//!
//! The broker is a binary crate, so these tests drive its routes the way a
//! client does: over HTTP against a server bound to an ephemeral port, with the
//! database in a temporary file.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a failed assumption must fail the test"
)]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use lumepeer_core::constants::{
    LICENSE_OFFLINE_GRACE_SECS, MAX_DEVICES_PER_LICENSE, TRIAL_SESSION_LIMIT_SECS,
};
use lumepeer_core::license::{LicenseToken, Plan, honour_proof};
use lumepeer_runtime::license_client::{
    HttpBroker, ISSUE_PATH, LicenseClient, LicenseConfig, LicenseError, REFRESH_PATH, REVOKE_PATH,
    SignedRequest,
};

/// Hex of the Ed25519 key the test broker signs tokens with.
const SIGNING_KEY_HEX: &str = "0505050505050505050505050505050505050505050505050505050505050505";
/// Shared secret the test provider signs webhooks with.
const WEBHOOK_SECRET: &str = "test-webhook-secret";

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The broker binary of this tree. A missing or stale one fails the test:
/// with the early return this used to make, no broker test had run since they
/// were written — `cargo test --workspace` never builds another package's
/// binary, and CI built only the three sidecars, so every test here "passed"
/// in 0.00 s.
fn broker_binary() -> PathBuf {
    lumepeer_integration_tests::built_binary("lumepeer-broker", "lumepeer-broker")
}

/// A broker process with its own database, killed when the test ends.
struct Broker {
    child: Child,
    base: String,
    database: PathBuf,
    client: ureq::Agent,
}

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.database);
        for suffix in ["db-wal", "db-shm", "stderr.log"] {
            let _ = std::fs::remove_file(self.database.with_extension(suffix));
        }
    }
}

impl Broker {
    fn start() -> Self {
        Self::start_with_key_id("7")
    }

    /// A broker whose `LUMEPEER_BROKER_KEY_ID` is `key_id`. Panics when it
    /// does not come up, with what it printed: a broker that cannot start is
    /// a failure, never a skipped test.
    fn start_with_key_id(key_id: &str) -> Self {
        // An ephemeral port picked by the OS, then released: the broker binds it
        // immediately afterwards. Good enough for a test, and it avoids a fixed
        // port colliding between parallel runs.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let mut database = std::env::temp_dir();
        database.push(format!("lumepeer-broker-test-{port}.db"));
        let _ = std::fs::remove_file(&database);
        Self::start_on(database, port, key_id)
    }

    /// A broker serving `database` as it is, on `port`.
    fn start_on(database: PathBuf, port: u16, key_id: &str) -> Self {
        let binary = broker_binary();
        let stderr_path = database.with_extension("stderr.log");
        let stderr = std::fs::File::create(&stderr_path).unwrap();
        let child = Command::new(binary)
            .env(
                "LUMEPEER_BROKER_DB",
                format!("sqlite://{}", database.display()),
            )
            .env("LUMEPEER_BROKER_BIND", format!("127.0.0.1:{port}"))
            .env("LUMEPEER_BROKER_SIGNING_KEY", SIGNING_KEY_HEX)
            .env("LUMEPEER_BROKER_WEBHOOK_SECRET", WEBHOOK_SECRET)
            .env("LUMEPEER_BROKER_KEY_ID", key_id)
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .expect("the broker binary did not start");

        let broker = Self {
            child,
            base: format!("http://127.0.0.1:{port}"),
            database,
            client: ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(5)))
                    // Status errors are read for their body below, same as a
                    // success response, rather than matched out of `Err`.
                    .http_status_as_error(false)
                    .build(),
            ),
        };
        if broker.wait_until_up().is_none() {
            let printed = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            panic!("the broker did not come up within 20 s; it printed: {printed}");
        }
        broker
    }

    fn wait_until_up(&self) -> Option<()> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            // Any answer at all means the listener is up; a 404 or a 400 counts.
            match self
                .client
                .post(&format!("{}/v1/license/devices", self.base))
                .send_json(serde_json::json!({ "account_id": "probe" }))
            {
                // Any answer means the listener is up, including an error
                // status: the probe account has no license.
                Ok(_) => return Some(()),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        None
    }

    fn post(&self, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        match self
            .client
            .post(&format!("{}{path}", self.base))
            .send_json(body)
        {
            Ok(mut response) => {
                let status = response.status().as_u16();
                let value = response
                    .body_mut()
                    .read_json::<serde_json::Value>()
                    .unwrap_or(serde_json::Value::Null);
                (status, value)
            }
            Err(e) => panic!("broker request failed: {e}"),
        }
    }

    /// Posts a webhook, signing it the way the provider would.
    fn webhook(&self, timestamp: u64, event: &serde_json::Value) -> (u16, serde_json::Value) {
        let body = serde_json::to_vec(event).unwrap();
        let signature = sign_webhook(timestamp, &body);
        self.post_signed("/v1/webhook/payment", timestamp, &signature, &body)
    }

    fn post_signed(
        &self,
        path: &str,
        timestamp: u64,
        signature: &str,
        body: &[u8],
    ) -> (u16, serde_json::Value) {
        let request = self
            .client
            .post(&format!("{}{path}", self.base))
            .header("content-type", "application/json")
            .header("x-lumepeer-timestamp", timestamp.to_string())
            .header("x-lumepeer-signature", signature);
        match request.send(body) {
            Ok(mut response) => {
                let status = response.status().as_u16();
                let value = response
                    .body_mut()
                    .read_json::<serde_json::Value>()
                    .unwrap_or(serde_json::Value::Null);
                (status, value)
            }
            Err(e) => panic!("broker request failed: {e}"),
        }
    }

    /// Asks for a token for `device` from `account`'s license, as the app
    /// does: signed with the device's own key (ADR 0173).
    fn issue(&self, account: &str, device: &SigningKey, key: &str) -> (u16, serde_json::Value) {
        let mut body = signed(device, ISSUE_PATH, now_secs());
        body["account_id"] = account.into();
        body["idempotency_key"] = key.into();
        self.post(ISSUE_PATH, body)
    }

    /// A signed device request to `path`.
    fn as_device(&self, path: &str, device: &SigningKey) -> (u16, serde_json::Value) {
        self.post(path, signed(device, path, now_secs()))
    }

    /// Grants an account a license through a signed webhook.
    fn grant(&self, account: &str, license: &str, plan: Plan, expires_at: u64) {
        let now = now_secs();
        let (status, body) = self.webhook(
            now,
            &serde_json::json!({
                "event_id": format!("evt-{license}"),
                "event_ts": now,
                "account_id": account,
                "kind": "subscription.active",
                "license_id": license,
                "plan": plan.to_wire(),
                "expires_at": expires_at,
            }),
        );
        assert_eq!(status, 200, "granting the license failed: {body}");
    }
}

/// The node key of test device `n`.
fn device(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n.wrapping_add(100); 32])
}

fn node_hex(device: &SigningKey) -> String {
    data_encoding::HEXLOWER.encode(device.verifying_key().as_bytes())
}

/// The body every device request carries: who, when, and the signature
/// (ADR 0173).
fn signed(device: &SigningKey, path: &str, timestamp: u64) -> serde_json::Value {
    let request = SignedRequest::sign(device, path, timestamp);
    serde_json::json!({
        "node_id": request.node_id,
        "timestamp": request.timestamp,
        "signature": request.signature,
    })
}

fn sign_webhook(timestamp: u64, body: &[u8]) -> String {
    let key = *blake3::hash(WEBHOOK_SECRET.as_bytes()).as_bytes();
    let mut hasher = blake3::Hasher::new_keyed(&key);
    hasher.update(timestamp.to_string().as_bytes());
    hasher.update(b".");
    hasher.update(body);
    hasher.finalize().to_hex().to_string()
}

fn verifying_key() -> ed25519_dalek::VerifyingKey {
    let mut bytes = [0u8; 32];
    for (index, chunk) in SIGNING_KEY_HEX
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
    {
        let text = std::str::from_utf8(chunk).unwrap();
        bytes[index] = u8::from_str_radix(text, 16).unwrap();
    }
    ed25519_dalek::SigningKey::from_bytes(&bytes).verifying_key()
}

fn token_bytes(value: &serde_json::Value) -> Vec<u8> {
    let text = value["token"].as_str().expect("no token in the response");
    data_encoding::BASE32_NOPAD.decode(text.as_bytes()).unwrap()
}

fn decode_token(value: &serde_json::Value) -> LicenseToken {
    LicenseToken::parse_and_verify(&token_bytes(value), &verifying_key())
        .expect("the token does not verify")
}

/// §12.2, §18: retrying `issue` with the same `idempotency_key` returns the
/// same token and creates no second device — for the same device only
/// (ADR 0173).
#[test]
fn a_retried_issue_returns_the_same_token() {
    let broker = Broker::start();
    broker.grant("acct-1", "lic-1", Plan::Pro, now_secs() + 86_400);

    let (first_status, first) = broker.issue("acct-1", &device(1), "key-1");
    assert_eq!(first_status, 201, "{first}");
    let (second_status, second) = broker.issue("acct-1", &device(1), "key-1");
    assert_eq!(second_status, 200);
    assert_eq!(first["token"], second["token"]);

    let token = decode_token(&first);
    assert_eq!(token.plan, Plan::Pro);
    assert_eq!(token.key_id, 7);

    // Another device replaying the key gets nothing of the first one's.
    let (status, body) = broker.issue("acct-1", &device(2), "key-1");
    assert_eq!(status, 409);
    assert_eq!(body["code"], "IDEMPOTENCY_CONFLICT");
}

/// ADR 0173: the token names the device's node ID, lives as long as the
/// offline grace, and carries the license's own end.
#[test]
fn the_token_names_the_node_and_the_license_end() {
    let broker = Broker::start();
    let end = now_secs() + 90 * 86_400;
    broker.grant("acct-n", "lic-n", Plan::Pro, end);
    let (status, body) = broker.issue("acct-n", &device(1), "key-n");
    assert_eq!(status, 201, "{body}");
    let token = decode_token(&body);
    assert_eq!(token.node_id, device(1).verifying_key().to_bytes());
    assert_eq!(
        token.expires_at - token.issued_at,
        LICENSE_OFFLINE_GRACE_SECS
    );
    assert_eq!(token.license_expires_at, end);
    // What a peer checks with no network honours it for this node only.
    let bytes = token_bytes(&body);
    let node = device(1).verifying_key().to_bytes();
    assert!(honour_proof(&bytes, &verifying_key(), &node, now_secs()).is_some());
    let other = device(2).verifying_key().to_bytes();
    assert!(honour_proof(&bytes, &verifying_key(), &other, now_secs()).is_none());
}

/// ADR 0173: four devices activate, the fifth is refused with `DEVICE_LIMIT`
/// and displaces nobody, and once the owner removes one — or one gives its
/// seat back — the fifth gets in.
#[test]
fn four_devices_pass_and_the_fifth_waits_for_a_free_seat() {
    let broker = Broker::start();
    assert_eq!(MAX_DEVICES_PER_LICENSE, 4);
    broker.grant("acct-2", "lic-2", Plan::Pro, now_secs() + 86_400);

    for n in 1..=4 {
        let (status, body) = broker.issue("acct-2", &device(n), &format!("key-2-{n}"));
        assert_eq!(status, 201, "device {n}: {body}");
    }
    let (status, body) = broker.issue("acct-2", &device(5), "key-2-5");
    assert_eq!(status, 403);
    assert_eq!(body["code"], "DEVICE_LIMIT");
    // Nobody lost a seat to it.
    for n in 1..=4 {
        let (status, _) = broker.as_device(REFRESH_PATH, &device(n));
        assert_eq!(status, 200, "device {n} kept its seat");
    }
    // A device already on the license is never counted against itself.
    let (status, _) = broker.issue("acct-2", &device(4), "key-2-4-again");
    assert_eq!(status, 201);

    let (status, listed) = broker.post(
        "/v1/license/devices",
        serde_json::json!({ "account_id": "acct-2" }),
    );
    assert_eq!(status, 200);
    assert_eq!(listed["devices"].as_array().unwrap().len(), 4);
    assert_eq!(listed["limit"], 4);

    // The owner removes device 2 with the account key.
    let (status, _) = broker.post(
        "/v1/license/devices/remove",
        serde_json::json!({ "account_id": "acct-2", "node_id": node_hex(&device(2)) }),
    );
    assert_eq!(status, 204);
    let (status, body) = broker.as_device(REFRESH_PATH, &device(2));
    assert_eq!(status, 404);
    assert_eq!(body["code"], "UNKNOWN_DEVICE");
    let (status, body) = broker.issue("acct-2", &device(5), "key-2-5-again");
    assert_eq!(status, 201, "{body}");

    // Full again; device 1 gives its seat back itself, and device 2 returns.
    let (status, _) = broker.issue("acct-2", &device(2), "key-2-2-again");
    assert_eq!(status, 403);
    let (status, _) = broker.as_device(REVOKE_PATH, &device(1));
    assert_eq!(status, 204);
    let (status, body) = broker.issue("acct-2", &device(2), "key-2-2-third");
    assert_eq!(status, 201, "{body}");

    // Another account's key removes nothing.
    let (status, _) = broker.post(
        "/v1/license/devices/remove",
        serde_json::json!({ "account_id": "acct-other", "node_id": node_hex(&device(3)) }),
    );
    assert_eq!(status, 404);
}

/// ADR 0173: a request not signed by the node it names, or signed too long
/// ago, is refused — a token copied to another machine cannot be refreshed
/// from there.
#[test]
fn a_request_not_signed_by_its_node_is_refused() {
    let broker = Broker::start();
    broker.grant("acct-s", "lic-s", Plan::Pro, now_secs() + 86_400);
    let (status, _) = broker.issue("acct-s", &device(1), "key-s");
    assert_eq!(status, 201);

    // Device 2's signature under device 1's name.
    let mut forged = signed(&device(2), REFRESH_PATH, now_secs());
    forged["node_id"] = node_hex(&device(1)).into();
    let (status, body) = broker.post(REFRESH_PATH, forged);
    assert_eq!(status, 401);
    assert_eq!(body["code"], "BAD_SIGNATURE");

    // A signature for another route.
    let mut moved = signed(&device(1), ISSUE_PATH, now_secs());
    moved["account_id"] = "acct-s".into();
    let (status, _) = broker.post(REFRESH_PATH, moved);
    assert_eq!(status, 401);

    let stale = signed(&device(1), REFRESH_PATH, now_secs() - 3_600);
    let (status, body) = broker.post(REFRESH_PATH, stale);
    assert_eq!(status, 401);
    assert_eq!(body["code"], "STALE_REQUEST");
}

/// §12.2, §18: an invalid provider signature answers 400 and changes nothing.
#[test]
fn a_webhook_with_an_invalid_signature_is_refused() {
    let broker = Broker::start();
    let now = now_secs();
    let event = serde_json::json!({
        "event_id": "evt-bad",
        "event_ts": now,
        "account_id": "acct-3",
        "kind": "subscription.active",
        "license_id": "lic-3",
        "plan": Plan::Team.to_wire(),
        "expires_at": now + 86_400,
    });
    let body = serde_json::to_vec(&event).unwrap();
    let (status, answer) = broker.post_signed("/v1/webhook/payment", now, &"0".repeat(64), &body);
    assert_eq!(status, 400);
    assert_eq!(answer["status"], "invalid_signature");

    // Entitlement is untouched: issue still finds no license.
    let (status, _) = broker.issue("acct-3", &device(3), "key-3");
    assert_eq!(status, 403);
}

/// §12.2, §18: a replayed `event_id` answers 409 and changes nothing.
#[test]
fn a_replayed_webhook_is_refused_with_conflict() {
    let broker = Broker::start();
    let now = now_secs();
    let event = serde_json::json!({
        "event_id": "evt-replay",
        "event_ts": now,
        "account_id": "acct-4",
        "kind": "subscription.active",
        "license_id": "lic-4",
        "plan": Plan::Team.to_wire(),
        "expires_at": now + 86_400,
    });

    let (status, _) = broker.webhook(now, &event);
    assert_eq!(status, 200);
    let (status, answer) = broker.webhook(now, &event);
    assert_eq!(status, 409);
    assert_eq!(answer["status"], "replay");
}

/// §12.2: a correctly signed event outside the 5 minute window is refused.
#[test]
fn a_webhook_outside_the_timestamp_window_is_refused() {
    let broker = Broker::start();
    let stale = now_secs() - 3_600;
    let event = serde_json::json!({
        "event_id": "evt-stale",
        "event_ts": stale,
        "account_id": "acct-5",
        "kind": "subscription.active",
        "license_id": "lic-5",
        "plan": Plan::Pro.to_wire(),
        "expires_at": stale + 86_400,
    });
    let (status, answer) = broker.webhook(stale, &event);
    assert_eq!(status, 400);
    assert_eq!(answer["status"], "timestamp_outside_window");
}

/// §12.3: the broker refuses a device that has spent the trial. The client
/// keeps no trial ledger of its own any more (ADR 0172).
#[test]
fn the_trial_limit_holds_at_the_broker() {
    let broker = Broker::start();
    broker.grant("acct-6", "lic-6", Plan::Trial, now_secs() + 86_400);
    let (status, _) = broker.issue("acct-6", &device(6), "key-6");
    assert_eq!(status, 201);

    let heartbeat = |seconds: u64| {
        let mut body = signed(&device(6), "/v1/license/heartbeat", now_secs());
        body["active_seconds"] = seconds.into();
        broker.post("/v1/license/heartbeat", body)
    };
    let (status, body) = heartbeat(TRIAL_SESSION_LIMIT_SECS);
    assert_eq!(status, 200);
    assert_eq!(body["ok"], false);

    // Reporting less afterwards does not hand the trial back (§12.3).
    let (status, body) = heartbeat(1);
    assert_eq!(status, 200);
    assert_eq!(body["ok"], false);
}

/// ADR 0173: a device that gives its seat back can refresh no more, and the
/// license itself stays — other devices keep theirs.
#[test]
fn revoke_frees_the_seat_and_ends_the_refresh() {
    let broker = Broker::start();
    broker.grant("acct-7", "lic-7", Plan::Team, now_secs() + 86_400);
    let (status, _) = broker.issue("acct-7", &device(7), "key-7");
    assert_eq!(status, 201);
    let (status, _) = broker.issue("acct-7", &device(8), "key-8");
    assert_eq!(status, 201);
    let (status, body) = broker.as_device(REFRESH_PATH, &device(7));
    assert_eq!(status, 200);
    assert_eq!(decode_token(&body).plan, Plan::Team);

    let (status, _) = broker.as_device(REVOKE_PATH, &device(7));
    assert_eq!(status, 204);
    // Twice is fine.
    let (status, _) = broker.as_device(REVOKE_PATH, &device(7));
    assert_eq!(status, 204);

    let (status, _) = broker.as_device(REFRESH_PATH, &device(7));
    assert_eq!(status, 404);
    let (status, _) = broker.as_device(REFRESH_PATH, &device(8));
    assert_eq!(status, 200, "the other device keeps its seat");
}

/// ADR 0163, ADR 0173: the client the app runs speaks the broker's wire
/// format — a fresh install is free, a key without a license is refused, a
/// good key activates, every check refreshes, a fifth device is told
/// `DEVICE_LIMIT`, and deactivating gives the seat back.
#[test]
fn the_app_license_client_round_trips_against_the_broker() {
    let broker = Broker::start();
    let now = now_secs();
    broker.grant("acct-9", "lic-9", Plan::Pro, now + 30 * 86_400);
    let config = LicenseConfig {
        broker_url: Some(broker.base.clone()),
        verifying_key: Some(verifying_key()),
    };
    let app = |n: u8| {
        LicenseClient::load(
            &config,
            Some(Box::new(HttpBroker::new(broker.base.clone()))),
            None,
            device(n),
            now,
        )
    };
    let mut client = app(9);
    assert_eq!(client.status(now).plan, Plan::Free);

    let refused = client.activate("acct-nobody", now).unwrap_err();
    assert!(
        matches!(refused, LicenseError::Rejected { ref code, .. } if code == "NO_ACTIVE_LICENSE"),
        "{refused:?}"
    );

    let status = client.activate("acct-9", now).unwrap();
    assert_eq!(status.plan, Plan::Pro);
    assert!(status.licensed);
    assert_eq!(status.license_expires_at, Some(now + 30 * 86_400));
    assert_eq!(status.expiry_warning_days, Some(30));

    let status = client.tick(now);
    assert!(status.licensed && !status.offline, "{status:?}");
    let proof = client.proof(now).unwrap();
    let node = device(9).verifying_key().to_bytes();
    assert!(honour_proof(&proof, &verifying_key(), &node, now).is_some());

    for n in 10..13 {
        assert!(app(n).activate("acct-9", now).unwrap().licensed);
    }
    let full = app(13).activate("acct-9", now).unwrap_err();
    assert!(
        matches!(full, LicenseError::Rejected { ref code, .. } if code == "DEVICE_LIMIT"),
        "{full:?}"
    );

    let status = client.deactivate(now).unwrap();
    assert_eq!(status.plan, Plan::Free);
    assert!(!status.licensed);
    assert!(app(13).activate("acct-9", now).unwrap().licensed);
}

/// A cancellation event ends the account's license at once: the device's next
/// refresh is refused and a heartbeat says why (§12.2, ADR 0173).
#[test]
fn a_cancelled_subscription_ends_refresh_and_heartbeat() {
    let broker = Broker::start();
    broker.grant("acct-c", "lic-c", Plan::Pro, now_secs() + 86_400);
    let (status, _) = broker.issue("acct-c", &device(20), "key-c");
    assert_eq!(status, 201);

    let now = now_secs();
    let (status, answer) = broker.webhook(
        now,
        &serde_json::json!({
            "event_id": "evt-cancel-c",
            "event_ts": now,
            "account_id": "acct-c",
            "kind": "subscription.cancelled",
        }),
    );
    assert_eq!(status, 200, "{answer}");

    let (status, body) = broker.as_device(REFRESH_PATH, &device(20));
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "NO_ACTIVE_LICENSE");

    let mut heartbeat = signed(&device(20), "/v1/license/heartbeat", now_secs());
    heartbeat["active_seconds"] = 0.into();
    let (status, body) = broker.post("/v1/license/heartbeat", heartbeat);
    assert_eq!(status, 200);
    assert_eq!(body["ok"], false);
    assert_eq!(body["reason"], "the license was revoked");
}

/// A grant naming a license that belongs to another account changes nothing:
/// it neither moves the license nor brings the other account's cancelled
/// license back to life, and the provider hears that it was refused.
#[test]
fn a_grant_for_another_accounts_license_changes_nothing() {
    let broker = Broker::start();
    broker.grant("acct-owner", "lic-shared", Plan::Pro, now_secs() + 86_400);
    let now = now_secs();
    let (status, _) = broker.webhook(
        now,
        &serde_json::json!({
            "event_id": "evt-cancel-owner",
            "event_ts": now,
            "account_id": "acct-owner",
            "kind": "subscription.cancelled",
        }),
    );
    assert_eq!(status, 200);

    let (status, answer) = broker.webhook(
        now,
        &serde_json::json!({
            "event_id": "evt-other-grant",
            "event_ts": now,
            "account_id": "acct-other",
            "kind": "subscription.active",
            "license_id": "lic-shared",
            "plan": Plan::Pro.to_wire(),
            "expires_at": now + 86_400,
        }),
    );
    assert_eq!(status, 409, "{answer}");
    assert_eq!(answer["status"], "license_of_another_account");

    let (status, body) = broker.issue("acct-owner", &device(21), "key-owner");
    assert_eq!(status, 403, "the cancelled license came back: {body}");
    let (status, body) = broker.issue("acct-other", &device(22), "key-other");
    assert_eq!(status, 403, "the license moved accounts: {body}");
}

/// A grant with a plan byte the broker does not know is refused rather than
/// stored and later read as the trial: a paying customer must not silently
/// get a plan nobody sold them.
#[test]
fn a_grant_with_an_unknown_plan_is_refused() {
    let broker = Broker::start();
    let now = now_secs();
    let (status, answer) = broker.webhook(
        now,
        &serde_json::json!({
            "event_id": "evt-plan-99",
            "event_ts": now,
            "account_id": "acct-p",
            "kind": "subscription.active",
            "license_id": "lic-p",
            "plan": 99,
            "expires_at": now + 86_400,
        }),
    );
    assert_eq!(status, 400, "{answer}");
    assert_eq!(answer["status"], "unknown_plan");

    let (status, _) = broker.issue("acct-p", &device(23), "key-p");
    assert_eq!(status, 403, "a license was granted anyway");
}

/// The key id is carried in every token so clients can tell keys apart after
/// a rotation (§12.2). One that does not parse must stop the broker at start
/// rather than quietly sign as key 1.
#[test]
fn an_unparsable_key_id_stops_the_broker_at_start() {
    let mut database = std::env::temp_dir();
    database.push(format!("lumepeer-broker-keyid-{}.db", std::process::id()));
    let output = Command::new(broker_binary())
        .env(
            "LUMEPEER_BROKER_DB",
            format!("sqlite://{}", database.display()),
        )
        .env("LUMEPEER_BROKER_BIND", "127.0.0.1:0")
        .env("LUMEPEER_BROKER_SIGNING_KEY", SIGNING_KEY_HEX)
        .env("LUMEPEER_BROKER_WEBHOOK_SECRET", WEBHOOK_SECRET)
        .env("LUMEPEER_BROKER_KEY_ID", "seven")
        .stdin(Stdio::null())
        .output_with_deadline(Duration::from_secs(20));
    for suffix in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(database.with_extension(suffix));
    }
    let Some(output) = output else {
        panic!("the broker kept running with LUMEPEER_BROKER_KEY_ID=seven");
    };
    assert!(!output.status.success());
    let printed = String::from_utf8_lossy(&output.stderr);
    assert!(
        printed.contains("LUMEPEER_BROKER_KEY_ID"),
        "the error does not name the variable: {printed}"
    );
}

/// `Command::output`, but `None` — with the child killed — when it is still
/// running after `deadline`.
trait OutputWithDeadline {
    fn output_with_deadline(&mut self, deadline: Duration) -> Option<std::process::Output>;
}

impl OutputWithDeadline for Command {
    fn output_with_deadline(&mut self, deadline: Duration) -> Option<std::process::Output> {
        let mut child = self
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the broker binary did not start");
        let until = Instant::now() + deadline;
        loop {
            if child.try_wait().unwrap().is_some() {
                return Some(child.wait_with_output().unwrap());
            }
            if Instant::now() > until {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// ADR 0177: the owner sells a license by hand with `lumepeer-broker grant`
/// on the server, and the Account Key it prints is all the customer needs.
#[test]
fn a_license_granted_on_the_command_line_activates_in_the_app() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let database = std::env::temp_dir().join(format!("lumepeer-broker-cli-{port}.db"));
    let _ = std::fs::remove_file(&database);

    let granted = Command::new(broker_binary())
        .args(["grant", "--plan", "team", "--days", "30"])
        .env(
            "LUMEPEER_BROKER_DB",
            format!("sqlite://{}", database.display()),
        )
        .output()
        .unwrap();
    assert!(
        granted.status.success(),
        "{}",
        String::from_utf8_lossy(&granted.stderr)
    );
    let key = String::from_utf8(granted.stdout).unwrap().trim().to_owned();
    assert_eq!(
        key.len(),
        32,
        "one Account Key on stdout and nothing else: {key:?}"
    );

    let broker = Broker::start_on(database, port, "7");
    let now = now_secs();
    let config = LicenseConfig {
        broker_url: Some(broker.base.clone()),
        verifying_key: Some(verifying_key()),
    };
    let mut client = LicenseClient::load(
        &config,
        Some(Box::new(HttpBroker::new(broker.base.clone()))),
        None,
        device(30),
        now,
    );
    let status = client.activate(&key, now).unwrap();
    assert_eq!(status.plan, Plan::Team);
    assert!(status.licensed);
    let ends = status.license_expires_at.unwrap();
    assert!(ends.abs_diff(now + 30 * 86_400) < 60, "{ends} vs {now}");
}
