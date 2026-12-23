//! Staging, hashing and sending files that live on this machine's disk
//! (§9.2).

use std::io;
use std::path::{Path, PathBuf};

use lumepeer_core::constants::{FILE_CHUNK_MAX_BYTES, STAGING_SWEEP_TIMESTAMP_SLACK_SECS};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{TransferId, write_chunk};
use crate::error::{NetError, Result};
use crate::run_as::DiskAs;

/// One transfer's staging file: everything received lands here, and nothing
/// leaves for the destination until the BLAKE3 of the offer matches (§9.2).
///
/// Staging is not a performance detail. A transfer that wrote straight to the
/// destination would leave a truncated file under the real name on every
/// cancel, every disconnect and every hash mismatch — and a half-written file
/// under the name the user was expecting is worse than no file, because
/// nothing about it says it is half-written.
#[derive(Debug)]
pub struct StagedReceive {
    path: PathBuf,
    file: tokio::fs::File,
    /// Who every path this staging file names is touched as — its creation,
    /// its export and its removal (ADR 0169 §6).
    disk: DiskAs,
}

impl StagedReceive {
    /// Creates the staging file for `id` inside `dir`.
    ///
    /// `dir` is normally the directory the receiving user chose, so that
    /// [`Self::export`] is a rename on the same volume rather than a second
    /// pass over up to `FILE_OFFER_MAX_BYTES` of data — and so that a
    /// destination which turns out to be unwritable fails at the first chunk
    /// instead of after the last one. With a 64 GiB ceiling (ADR 0077) that
    /// second pass is the difference between a transfer that finishes and one
    /// that copies the whole file again, so staging stays here rather than
    /// moving to the app's own data directory.
    ///
    /// It is also why this sweeps first: staging beside the destination means
    /// a process that is killed mid-transfer leaves a `.lumepeer-*.part` in
    /// somebody's Downloads folder, and every path that would normally remove
    /// it — cancel, abort, hash mismatch, session end — runs inside a process
    /// that is no longer there. [`sweep_stale`] takes those away the next
    /// time anything is received into that directory, which is the answer to
    /// "what happens to a partial file when the app exits": it is deleted,
    /// at the latest when the directory is next used (ADR 0077).
    ///
    /// # Errors
    /// [`NetError::Io`] when the directory cannot be created or the file
    /// cannot be opened.
    pub async fn create(dir: &Path, id: TransferId) -> Result<Self> {
        Self::create_as(dir, id, DiskAs::ThisProcess).await
    }

    /// [`Self::create`], with every path it names touched as `disk`
    /// (ADR 0169 §6).
    ///
    /// The staging file is created in that identity, so it — and the file it
    /// becomes — belongs to whoever `disk` is, and a directory that identity
    /// may not write into refuses the transfer here, at the first chunk.
    /// [`Self::export`] and [`Self::discard`] use the same identity.
    ///
    /// # Errors
    /// As [`Self::create`], and when there is nobody to act as.
    pub async fn create_as(dir: &Path, id: TransferId, disk: DiskAs) -> Result<Self> {
        // Named by the transfer id alone: the offered name is untrusted, and
        // nothing hostile should be able to decide a path, even inside a
        // directory this side chose.
        let path = dir.join(format!("{STAGING_PREFIX}{id}{STAGING_SUFFIX}"));
        let directory = dir.to_path_buf();
        let staging = path.clone();
        let file = disk
            .run(move || {
                std::fs::create_dir_all(&directory)?;
                sweep_stale_blocking(&directory);
                std::fs::File::create(&staging)
            })
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
        Ok(Self {
            path,
            file: tokio::fs::File::from_std(file),
            disk,
        })
    }

    /// Where the partial file currently lives.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one verified-in-order chunk.
    ///
    /// Sequential only, matching [`ReceiveTracker::apply_chunk`]: the tracker
    /// has already refused any offset that is not the resume point, so there
    /// is nothing to seek to.
    ///
    /// # Errors
    /// [`NetError::Io`] on write failure.
    pub async fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.file
            .write_all(bytes)
            .await
            .map_err(|e| NetError::Io(e.to_string()))
    }

    /// Moves the completed file to `dest`, after the caller has verified the
    /// hash.
    ///
    /// Only ever called with a `true` from [`ReceiveTracker::finish`]. The
    /// rename is attempted first and a copy is the fallback: staging and the
    /// destination can be on different volumes, which is not an error.
    ///
    /// # Errors
    /// [`NetError::Io`] when the file cannot be flushed or moved.
    pub async fn export(mut self, dest: &Path) -> Result<()> {
        self.file
            .flush()
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
        self.file
            .sync_all()
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
        drop(self.file);
        let staged = self.path;
        let dest = dest.to_path_buf();
        self.disk
            .run(move || {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if std::fs::rename(&staged, &dest).is_ok() {
                    return Ok(());
                }
                std::fs::copy(&staged, &dest)?;
                let _ = std::fs::remove_file(&staged);
                Ok(())
            })
            .await
            .map_err(|e| NetError::Io(e.to_string()))
    }

    /// Deletes the partial file. Used on cancel, on abort, and on a hash that
    /// did not match — every path that must leave nothing behind (§9.2).
    pub async fn discard(self) {
        drop(self.file);
        let staged = self.path;
        if let Err(error) = self.disk.run(move || std::fs::remove_file(&staged)).await {
            tracing::debug!(%error, "could not remove a staging file");
        }
    }
}

/// Prefix and suffix of a staging file's name, which is all that identifies
/// one to [`sweep_stale`].
const STAGING_PREFIX: &str = ".lumepeer-";
const STAGING_SUFFIX: &str = ".part";

