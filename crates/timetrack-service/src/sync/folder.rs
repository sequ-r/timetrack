/* service/sync/folder.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Per-device envelope files inside the user-held sync folder (ADR 0020, #173).
//!
//! Each device writes only its own `<device_id>` file via sibling temp-write +
//! `sync_all` + atomic rename, and reads every other 32-hex device file.
//! Ignoring non-envelope files (Syncthing `.stfolder`, temp files, `.DS_Store`)
//! keeps folder-sync neighbours harmless while still refusing newer envelope
//! format versions loudly (§2) and turning corrupt/unreadable peer files into
//! warnings so last-good state stands.

use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::crypto::{self, EnvelopeError};
use super::envelope::{self, Envelope};
use super::key::SyncKey;

#[derive(Debug, Error)]
pub enum FolderError {
    #[error("sync path '{0}' is not a directory")]
    NotADirectory(PathBuf),
    #[error(
        "peer envelope '{file}' uses format v{found}, newer than this build supports (v{supported}); upgrade TimeTrack"
    )]
    TooNew {
        file: String,
        found: u32,
        supported: u32,
    },
    #[error(transparent)]
    Envelope(#[from] EnvelopeError),
    #[error("sync folder I/O failed for '{}': {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Maximum size of a peer sync snapshot read from the sync folder (64 MiB).
///
/// A personal ledger's sync snapshot is kilobytes (ADR 0020); 64 MiB is generous
/// headroom while bounding per-peer memory reads on every background sync round.
pub const MAX_ENVELOPE_BYTES: u64 = 64 * 1024 * 1024;

/// Outcome of reading every peer file from the sync folder.
#[derive(Debug, Default)]
pub struct PeerReadResult {
    pub envelopes: Vec<Envelope>,
    pub total_peer_files: usize,
    pub decrypt_failed_count: usize,
    pub warnings: Vec<String>,
}

/// Create `path` if absent (used on `sync enable`), refusing non-directories.
pub fn ensure_sync_folder(path: &Path) -> Result<PathBuf, FolderError> {
    if path.as_os_str().is_empty() {
        return Err(FolderError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "sync folder path must not be empty",
            ),
        });
    }
    if path.exists() {
        if !path.is_dir() {
            return Err(FolderError::NotADirectory(path.to_path_buf()));
        }
        return Ok(path.to_path_buf());
    }
    std::fs::create_dir_all(path).map_err(|source| FolderError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !path.is_dir() {
        return Err(FolderError::NotADirectory(path.to_path_buf()));
    }
    Ok(path.to_path_buf())
}

fn check_existing_sync_folder(folder: &Path) -> Result<(), FolderError> {
    match std::fs::metadata(folder) {
        Ok(meta) => {
            if !meta.is_dir() {
                Err(FolderError::NotADirectory(folder.to_path_buf()))
            } else {
                Ok(())
            }
        }
        Err(source) => Err(FolderError::Io {
            path: folder.to_path_buf(),
            source,
        }),
    }
}

/// Seal `envelope` with `key` and write it atomically to `<folder>/<device_id>`.
pub fn publish_envelope(
    folder: &Path,
    envelope: &Envelope,
    key: &SyncKey,
) -> Result<PathBuf, FolderError> {
    check_existing_sync_folder(folder)?;
    let filename = envelope::envelope_filename(&envelope.device_id)?;
    let target = folder.join(&filename);
    let ciphertext = crypto::seal_envelope(envelope, key)?;

    let mut rand_bytes = [0u8; 8];
    getrandom::fill(&mut rand_bytes).map_err(|e| EnvelopeError::RandomnessFailed(e.to_string()))?;
    let mut suffix = String::with_capacity(16);
    for b in rand_bytes {
        suffix.push_str(&format!("{b:02x}"));
    }
    let tmp_path = folder.join(format!(".tmp.{suffix}"));

    let write_result = (|| -> Result<(), FolderError> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path).map_err(|source| FolderError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.write_all(&ciphertext)
            .map_err(|source| FolderError::Io {
                path: tmp_path.clone(),
                source,
            })?;
        file.sync_all().map_err(|source| FolderError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let perms = std::fs::Permissions::from_mode(0o600);
            file.set_permissions(perms)
                .map_err(|source| FolderError::Io {
                    path: tmp_path.clone(),
                    source,
                })?;
        }
        drop(file);
        std::fs::rename(&tmp_path, &target).map_err(|source| FolderError::Io {
            path: target.clone(),
            source,
        })?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(target)
}

/// Read and decrypt every peer envelope in `folder`, skipping `self_device_id`.
///
/// Reads are bounded to `MAX_ENVELOPE_BYTES` on the open file handle so a file
/// growing mid-read cannot bypass the cap; oversized sync snapshots are skipped
/// with a warning before decryption. Newer format versions (`TooNew`) fail loudly
/// per §2; corrupt or undecryptable peer files produce warnings while allowing
/// surviving readable peers to merge.
///
/// `PeerReadResult::total_peer_files` counts candidate peer sync snapshot files
/// seen in the sync folder (before read/decrypt/size-cap outcomes).
pub fn read_peer_envelopes(
    folder: &Path,
    self_device_id: &str,
    key: &SyncKey,
) -> Result<PeerReadResult, FolderError> {
    check_existing_sync_folder(folder)?;
    let entries = std::fs::read_dir(folder).map_err(|source| FolderError::Io {
        path: folder.to_path_buf(),
        source,
    })?;

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| FolderError::Io {
            path: folder.to_path_buf(),
            source,
        })?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(dev_id) = envelope::parse_envelope_filename(&name) else {
            continue;
        };
        if dev_id == self_device_id {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        candidates.push((name, path));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = PeerReadResult::default();
    for (name, path) in candidates {
        out.total_peer_files += 1;
        let bytes = match read_capped_snapshot(&path, MAX_ENVELOPE_BYTES) {
            Ok(Some(b)) => b,
            Ok(None) => {
                out.warnings.push(format!(
                    "ignored peer sync snapshot {name}: exceeds size limit of {MAX_ENVELOPE_BYTES} bytes (64 MiB maximum)"
                ));
                continue;
            }
            Err(err) => {
                out.warnings
                    .push(format!("could not read peer envelope {name}: {err}"));
                continue;
            }
        };
        match crypto::open_envelope(&bytes, key) {
            Ok(env) => {
                if env.device_id != name {
                    out.warnings.push(format!(
                        "ignored peer file {name}: inner device_id '{}' does not match filename",
                        env.device_id
                    ));
                    continue;
                }
                out.envelopes.push(env);
            }
            Err(EnvelopeError::TooNew { found, supported }) => {
                return Err(FolderError::TooNew {
                    file: name,
                    found,
                    supported,
                });
            }
            Err(EnvelopeError::DecryptFailed) => {
                out.decrypt_failed_count += 1;
                out.warnings.push(format!(
                    "could not decrypt peer envelope {name} (wrong sync key or corrupt file)"
                ));
            }
            Err(err) => {
                out.warnings
                    .push(format!("ignored corrupt peer envelope {name}: {err}"));
            }
        }
    }
    Ok(out)
}

/// Delete this device's own envelope file from `folder`. Returns `true` if a
/// file existed and was deleted, `false` if already absent.
pub fn delete_device_file(folder: &Path, device_id: &str) -> Result<bool, FolderError> {
    let filename = envelope::envelope_filename(device_id)?;
    let target = folder.join(filename);
    match std::fs::remove_file(&target) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(FolderError::Io {
            path: target,
            source,
        }),
    }
}

/// Read at most `max` bytes from `path` through the open file descriptor,
/// returning `Ok(None)` when the file holds more than `max` bytes.
///
/// Using `Read::take(max + 1)` on the opened `File` (rather than stat-then-read)
/// bounds bytes read even if another process grows the file after open, and
/// starting from a modest buffer avoids preallocating `max` up front.
fn read_capped_snapshot(path: &Path, max: u64) -> std::io::Result<Option<Vec<u8>>> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(64 * 1024);
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        Ok(None)
    } else {
        Ok(Some(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::envelope::ENVELOPE_FORMAT_VERSION;

    const DEV_SELF: &str = "cccccccccccccccccccccccccccccccc";
    const DEV_BIG: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const DEV_OK: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "tt-folder-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_envelope(device_id: &str) -> Envelope {
        Envelope {
            format_version: ENVELOPE_FORMAT_VERSION,
            device_id: device_id.to_string(),
            published_at: 1_700_000_000_000,
            merged_through: 1_699_999_000_000,
            compacted_through: 0,
            projects: Vec::new(),
            entries: Vec::new(),
            sources: Vec::new(),
            tombstones: Vec::new(),
        }
    }

    #[test]
    fn read_capped_snapshot_enforces_exact_boundary_without_large_allocation() {
        let dir = temp_dir("capped-helper");

        let exact = dir.join("exact");
        std::fs::write(&exact, vec![0x5au8; 100]).unwrap();
        let got = read_capped_snapshot(&exact, 100).unwrap().unwrap();
        assert_eq!(got.len(), 100);
        assert!(got.iter().all(|&b| b == 0x5a));

        let over = dir.join("over");
        std::fs::write(&over, vec![0x5au8; 101]).unwrap();
        assert!(read_capped_snapshot(&over, 100).unwrap().is_none());

        // Degenerate max = 0 boundary.
        let empty = dir.join("empty");
        std::fs::write(&empty, []).unwrap();
        assert_eq!(read_capped_snapshot(&empty, 0).unwrap(), Some(Vec::new()));
        std::fs::write(&empty, [0u8]).unwrap();
        assert!(read_capped_snapshot(&empty, 0).unwrap().is_none());

        // A 1 GiB sparse file with max = 1024 returns None immediately.
        let sparse = dir.join("sparse");
        let f = std::fs::File::create(&sparse).unwrap();
        f.set_len(1024 * 1024 * 1024).unwrap();
        drop(f);
        assert!(read_capped_snapshot(&sparse, 1024).unwrap().is_none());

        // Open failures surface as io::Error.
        let missing = dir.join("missing");
        assert_eq!(
            read_capped_snapshot(&missing, 100).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_sparse_snapshot_is_skipped_while_valid_peer_merges() {
        let dir = temp_dir("oversized-skip");
        let folder = ensure_sync_folder(&dir).unwrap();
        let key = SyncKey::generate().unwrap();

        // Oversized sparse sync snapshot whose leading bytes claim a newer wire
        // version: if the size cap failed to skip before decryption, opening it
        // would fail the whole batch with FolderError::TooNew.
        let big_name = envelope::envelope_filename(DEV_BIG).unwrap();
        let big_path = folder.join(&big_name);
        let mut big_file = std::fs::File::create(&big_path).unwrap();
        big_file.write_all(b"TTS1\x00\x02").unwrap();
        big_file.set_len(MAX_ENVELOPE_BYTES + 1).unwrap();
        drop(big_file);

        // A valid second peer sync snapshot sealed under the shared sync key.
        let ok_env = sample_envelope(DEV_OK);
        publish_envelope(&folder, &ok_env, &key).unwrap();

        // Non-envelope neighbour file must not count as a candidate peer file.
        std::fs::write(folder.join(".stfolder"), b"marker").unwrap();

        let out = read_peer_envelopes(&folder, DEV_SELF, &key).unwrap();
        assert_eq!(out.envelopes, vec![ok_env]);
        // Candidate peer files seen in the folder: both valid-filename peer files
        // count (oversized skipped + valid read), excluding non-envelope names.
        assert_eq!(out.total_peer_files, 2);
        assert_eq!(out.decrypt_failed_count, 0);
        assert_eq!(out.warnings.len(), 1);
        let warning = &out.warnings[0];
        assert!(warning.contains(&big_name), "warning names file: {warning}");
        assert!(
            warning.contains("size") && warning.contains("exceeds"),
            "warning names size limit: {warning}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exact_cap_snapshot_still_reads_and_fails_normal_decrypt_path() {
        let dir = temp_dir("exact-cap-read");
        let folder = ensure_sync_folder(&dir).unwrap();
        let key = SyncKey::generate().unwrap();

        // Sparse file of exactly MAX_ENVELOPE_BYTES starting with a valid magic
        // and current wire version: it must pass the size gate and fail inside
        // open_envelope (DecryptFailed), not the size-cap warning path.
        let at_cap_name = envelope::envelope_filename(DEV_BIG).unwrap();
        let at_cap_path = folder.join(&at_cap_name);
        let mut f = std::fs::File::create(&at_cap_path).unwrap();
        f.write_all(b"TTS1\x00\x01").unwrap();
        f.set_len(MAX_ENVELOPE_BYTES).unwrap();
        drop(f);

        let out = read_peer_envelopes(&folder, DEV_SELF, &key).unwrap();
        assert!(out.envelopes.is_empty());
        assert_eq!(out.total_peer_files, 1);
        assert_eq!(out.decrypt_failed_count, 1);
        assert_eq!(out.warnings.len(), 1);
        assert!(out.warnings[0].contains("could not decrypt peer envelope"));
        assert!(!out.warnings[0].contains("size limit"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
