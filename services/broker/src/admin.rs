//! The broker's own command line (ADR 0177): what the owner runs on the
//! server, before there is a shop or a customer cabinet.
//!
//! ```text
//! lumepeer-broker                       serve (the default)
//! lumepeer-broker keygen                print a fresh signing key, its public
//!                                       key and a webhook secret
//! lumepeer-broker grant [--plan pro|team] [--days N] [--account KEY]
//!                                       sell a license by hand: prints the
//!                                       Account Key the customer types in
//! lumepeer-broker revoke --account KEY  end every license of an account now
//! lumepeer-broker sweep                 run the retention sweep once
//! ```
//!
//! `grant` and `revoke` go through the same transaction a payment webhook
//! does (`db::apply_webhook`), so a license made by hand behaves exactly like
//! a paid one, and an Account Key that already holds another account's
//! license id is refused the same way.

use anyhow::{Context as _, bail};
use ed25519_dalek::SigningKey;
use lumepeer_core::license::Plan;
use rand::Rng as _;
use sqlx::SqlitePool;

use crate::db::{self, EntitlementChange, WebhookOutcome};

/// How long the broker keeps a license after it ended, and an account with
/// nothing left on it: the twelve months `legal/privacy.*.md` promises.
pub const RETENTION_SECS: u64 = 365 * 86_400;

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the HTTP server.
    Serve,
    /// Print fresh secrets for the broker's environment.
    Keygen,
    /// Grant a license by hand.
    Grant {
        /// Plan to grant.
        plan: Plan,
        /// Days from now the license runs to.
        days: u64,
        /// Account to grant it to; a fresh one when `None`.
        account: Option<String>,
    },
    /// Revoke every license of an account.
    Revoke {
        /// The account.
        account: String,
    },
    /// Run the retention sweep once.
    Sweep,
}

