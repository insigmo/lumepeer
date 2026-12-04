//! Broker persistence: SQLite in WAL mode (design doc §5.1, §12).
//!
//! PostgreSQL is a separate task with its own ADR, not a "just in case"
//! abstraction. Nothing here stores session content: only account ids, license
//! pseudonyms, the node IDs of licensed devices (ADR 0173) and token lifecycle
//! (§15).

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

/// Opens the pool and applies migrations.
///
/// # Errors
/// Propagates connection and migration failures.
pub async fn connect(database_url: &str) -> anyhow::Result<SqlitePool> {
    let options = database_url
        .parse::<SqliteConnectOptions>()?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

/// One row of `licenses`, as the queries select it.
#[derive(Debug, Clone, sqlx::FromRow)]
struct LicenseRow {
    id: String,
    plan: i64,
    expires_at: i64,
    revoked_at: Option<i64>,
}

/// One row of `devices`, as the queries select it.
#[derive(Debug, Clone, sqlx::FromRow)]
struct DeviceRow {
    license_id: String,
    trial_seconds_used: i64,
}

/// Newest non-revoked, non-expired license of an account.
///
/// # Errors
/// Propagates query failures.
pub async fn active_license_for_account(
    pool: &SqlitePool,
    account_id: &str,
    now: u64,
) -> sqlx::Result<Option<LicenseView>> {
    let row = sqlx::query_as::<_, LicenseRow>(
        "SELECT id, plan, expires_at, revoked_at
           FROM licenses
          WHERE account_id = ?1 AND revoked_at IS NULL AND expires_at >= ?2
          ORDER BY created_at DESC
          LIMIT 1",
    )
    .bind(account_id)
    .bind(i64::try_from(now).unwrap_or(i64::MAX))
    .fetch_optional(pool)
    .await?;
    Ok(row.map(LicenseView::from))
}

/// A license as the route layer sees it, with unsigned times.
#[derive(Debug, Clone)]
pub struct LicenseView {
    /// License identity.
    pub id: String,
    /// Plan byte, as in §12.1.
    pub plan: u8,
    /// Unix seconds the entitlement ends at.
    pub expires_at: u64,
    /// Unix seconds the license was revoked at, if it was.
    pub revoked_at: Option<u64>,
}

impl From<LicenseRow> for LicenseView {
    fn from(row: LicenseRow) -> Self {
        Self {
            plan: u8::try_from(row.plan).unwrap_or(0),
            expires_at: u64::try_from(row.expires_at).unwrap_or(0),
            revoked_at: row.revoked_at.map(|at| u64::try_from(at).unwrap_or(0)),
            id: row.id,
        }
    }
}

/// One license by id.
///
/// # Errors
/// Propagates query failures.
pub async fn license(pool: &SqlitePool, license_id: &str) -> sqlx::Result<Option<LicenseView>> {
    let row = sqlx::query_as::<_, LicenseRow>(
        "SELECT id, plan, expires_at, revoked_at FROM licenses WHERE id = ?1",
    )
    .bind(license_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(LicenseView::from))
}

/// A device as the route layer sees it.
#[derive(Debug, Clone)]
pub struct DeviceView {
    /// License it belongs to.
    pub license_id: String,
    /// Cumulative trial seconds already recorded.
    pub trial_seconds_used: u64,
}

/// One device by its node ID (hex; ADR 0173).
///
/// # Errors
/// Propagates query failures.
pub async fn device(pool: &SqlitePool, device_id: &str) -> sqlx::Result<Option<DeviceView>> {
    let row = sqlx::query_as::<_, DeviceRow>(
        "SELECT license_id, trial_seconds_used FROM devices WHERE id = ?1",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| DeviceView {
        license_id: row.license_id,
        trial_seconds_used: u64::try_from(row.trial_seconds_used).unwrap_or(0),
    }))
}

/// Token previously issued for an idempotency key, if any, and the device it
/// was issued to (§12.2; ADR 0173).
///
/// # Errors
/// Propagates query failures.
pub async fn token_for_idempotency_key(
    pool: &SqlitePool,
    key: &str,
) -> sqlx::Result<Option<(Vec<u8>, String)>> {
    sqlx::query_as("SELECT token, device_id FROM issued_tokens WHERE idempotency_key = ?1")
        .bind(key)
        .fetch_optional(pool)
        .await
}