/// When this process started staging files, by the wall clock.
///
/// Set on the first sweep rather than at startup: this crate is a library
/// with no `main` to hook, and the first sweep is the first moment the answer
/// is needed. Anything this process stages is created after it — but it is
/// *stamped* by the filesystem's own, coarser clock, which is why
/// [`sweep_stale`] compares against this minus
/// [`STAGING_SWEEP_TIMESTAMP_SLACK_SECS`] rather than against this.
pub(super) static PROCESS_EPOCH: std::sync::OnceLock<std::time::SystemTime> =
    std::sync::OnceLock::new();

/// Removes staging files in `dir` that this process did not create
/// (ADR 0077).
///
/// A partial file has no name a person would recognise and no content anyone
/// asked for, so leaving one behind after a crash is litter in somebody's own
/// folder. Every ordinary end of a transfer already removes its own; this is
/// for the end that is not ordinary — the process killed, the machine reset —
/// where nothing ran at all.
///
/// Deliberately narrow. Only names matching `.lumepeer-<id>.part` exactly,
/// only files, and only ones modified at least
/// [`STAGING_SWEEP_TIMESTAMP_SLACK_SECS`] before this process's first sweep,
/// so a transfer running right now in another directory of the same user, or
/// in this one, is never touched. Failures are logged and ignored: a sweep that
/// cannot read a directory must not stop the transfer that is about to write
/// into it.
pub async fn sweep_stale(dir: &Path) {
    let dir = dir.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || sweep_stale_blocking(&dir)).await;
}

/// [`sweep_stale`] on the calling thread, for a caller that is already off
/// the async runtime — and acting as whoever owns `dir` (ADR 0169 §6).
fn sweep_stale_blocking(dir: &Path) {
    let epoch = *PROCESS_EPOCH.get_or_init(std::time::SystemTime::now);
    // A staging file this process created a moment after the epoch can carry
    // a modification time from before it, because the filesystem stamps files
    // from a coarser clock than `SystemTime::now` reads. Without the slack
    // that file looked like an earlier run's, and a second transfer into the
    // same directory deleted the first one mid-flight. A clock so close to
    // its own epoch that the subtraction underflows has no earlier run to
    // sweep, so nothing is.
    let Some(cutoff) = epoch.checked_sub(std::time::Duration::from_secs(
        STAGING_SWEEP_TIMESTAMP_SLACK_SECS,
    )) else {
        return;
    };
    let Ok(reader) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in reader.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(STAGING_PREFIX) || !name.ends_with(STAGING_SUFFIX) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        // No modification time is no evidence, and no evidence is not a
        // reason to delete somebody's file.
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if modified >= cutoff {
            continue;
        }
        if let Err(error) = std::fs::remove_file(entry.path()) {
            tracing::debug!(%error, "could not remove a staging file from an earlier run");
        }
    }
}

/// BLAKE3 of a whole file, for the `hash` an offer carries.
///
/// Reads in `FILE_CHUNK_MAX_BYTES` bites rather than slurping: an offer may
/// be up to `FILE_OFFER_MAX_BYTES`, and §15 budgets the process.
///
/// # Errors
/// [`NetError::Io`] when the file cannot be read.
pub async fn hash_file(path: &Path) -> Result<[u8; 32]> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| NetError::Io(e.to_string()))?;
    hash_open(file).await
}

/// [`hash_file`] over a file somebody already opened — in whose name, the
/// opener decided (ADR 0169 §6).
///
/// # Errors
/// [`NetError::Io`] when the file cannot be read.
pub async fn hash_open(mut file: tokio::fs::File) -> Result<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; FILE_CHUNK_MAX_BYTES];
    loop {
        let read = file
            .read(&mut buffer)
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Writes `path` onto `writer` as chunks, starting at `from`.
///
/// `from` is the resume point: after a reconnect inside the window of §10 the
/// sender continues from the last `FileChunkAck` it saw rather than from
/// zero, which is the whole reason acks name an offset.
///
/// `progress` is called with the running total after each chunk, so a UI can
/// follow a transfer that is not going through the actor loop.
///
/// # Errors
/// [`NetError::Io`] on a read or write failure; [`NetError::ChunkTooLarge`]
/// cannot happen here, since the read buffer is the bound itself.
pub async fn send_file<W: AsyncWrite + Unpin + Send>(
    writer: &mut W,
    id: TransferId,
    path: &Path,
    from: u64,
    progress: impl FnMut(u64) + Send,
) -> Result<()> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| NetError::Io(e.to_string()))?;
    send_open(writer, id, file, from, progress).await
}

/// [`send_file`] from a file somebody already opened — in whose name, the
/// opener decided (ADR 0169 §6).
///
/// # Errors
/// As [`send_file`].
pub async fn send_open<W: AsyncWrite + Unpin + Send>(
    writer: &mut W,
    id: TransferId,
    mut file: tokio::fs::File,
    from: u64,
    mut progress: impl FnMut(u64) + Send,
) -> Result<()> {
    if from > 0 {
        use tokio::io::AsyncSeekExt as _;
        file.seek(io::SeekFrom::Start(from))
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
    }
    let mut offset = from;
    let mut buffer = vec![0u8; FILE_CHUNK_MAX_BYTES];
    loop {
        let read = file
            .read(&mut buffer)
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
        if read == 0 {
            break;
        }
        write_chunk(writer, id, offset, &buffer[..read]).await?;
        offset = offset.checked_add(read as u64).ok_or(NetError::Overflow)?;
        progress(offset);
    }
    writer
        .flush()
        .await
        .map_err(|e| NetError::Io(e.to_string()))?;
    Ok(())
}