/// Reads the arguments after the program name.
///
/// # Errors
/// An unknown command or option, or a missing or malformed value.
pub fn parse(args: &[String]) -> anyhow::Result<Command> {
    let Some((command, rest)) = args.split_first() else {
        return Ok(Command::Serve);
    };
    let mut plan = Plan::Pro;
    let mut days = 365;
    let mut account = None;
    let mut options = rest.iter();
    while let Some(option) = options.next() {
        let mut value = || {
            options
                .next()
                .cloned()
                .with_context(|| format!("{option} needs a value"))
        };
        match option.as_str() {
            "--plan" => {
                plan = match value()?.as_str() {
                    "pro" => Plan::Pro,
                    "team" => Plan::Team,
                    other => bail!("--plan is pro or team, not {other:?}"),
                };
            }
            "--days" => {
                days = value()?
                    .parse()
                    .ok()
                    .filter(|days| (1..=36_500).contains(days))
                    .context("--days is a whole number of days from 1 to 36500")?;
            }
            "--account" => account = Some(value()?.trim().to_owned()),
            other => bail!("unknown option {other:?}"),
        }
    }
    let no_options = |command: Command| {
        if rest.is_empty() {
            Ok(command)
        } else {
            bail!("this command takes no options")
        }
    };
    match command.as_str() {
        "serve" => no_options(Command::Serve),
        "keygen" => no_options(Command::Keygen),
        "sweep" => no_options(Command::Sweep),
        "grant" => Ok(Command::Grant {
            plan,
            days,
            account: account.filter(|account| !account.is_empty()),
        }),
        "revoke" => Ok(Command::Revoke {
            account: account
                .filter(|account| !account.is_empty())
                .context("revoke needs --account")?,
        }),
        "help" | "--help" | "-h" => bail!("{USAGE}"),
        other => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

/// Printed for `help` and after an unknown command.
pub const USAGE: &str = "usage:
  lumepeer-broker [serve]
  lumepeer-broker keygen
  lumepeer-broker grant [--plan pro|team] [--days N] [--account KEY]
  lumepeer-broker revoke --account KEY
  lumepeer-broker sweep";

/// Fresh secrets for the broker's environment, as `NAME=value` lines; the
/// public key is the one release builds carry (`LUMEPEER_BROKER_PUBLIC_KEY`).
#[must_use]
pub fn keygen() -> String {
    let mut seed = [0u8; 32];
    rand::rng().fill_bytes(&mut seed);
    let key = SigningKey::from_bytes(&seed);
    let mut secret = [0u8; 32];
    rand::rng().fill_bytes(&mut secret);
    let hex = |bytes: &[u8]| data_encoding::HEXLOWER.encode(bytes);
    format!(
        "# Server only (deploy/broker.env); never commit, never print again.\n\
         {}={}\n\
         {}={}\n\
         # For the repository variable of the same name (release builds).\n\
         LUMEPEER_BROKER_PUBLIC_KEY={}\n",
        crate::SIGNING_KEY_ENV,
        hex(&seed),
        crate::WEBHOOK_SECRET_ENV,
        hex(&secret),
        hex(key.verifying_key().as_bytes()),
    )
}

/// A fresh Account Key: 128 random bits in base32, in groups of four, so
/// it can be read out over the phone. The app trims it and sends it as is.
#[must_use]
pub fn new_account_key() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    let text = data_encoding::BASE32_NOPAD.encode(&bytes);
    text.as_bytes()
        .chunks(4)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// Grants `plan` to `account` (a fresh one when `None`) until `days` from
/// `now`, and returns the Account Key.
///
/// # Errors
/// A database failure, or a license id that belongs to another account.
pub async fn grant(
    pool: &SqlitePool,
    plan: Plan,
    days: u64,
    account: Option<String>,
    now: u64,
) -> anyhow::Result<String> {
    let account = account.unwrap_or_else(new_account_key);
    let mut id = [0u8; 8];
    rand::rng().fill_bytes(&mut id);
    let license_id = format!("manual-{}", data_encoding::HEXLOWER.encode(&id));
    let change = EntitlementChange::Grant {
        license_id,
        plan: plan.to_wire(),
        expires_at: now.saturating_add(days.saturating_mul(86_400)),
    };
    match db::apply_webhook(pool, &event_id(), "admin", now, &account, change, now).await? {
        WebhookOutcome::Applied => Ok(account),
        WebhookOutcome::Replay => bail!("the same admin event was applied twice; run it again"),
        WebhookOutcome::LicenseOfAnotherAccount => {
            bail!("the new license id belongs to another account; run it again")
        }
    }
}

/// Ends every license of `account` now.
///
/// # Errors
/// A database failure.
pub async fn revoke(pool: &SqlitePool, account: &str, now: u64) -> anyhow::Result<()> {
    db::apply_webhook(
        pool,
        &event_id(),
        "admin",
        now,
        account,
        EntitlementChange::RevokeAll,
        now,
    )
    .await?;
    Ok(())
}

fn event_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    format!("admin-{}", data_encoding::HEXLOWER.encode(&bytes))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]
mod tests {
    use super::*;

    /// A database file of its own: an in-memory one would be a different,
    /// empty database on each of the pool's connections.
    async fn temp_pool() -> SqlitePool {
        let mut bytes = [0u8; 8];
        rand::rng().fill_bytes(&mut bytes);
        let path = std::env::temp_dir().join(format!(
            "lumepeer-broker-admin-{}.db",
            data_encoding::HEXLOWER.encode(&bytes)
        ));
        db::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap()
    }

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_command_line_reads_every_command_and_refuses_the_rest() {
        assert_eq!(parse(&[]).unwrap(), Command::Serve);
        assert_eq!(parse(&args("keygen")).unwrap(), Command::Keygen);
        assert_eq!(parse(&args("sweep")).unwrap(), Command::Sweep);
        assert_eq!(
            parse(&args("grant")).unwrap(),
            Command::Grant {
                plan: Plan::Pro,
                days: 365,
                account: None
            }
        );
        assert_eq!(
            parse(&args("grant --plan team --days 30 --account AB-CD")).unwrap(),
            Command::Grant {
                plan: Plan::Team,
                days: 30,
                account: Some("AB-CD".to_owned())
            }
        );
        assert_eq!(
            parse(&args("revoke --account AB-CD")).unwrap(),
            Command::Revoke {
                account: "AB-CD".to_owned()
            }
        );
        for bad in [
            "grant --plan trial",
            "grant --days 0",
            "grant --days soon",
            "grant --days",
            "grant --colour red",
            "revoke",
            "keygen --plan pro",
            "launch",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn keygen_prints_a_key_pair_that_belongs_together() {
        let text = keygen();
        let value = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(&format!("{name}=")))
                .unwrap()
                .to_owned()
        };
        let seed: [u8; 32] = data_encoding::HEXLOWER
            .decode(value(crate::SIGNING_KEY_ENV).as_bytes())
            .unwrap()
            .try_into()
            .unwrap();
        let public = data_encoding::HEXLOWER
            .decode(value("LUMEPEER_BROKER_PUBLIC_KEY").as_bytes())
            .unwrap();
        assert_eq!(
            SigningKey::from_bytes(&seed).verifying_key().as_bytes(),
            public.as_slice()
        );
        assert_eq!(value(crate::WEBHOOK_SECRET_ENV).len(), 64);
        assert_ne!(keygen(), text, "every run is fresh");
    }

    #[test]
    fn an_account_key_is_long_random_and_readable() {
        let key = new_account_key();
        assert_eq!(key.len(), 26 + 6, "{key}");
        assert!(
            key.chars()
                .all(|c| c == '-' || c.is_ascii_uppercase() || c.is_ascii_digit())
        );
        assert_ne!(new_account_key(), key);
    }

    #[tokio::test]
    async fn a_hand_grant_activates_and_the_sweep_forgets_it_a_year_after_it_ends() {
        let pool = temp_pool().await;
        let now = 1_900_000_000;
        let key = grant(&pool, Plan::Team, 30, None, now).await.unwrap();
        let license = db::active_license_for_account(&pool, &key, now)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(license.plan, Plan::Team.to_wire());
        assert_eq!(license.expires_at, now + 30 * 86_400);
        assert!(
            db::record_issue(&pool, &license.id, "aa", "k1", b"t", 4, now)
                .await
                .unwrap()
        );

        // Still within the year after it ended: kept.
        let ended = now + 30 * 86_400;
        let report = db::sweep(&pool, ended + RETENTION_SECS - 1, RETENTION_SECS)
            .await
            .unwrap();
        assert_eq!(report.licenses, 0);
        assert!(db::device(&pool, "aa").await.unwrap().is_some());

        // A year and a second after: license, device, token and account gone.
        let report = db::sweep(&pool, ended + RETENTION_SECS + 1, RETENTION_SECS)
            .await
            .unwrap();
        assert_eq!(report.licenses, 1);
        assert_eq!(report.accounts, 1);
        assert!(db::device(&pool, "aa").await.unwrap().is_none());
        assert!(
            db::token_for_idempotency_key(&pool, "k1")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_revoked_license_counts_from_its_revocation() {
        let pool = temp_pool().await;
        let now = 1_900_000_000;
        let key = grant(&pool, Plan::Pro, 3_650, None, now).await.unwrap();
        revoke(&pool, &key, now).await.unwrap();
        assert!(
            db::active_license_for_account(&pool, &key, now)
                .await
                .unwrap()
                .is_none()
        );
        let report = db::sweep(&pool, now + RETENTION_SECS + 1, RETENTION_SECS)
            .await
            .unwrap();
        assert_eq!(
            report.licenses, 1,
            "ten years were bought, but it ended now"
        );
    }

    #[tokio::test]
    async fn the_sweep_keeps_a_live_license_however_old() {
        let pool = temp_pool().await;
        let start = 1_700_000_000;
        let key = grant(&pool, Plan::Pro, 3_650, None, start).await.unwrap();
        let later = start + 3 * RETENTION_SECS;
        let report = db::sweep(&pool, later, RETENTION_SECS).await.unwrap();
        assert_eq!(report.licenses, 0);
        assert_eq!(report.accounts, 0);
        assert!(
            db::active_license_for_account(&pool, &key, later)
                .await
                .unwrap()
                .is_some()
        );
        // Its admin event, a month old, is only bookkeeping.
        assert_eq!(report.webhook_events, 1);
    }
}