/// Seats a device on a license and records the token issued for it, in one
/// transaction; `false`, with nothing written, when the license already holds
/// `max_devices` other devices (ADR 0173).
///
/// The seat is taken by one conditional statement, so two activations racing
/// for the last seat cannot both get it. A device already on the license
/// keeps its seat; one on another license moves to this one.
///
/// # Errors
/// Propagates query failures, including the unique violation when two calls
/// with the same key race.
pub async fn record_issue(
    pool: &SqlitePool,
    license_id: &str,
    device_id: &str,
    idempotency_key: &str,
    token: &[u8],
    max_devices: usize,
    now: u64,
) -> sqlx::Result<bool> {
    let now = i64::try_from(now).unwrap_or(i64::MAX);
    let mut tx = pool.begin().await?;

    let seated = sqlx::query(
        "INSERT INTO devices (id, license_id, last_heartbeat_at, trial_seconds_used, created_at)
         SELECT ?1, ?2, ?3, 0, ?3
          WHERE (SELECT COUNT(*) FROM devices WHERE license_id = ?2 AND id <> ?1) < ?4
         ON CONFLICT (id) DO UPDATE SET
             license_id = excluded.license_id,
             last_heartbeat_at = excluded.last_heartbeat_at",
    )
    .bind(device_id)
    .bind(license_id)
    .bind(now)
    .bind(i64::try_from(max_devices).unwrap_or(i64::MAX))
    .execute(&mut *tx)
    .await?;
    if seated.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO issued_tokens (idempotency_key, license_id, device_id, token, issued_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(idempotency_key)
    .bind(license_id)
    .bind(device_id)
    .bind(token)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Records a heartbeat and the cumulative trial seconds.
///
/// # Errors
/// Propagates query failures.
pub async fn record_heartbeat(
    pool: &SqlitePool,
    device_id: &str,
    trial_seconds_used: u64,
    now: u64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE devices SET last_heartbeat_at = ?2, trial_seconds_used = ?3 WHERE id = ?1")
        .bind(device_id)
        .bind(i64::try_from(now).unwrap_or(i64::MAX))
        .bind(i64::try_from(trial_seconds_used).unwrap_or(i64::MAX))
        .execute(pool)
        .await?;
    Ok(())
}

/// Records that a device checked in (ADR 0173).
///
/// # Errors
/// Propagates query failures.
pub async fn record_seen(pool: &SqlitePool, device_id: &str, now: u64) -> sqlx::Result<()> {
    sqlx::query("UPDATE devices SET last_heartbeat_at = ?2 WHERE id = ?1")
        .bind(device_id)
        .bind(i64::try_from(now).unwrap_or(i64::MAX))
        .execute(pool)
        .await?;
    Ok(())
}

/// Takes a device off its license, freeing the seat (ADR 0173); whether it
/// held one.
///
/// # Errors
/// Propagates query failures.
pub async fn remove_device(pool: &SqlitePool, device_id: &str) -> sqlx::Result<bool> {
    let removed = sqlx::query("DELETE FROM devices WHERE id = ?1")
        .bind(device_id)
        .execute(pool)
        .await?;
    Ok(removed.rows_affected() > 0)
}

/// Takes a device off whichever of `account_id`'s licenses it is on
/// (ADR 0173); whether it was on one.
///
/// # Errors
/// Propagates query failures.
pub async fn remove_account_device(
    pool: &SqlitePool,
    account_id: &str,
    device_id: &str,
) -> sqlx::Result<bool> {
    let removed = sqlx::query(
        "DELETE FROM devices
          WHERE id = ?1
            AND license_id IN (SELECT id FROM licenses WHERE account_id = ?2)",
    )
    .bind(device_id)
    .bind(account_id)
    .execute(pool)
    .await?;
    Ok(removed.rows_affected() > 0)
}

/// One device on a license, for its owner's list (ADR 0173).
#[derive(Debug, Clone)]
pub struct DeviceRecord {
    /// Its node ID, hex.
    pub id: String,
    /// Unix seconds it was first activated.
    pub created_at: u64,
    /// Unix seconds it last checked in, if it has.
    pub last_seen_at: Option<u64>,
}

/// The devices on a license, oldest first.
///
/// # Errors
/// Propagates query failures.
pub async fn devices_of_license(
    pool: &SqlitePool,
    license_id: &str,
) -> sqlx::Result<Vec<DeviceRecord>> {
    let rows: Vec<(String, i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, created_at, last_heartbeat_at FROM devices
          WHERE license_id = ?1
          ORDER BY created_at, id",
    )
    .bind(license_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, created_at, seen)| DeviceRecord {
            id,
            created_at: u64::try_from(created_at).unwrap_or(0),
            last_seen_at: seen.map(|at| u64::try_from(at).unwrap_or(0)),
        })
        .collect())
}

/// Inserts a webhook event and applies the entitlement change in the same
/// transaction (§12.2).
///
/// Nothing is written, and the event is not recorded, when the `event_id` was
/// already recorded — a replay, which the caller answers with 409 without
/// touching entitlement (§18) — or when a grant names a license that belongs
/// to another account: an upsert keyed on the license id alone used to clear
/// that account's revocation and leave the paying account with nothing.
///
/// # Errors
/// Propagates query failures other than the unique violation.
pub async fn apply_webhook(
    pool: &SqlitePool,
    event_id: &str,
    provider: &str,
    event_ts: u64,
    account_id: &str,
    change: EntitlementChange,
    now: u64,
) -> sqlx::Result<WebhookOutcome> {
    let now = i64::try_from(now).unwrap_or(i64::MAX);
    let mut tx = pool.begin().await?;

    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO webhook_events (event_id, provider, received_at, event_ts)
         VALUES (?1, ?2, ?3, ?4)",
    )
    .bind(event_id)
    .bind(provider)
    .bind(now)
    .bind(i64::try_from(event_ts).unwrap_or(i64::MAX))
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(WebhookOutcome::Replay);
    }

    sqlx::query("INSERT OR IGNORE INTO accounts (id, created_at) VALUES (?1, ?2)")
        .bind(account_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;

    match change {
        EntitlementChange::Grant {
            license_id,
            plan,
            expires_at,
        } => {
            let granted = sqlx::query(
                "INSERT INTO licenses (id, account_id, plan, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5)
                 ON CONFLICT (id) DO UPDATE SET
                     plan = excluded.plan,
                     expires_at = excluded.expires_at,
                     revoked_at = NULL
                 WHERE licenses.account_id = excluded.account_id",
            )
            .bind(&license_id)
            .bind(account_id)
            .bind(i64::from(plan))
            .bind(i64::try_from(expires_at).unwrap_or(i64::MAX))
            .bind(now)
            .execute(&mut *tx)
            .await?;
            if granted.rows_affected() == 0 {
                tx.rollback().await?;
                return Ok(WebhookOutcome::LicenseOfAnotherAccount);
            }
        }
        EntitlementChange::RevokeAll => {
            sqlx::query(
                "UPDATE licenses SET revoked_at = ?2 WHERE account_id = ?1 AND revoked_at IS NULL",
            )
            .bind(account_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
    }

    tx.commit().await?;
    Ok(WebhookOutcome::Applied)
}

/// What [`apply_webhook`] did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookOutcome {
    /// Recorded, and the entitlement changed.
    Applied,
    /// The event id was seen before: nothing changed.
    Replay,
    /// A grant named a license of another account: nothing changed.
    LicenseOfAnotherAccount,
}

/// What a payment event does to an account's entitlement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntitlementChange {
    /// Create or extend a license.
    Grant {
        /// License to create or update.
        license_id: String,
        /// Plan byte (§12.1).
        plan: u8,
        /// Unix seconds the entitlement runs to.
        expires_at: u64,
    },
    /// Revoke everything the account holds.
    RevokeAll,
}

/// What one retention sweep deleted (ADR 0177).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Licenses that ended (expired or were revoked) more than the retention
    /// period ago, with their devices and issued tokens.
    pub licenses: u64,
    /// Accounts left holding no license, past the same period.
    pub accounts: u64,
    /// Issued-token records older than the idempotency window.
    pub tokens: u64,
    /// Webhook event ids older than the replay window.
    pub webhook_events: u64,
}

/// Deletes what the privacy policy says the broker keeps no longer
/// (`legal/privacy.*.md`, section 8; ADR 0177): a license, its devices and its
/// tokens `retention_secs` after it ended; an account with nothing left on
/// it after the same time; and the bookkeeping rows that only exist to make
/// retries and replays safe, once they are long past that.
///
/// # Errors
/// Propagates query failures.
pub async fn sweep(pool: &SqlitePool, now: u64, retention_secs: u64) -> sqlx::Result<SweepReport> {
    /// An `issue` retry or a replayed webhook arrives within minutes; a month
    /// is far past both, and past the 5 minute webhook window by a wide margin.
    const BOOKKEEPING_SECS: u64 = 30 * 86_400;
    let cutoff = |age: u64| i64::try_from(now.saturating_sub(age)).unwrap_or(i64::MAX);
    let mut tx = pool.begin().await?;

    // Devices and issued tokens go with their license (ON DELETE CASCADE).
    let licenses = sqlx::query(
        "DELETE FROM licenses
          WHERE MIN(expires_at, COALESCE(revoked_at, expires_at)) < ?1",
    )
    .bind(cutoff(retention_secs))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let accounts = sqlx::query(
        "DELETE FROM accounts
          WHERE created_at < ?1
            AND NOT EXISTS (SELECT 1 FROM licenses WHERE licenses.account_id = accounts.id)",
    )
    .bind(cutoff(retention_secs))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let tokens = sqlx::query("DELETE FROM issued_tokens WHERE issued_at < ?1")
        .bind(cutoff(BOOKKEEPING_SECS))
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let webhook_events = sqlx::query("DELETE FROM webhook_events WHERE received_at < ?1")
        .bind(cutoff(BOOKKEEPING_SECS))
        .execute(&mut *tx)
        .await?
        .rows_affected();

    tx.commit().await?;
    Ok(SweepReport {
        licenses,
        accounts,
        tokens,
        webhook_events,
    })
}
