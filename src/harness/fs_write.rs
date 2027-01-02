//! Filesystem write tools: edit (exact-string replace) and write_file.
//!
//! Safety: both tools write via tmp+rename and keep a timestamped backup of
//! the previous content under the app-data backups directory (bounded).

pub(crate) mod change_set;

use crate::harness::executor::read_bounded_strict_utf8;
use crate::harness::permission::{
    PathResolution, PermissionEngine, is_reparse_or_symlink, path_within_root, soft_canonicalize,
    verify_existing_path_within_roots,
};
use crate::harness::registry::PermLevel;
use crate::harness::registry::{Tool, ToolContext, ToolResult};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MAX_WRITE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_BACKUPS_PER_FILE: usize = 5;
const MAX_BACKUPS_TOTAL: usize = 128;
const MAX_BACKUP_BYTES_TOTAL: u64 = 64 * 1024 * 1024;
/// Max bytes of the current target copied into a safety backup during a
/// restore; larger files skip the safety backup instead of copying unbounded.
const MAX_SAFETY_BACKUP_BYTES: u64 = 8 * 1024 * 1024;

fn err(msg: &str) -> anyhow::Error {
    anyhow::anyhow!("{msg}")
}

/// Case-insensitive (Windows/NTFS) or strict (Unix) location equality that
/// tolerates case and separator noise but still distinguishes different
/// directories.
fn same_location(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    let na = a.to_string_lossy().replace('\\', "/");
    let nb = b.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        na.eq_ignore_ascii_case(&nb)
    } else {
        na == nb
    }
}

/// Re-verifies on the blocking thread that `path` — already canonicalized by
/// the permission engine when the call was approved — still resolves to the
/// same location. Defends against a symlink/junction swap race between
/// approval and the write itself.
pub(crate) fn verify_target_identity(path: &std::path::Path) -> anyhow::Result<()> {
    // soft_canonicalize resolves the deepest existing ancestor and reattaches
    // the missing suffix. Unlike checking only path.parent(), this also covers
    // a chain of not-yet-created directories and fails on dangling links or
    // unreadable ancestors instead of silently skipping verification.
    let resolved = soft_canonicalize(path).ok_or_else(|| {
        err(&format!(
            "cannot verify target identity: {}",
            path.display()
        ))
    })?;
    anyhow::ensure!(
        same_location(&resolved, path),
        "refusing to write {}: target resolved to {} (symlink/junction swap detected)",
        path.display(),
        resolved.display()
    );
    Ok(())
}

fn verify_content_unchanged(path: &Path, expected_hash: [u8; 32]) -> anyhow::Result<()> {
    let current = snapshot(path, false, false)?.ok_or_else(|| {
        err(&format!(
            "file disappeared before write: {}",
            path.display()
        ))
    })?;
    anyhow::ensure!(
        current.hash == expected_hash,
        "file content changed after approval: {}",
        path.display()
    );
    Ok(())
}

fn verify_new_file_absent(path: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        !path.try_exists()?,
        "file appeared before create: {}",
        path.display()
    );
    verify_target_identity(path)
}

/// App-data backups directory (never inside user workspaces).
fn backups_dir() -> std::path::PathBuf {
    crate::storage::data_dir().join("backups")
}

/// Stable FNV-1a 64-bit hash of the normalized path used to name backup files.
fn backup_stem(path: &std::path::Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    // NTFS is case-insensitive, but Unix case-distinct files must not share
    // retention or restore namespaces.
    let key = if cfg!(windows) {
        normalized.to_ascii_lowercase()
    } else {
        normalized
    };
    let mut h: u64 = 0xcbf29ce484222325;
    for b in key.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn prune_global_backups(dir: &Path, protected: &[&Path], max_count: usize, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf, u64)> = entries
        .flatten()
        .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("bak"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((
                meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
                entry.path(),
                meta.len(),
            ))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut count = files.len();
    let mut bytes = files.iter().map(|(_, _, len)| *len).sum::<u64>();
    for (_, path, len) in files {
        if count <= max_count && bytes <= max_bytes {
            break;
        }
        if protected.iter().any(|protected| *protected == path) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            count = count.saturating_sub(1);
            bytes = bytes.saturating_sub(len);
        }
    }
}

/// Save the exact bytes we inspected. Never overwrite an older backup, even
/// for two operations on the same file in one clock tick.
fn store_backup_file_retain(path: &Path, bytes: &[u8], retain: &[&Path]) -> Option<PathBuf> {
    let dir = backups_dir();
    std::fs::create_dir_all(&dir).ok()?;
    if is_reparse_or_symlink(&dir) {
        return None;
    }
    let stem = backup_stem(path);
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S-%9f");
    let bak = dir.join(format!(
        "{stem}-{stamp}-{}.bak",
        uuid::Uuid::new_v4().simple()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&bak).ok()?;
    if file.write_all(bytes).and_then(|_| file.sync_all()).is_err() {
        drop(file);
        let _ = std::fs::remove_file(&bak);
        return None;
    }
    drop(file);
    // Bound: keep newest MAX_BACKUPS_PER_FILE for this stem.
    let prefix = format!("{stem}-");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Some(bak);
    };
    let mut siblings: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect();
    siblings.sort();
    let excess = siblings.len().saturating_sub(MAX_BACKUPS_PER_FILE);
    for oldest in siblings
        .iter()
        .filter(|p| *p != &bak && !retain.contains(&p.as_path()))
        .take(excess)
    {
        let _ = std::fs::remove_file(oldest);
    }
    let mut protected = vec![bak.as_path()];
    protected.extend_from_slice(retain);
    prune_global_backups(&dir, &protected, MAX_BACKUPS_TOTAL, MAX_BACKUP_BYTES_TOTAL);
    Some(bak)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyIssue {
    Oversized,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreChange {
    Unchanged,
    Changed,
    Missing,
    Unknown,
}

/// One-shot consent binds both files and the exact safety warning shown.
#[derive(Debug)]
pub struct RestoreConfirmation {
    target: PathBuf,
    backup: PathBuf,
    current_hash: Option<[u8; 32]>,
    backup_hash: [u8; 32],
    pub safety: Option<SafetyIssue>,
}

#[derive(Debug)]
pub struct RestoreReview {
    pub confirmation: RestoreConfirmation,
    pub change: RestoreChange,
    pub diff: String,
    pub partial: bool,
}

#[derive(Debug)]
pub enum RestoreOutcome {
    Review(RestoreReview),
    Restored(Option<SafetyIssue>),
}

struct Snapshot {
    hash: [u8; 32],
    bytes: Vec<u8>,
    len: u64,
}

/// Keep at most the safety budget in memory. Even when only a prefix can
/// be shown, hash *all* bytes so a later edit cannot reuse the confirmation.
fn snapshot(path: &Path, backup: bool, keep_bytes: bool) -> anyhow::Result<Option<Snapshot>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if !backup && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(
        meta.is_file() && !is_reparse_or_symlink(path),
        "not a regular file"
    );
    let len = meta.len();
    anyhow::ensure!(
        !backup || len <= MAX_WRITE_BYTES,
        "backup exceeds 2 MB safety limit"
    );
    let mut file = std::fs::File::open(path)?.take(len.saturating_add(1));
    let mut hash = Sha256::new();
    let mut bytes = Vec::new();
    if keep_bytes {
        let keep = if len > MAX_SAFETY_BACKUP_BYTES {
            MAX_WRITE_BYTES + 1
        } else {
            len
        };
        bytes.reserve_exact(keep as usize);
        file.by_ref().take(keep).read_to_end(&mut bytes)?;
        hash.update(&bytes);
    }
    let mut rest = 0u64;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hash.update(&chunk[..n]);
        rest += n as u64;
    }
    let after = file.get_ref().metadata()?;
    anyhow::ensure!(
        bytes.len() as u64 + rest == len
            && after.len() == len
            && after.modified().ok() == meta.modified().ok(),
        "file changed during read"
    );
    Ok(Some(Snapshot {
        hash: hash.finalize().into(),
        bytes,
        len,
    }))
}

fn validate_restore_paths(
    engine: &PermissionEngine,
    target: &Path,
    backup: &Path,
) -> anyhow::Result<()> {
    let dir = backups_dir();
    let base = dunce::canonicalize(&dir)?;
    let name = backup
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    anyhow::ensure!(
        !is_reparse_or_symlink(&dir)
            && backup.parent() == Some(dir.as_path())
            && name.starts_with(&format!("{}-", backup_stem(target)))
            && name
                .strip_suffix(".bak")
                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
            && dunce::canonicalize(backup)? == base.join(name),
        "invalid backup path"
    );
    validate_restore_target(engine, target)
}

fn validate_restore_target(engine: &PermissionEngine, target: &Path) -> anyhow::Result<()> {
    let base = soft_canonicalize(&backups_dir()).ok_or_else(|| err("invalid backups directory"))?;
    let raw = target
        .to_str()
        .ok_or_else(|| err("invalid restore target"))?;
    anyhow::ensure!(
        target.is_absolute()
            && !path_within_root(target, &base)
            && matches!(engine.resolve_path(raw), PathResolution::Inside(p) if same_location(&p, target))
            && engine
                .roots()
                .iter()
                .any(|root| path_within_root(target, root))
            && ["read_file", "write_file"].iter().all(|tool| {
                engine.decide(tool, &serde_json::json!({ "path": raw }))
                    != crate::harness::Decision::Deny
            })
            && !is_reparse_or_symlink(target)
            && target
                .parent()
                .is_some_and(|p| p.is_dir() && !is_reparse_or_symlink(p)),
        "unsafe restore target"
    );
    Ok(())
}

/// Prefer a normal unified diff. Show a byte-exact excerpt at the first
/// difference for binary data, line endings and large replacements.
fn restore_diff(target: &Path, current: &[u8], saved: &[u8]) -> (String, bool) {
    if current == saved {
        return (String::new(), false);
    }
    if current.len() + saved.len() <= 64 * 1024
        && let (Ok(old), Ok(new)) = (std::str::from_utf8(current), std::str::from_utf8(saved))
        && !old.contains('\0')
        && !new.contains('\0')
        && let Some(diff) = preview_unified_diff(&target.to_string_lossy(), old, new)
    {
        return (diff, false);
    }
    let offset = current
        .iter()
        .zip(saved)
        .take_while(|(a, b)| a == b)
        .count();
    let excerpt = |bytes: &[u8]| {
        let chunk = &bytes[offset..bytes.len().min(offset + 512)];
        match std::str::from_utf8(chunk) {
            Ok(s) => s.escape_debug().to_string(),
            Err(_) => chunk.escape_ascii().to_string(),
        }
    };
    (
        format!("@@ {offset} @@\n-{}\n+{}", excerpt(current), excerpt(saved)),
        true,
    )
}

/// A first attempt can only overwrite a verified, unchanged file with a
/// successful safety copy. Otherwise return a preview, without modifying
/// the target. A failed safety copy after review needs separate consent.
pub fn restore_backup_file(
    engine: &PermissionEngine,
    target: &Path,
    backup: &Path,
    pre_write_hash: Option<[u8; 32]>,
    post_write_hash: Option<[u8; 32]>,
    require_preview: bool,
    confirmed: Option<RestoreConfirmation>,
) -> anyhow::Result<RestoreOutcome> {
    validate_restore_paths(engine, target, backup)?;
    let saved = snapshot(backup, true, true)?.expect("backup is required");
    anyhow::ensure!(
        pre_write_hash.is_none_or(|hash| hash == saved.hash),
        "backup changed"
    );
    let current = snapshot(target, false, true)?;
    let current_hash = current.as_ref().map(|s| s.hash);
    if let Some(consent) = &confirmed {
        anyhow::ensure!(
            consent.target == target
                && consent.backup == backup
                && consent.current_hash == current_hash
                && consent.backup_hash == saved.hash,
            "restore preview is stale"
        );
    }
    let change = match (current_hash, post_write_hash) {
        (None, _) => RestoreChange::Missing,
        (_, None) => RestoreChange::Unknown,
        (Some(now), Some(expected)) if now != expected => RestoreChange::Changed,
        _ => RestoreChange::Unchanged,
    };
    let mut safety = None;
    let mut needs_review =
        confirmed.is_none() && (require_preview || change != RestoreChange::Unchanged);
    if let Some(now) = &current {
        if now.len > MAX_SAFETY_BACKUP_BYTES {
            safety = Some(SafetyIssue::Oversized);
        } else if !needs_review && store_backup_file_retain(target, &now.bytes, &[backup]).is_none()
        {
            safety = Some(SafetyIssue::Failed);
        }
        needs_review |= safety.is_some() && confirmed.as_ref().and_then(|c| c.safety) != safety;
    }
    if needs_review {
        let (diff, partial) = restore_diff(
            target,
            current.as_ref().map_or(&[], |s| s.bytes.as_slice()),
            &saved.bytes,
        );
        return Ok(RestoreOutcome::Review(RestoreReview {
            confirmation: RestoreConfirmation {
                target: target.to_owned(),
                backup: backup.to_owned(),
                current_hash,
                backup_hash: saved.hash,
                safety,
            },
            change,
            diff,
            partial,
        }));
    }

    // Recheck immediately before each rename, after the safety copy, temp
    // file sync, and any Windows lock retry. Never reuse a stale preview.
    atomic_write(target, &saved.bytes, || {
        validate_restore_paths(engine, target, backup)?;
        anyhow::ensure!(
            snapshot(backup, true, false)?.map(|s| s.hash) == Some(saved.hash)
                && snapshot(target, false, false)?.map(|s| s.hash) == current_hash,
            "file changed before restore"
        );
        Ok(())
    })?;
    Ok(RestoreOutcome::Restored(safety))
}

fn remove_tmp_file(tmp: &Path) {
    #[cfg(windows)]
    if let Ok(meta) = std::fs::symlink_metadata(tmp) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(tmp, perms);
        }
    }
    let _ = std::fs::remove_file(tmp);
}

fn atomic_write(
    path: &Path,
    content: &[u8],
    before_rename: impl Fn() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    // Verify before create_dir_all or temp-file creation as well as before
    // rename. Otherwise a swapped parent could receive the temp write outside
    // the approved root even though the later rename check fails.
    verify_target_identity(path)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let existing_perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp_name = format!(".{file_name}.utter-tmp-{}", uuid::Uuid::new_v4().simple());
    let tmp = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(tmp_name),
        _ => std::path::PathBuf::from(tmp_name),
    };

    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(content)?;
        f.sync_all()?;
        if let Some(perms) = existing_perms {
            let _ = std::fs::set_permissions(&tmp, perms);
        }
        Ok(())
    })();
    if let Err(e) = write_res {
        remove_tmp_file(&tmp);
        return Err(err(&format!("write failed: {e}")));
    }

    // Brief retry loop for transient Windows AV/indexer file locks.
    let mut last_err = None;
    for attempt in 0..4 {
        if let Err(e) = before_rename() {
            remove_tmp_file(&tmp);
            return Err(e);
        }
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 3 {
                    std::thread::sleep(std::time::Duration::from_millis(25 * (attempt + 1)));
                }
            }
        }
    }
    remove_tmp_file(&tmp);
    Err(err(&format!(
        "rename failed: {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    )))
}

enum DiffResult {
    Diff(String),
    NoLineDiff,
    TooLarge,
}

/// Computes a unified diff preview for UI approval cards.
pub(crate) fn preview_unified_diff(path: &str, old: &str, new: &str) -> Option<String> {
    match compute_unified_diff(path, old, new) {
        DiffResult::Diff(d) => Some(d),
        _ => None,
    }
}

fn compute_unified_diff(path: &str, old: &str, new: &str) -> DiffResult {
    const MAX_DIFF_SPAN: usize = 2000;
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    // Trim shared prefix and suffix so typical edits run in microseconds and KB of RAM.
    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (min_len - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    if old_mid.is_empty() && new_mid.is_empty() {
        return DiffResult::NoLineDiff;
    }
    if old_mid.len() > MAX_DIFF_SPAN || new_mid.len() > MAX_DIFF_SPAN {
        return DiffResult::TooLarge;
    }

    // Flat LCS table (single allocation, u32 cells).
    let n = old_mid.len();
    let m = new_mid.len();
    let stride = m + 1;
    let mut lcs = vec![0u32; (n + 1) * stride];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * stride + j] = if old_mid[i] == new_mid[j] {
                lcs[(i + 1) * stride + (j + 1)] + 1
            } else {
                lcs[(i + 1) * stride + j].max(lcs[i * stride + (j + 1)])
            };
        }
    }

    enum Op<'a> {
        Ctx(&'a str),
        Del(&'a str),
        Add(&'a str),
    }

    const CTX: usize = 3;
    let mut ops: Vec<Op> = Vec::with_capacity(old_mid.len() + new_mid.len() + CTX * 2);
    let ctx_prefix_start = prefix.saturating_sub(CTX);
    for line in &old_lines[ctx_prefix_start..prefix] {
        ops.push(Op::Ctx(line));
    }
    let (mut i, mut j) = (0usize, 0usize);
    while i < n || j < m {
        if i < n && j < m && old_mid[i] == new_mid[j] {
            ops.push(Op::Ctx(old_mid[i]));
            i += 1;
            j += 1;
        } else {
            let del = i < n && (j == m || lcs[(i + 1) * stride + j] >= lcs[i * stride + (j + 1)]);
            if del {
                ops.push(Op::Del(old_mid[i]));
                i += 1;
            } else {
                ops.push(Op::Add(new_mid[j]));
                j += 1;
            }
        }
    }
    let suffix_start = old_lines.len() - suffix;
    let ctx_suffix_end = (suffix_start + CTX).min(old_lines.len());
    for line in &old_lines[suffix_start..ctx_suffix_end] {
        ops.push(Op::Ctx(line));
    }

    let interesting: Vec<bool> = ops
        .iter()
        .enumerate()
        .map(|(k, op)| match op {
            Op::Ctx(_) => (0..=CTX).any(|d| {
                ops.get(k.saturating_sub(d))
                    .is_some_and(|o| !matches!(o, Op::Ctx(_)))
                    || ops
                        .get((k + d).min(ops.len().saturating_sub(1)))
                        .is_some_and(|o| !matches!(o, Op::Ctx(_)))
            }),
            _ => true,
        })
        .collect();

    let mut old_pos = vec![0usize; ops.len() + 1];
    let mut new_pos = vec![0usize; ops.len() + 1];
    for (k, op) in ops.iter().enumerate() {
        old_pos[k + 1] = old_pos[k] + usize::from(matches!(op, Op::Ctx(_) | Op::Del(_)));
        new_pos[k + 1] = new_pos[k] + usize::from(matches!(op, Op::Ctx(_) | Op::Add(_)));
    }

    let mut out = format!("--- {path}\n+++ {path}\n");
    let mut k = 0usize;
    while k < ops.len() {
        if !interesting[k] {
            k += 1;
            continue;
        }
        let start = k;
        while k < ops.len() && interesting[k] {
            k += 1;
        }
        let mut body = String::new();
        for op in &ops[start..k] {
            match op {
                Op::Ctx(t) => body.push_str(&format!(" {t}\n")),
                Op::Del(t) => body.push_str(&format!("-{t}\n")),
                Op::Add(t) => body.push_str(&format!("+{t}\n")),
            }
        }
        let old_count = ops[start..k]
            .iter()
            .filter(|o| matches!(o, Op::Ctx(_) | Op::Del(_)))
            .count();
        let new_count = ops[start..k]
            .iter()
            .filter(|o| matches!(o, Op::Ctx(_) | Op::Add(_)))
            .count();
        let old_start = ctx_prefix_start + old_pos[start] + 1;
        let new_start = ctx_prefix_start + new_pos[start] + 1;
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n{body}"
        ));
    }
    DiffResult::Diff(out)
}

fn resolve_write_path(raw: &str, ctx: &ToolContext) -> std::path::PathBuf {
    let p = std::path::Path::new(raw.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(root) = ctx.roots.first() {
        root.join(p)
    } else {
        p.to_path_buf()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineEnding {
    Lf,
    Crlf,
}

fn count_line_endings(text: &str) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut crlf = 0usize;
    let mut lf_only = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf_only += 1;
            }
        }
    }
    (crlf, lf_only)
}

/// Strips `\r` bytes that immediately precede `\n` (leaving lone `\r` intact).
fn strip_crlf_to_lf(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("removing CR before LF preserves valid UTF-8")
}

/// Converts `\r\n` pairs to `\n` (leaving lone `\r` intact) and returns a
/// mapping from every byte offset in the LF string (including EOF) back to the
/// exact original byte offset in `text`.
fn normalize_crlf_to_lf(text: &str) -> (String, Vec<u32>) {
    debug_assert!(text.len() <= u32::MAX as usize);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut orig_offsets = Vec::with_capacity(bytes.len() + 1);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            orig_offsets.push(i as u32);
            out.push(b'\n');
            i += 2;
        } else {
            orig_offsets.push(i as u32);
            out.push(bytes[i]);
            i += 1;
        }
    }
    orig_offsets.push(bytes.len() as u32);
    let lf = String::from_utf8(out).expect("removing CR before LF preserves valid UTF-8");
    (lf, orig_offsets)
}

/// Chooses the line-ending style to use when splicing a caller-provided LF
/// replacement into `text[span_start..span_end]`.
fn line_ending_for_span(
    text: &str,
    span_start: usize,
    span_end: usize,
    file_default: LineEnding,
) -> LineEnding {
    let slice = &text[span_start..span_end];
    let (span_crlf, span_lf) = count_line_endings(slice);
    if span_crlf > 0 && span_lf == 0 {
        return LineEnding::Crlf;
    }
    if span_lf > 0 && span_crlf == 0 {
        return LineEnding::Lf;
    }
    if span_crlf > 0 && span_lf > 0 {
        return if span_crlf >= span_lf {
            LineEnding::Crlf
        } else {
            LineEnding::Lf
        };
    }
    // Single-line match: inspect the newline ending this line before falling
    // back to the file's dominant convention.
    let bytes = text.as_bytes();
    if let Some(rel_nl) = bytes[span_end..].iter().position(|&b| b == b'\n') {
        let abs_nl = span_end + rel_nl;
        if abs_nl > 0 && bytes[abs_nl - 1] == b'\r' {
            return LineEnding::Crlf;
        }
        return LineEnding::Lf;
    }
    file_default
}

/// Finds non-overlapping original byte spans matching `old` in `text`.
/// When the caller did not specify explicit `\r` characters and the file
/// contains CRLF endings, matches against a CRLF-normalized view so edits
/// based on `read_file` output match CRLF files losslessly and still detect
/// ambiguity across mixed LF/CRLF regions.
fn find_edit_spans(
    text: &str,
    old: &str,
    explicit_cr: bool,
    file_crlf: usize,
) -> Vec<(usize, usize)> {
    // A pattern without `\n` (and without `\r`) can never span a `\r\n`
    // boundary, so direct matching is exact and avoids allocating a normalized
    // copy + offset table on single-line edits of CRLF files.
    if explicit_cr || file_crlf == 0 || !old.contains('\n') {
        text.match_indices(old)
            .map(|(start, m)| (start, start + m.len()))
            .collect()
    } else {
        let (lf_text, orig_offsets) = normalize_crlf_to_lf(text);
        lf_text
            .match_indices(old)
            .map(|(start, m)| {
                (
                    orig_offsets[start] as usize,
                    orig_offsets[start + m.len()] as usize,
                )
            })
            .collect()
    }
}

fn line_ending_mismatch_note(
    text: &str,
    old: &str,
    file_crlf: usize,
    file_lf: usize,
    explicit_cr: bool,
) -> &'static str {
    if explicit_cr {
        if old.len() <= text.len().saturating_mul(2) {
            let lf_old = strip_crlf_to_lf(old);
            if !lf_old.is_empty() && strip_crlf_to_lf(text).contains(&lf_old) {
                return match (file_crlf, file_lf) {
                    (0, lf) if lf > 0 => {
                        " (line-ending mismatch: file uses LF `\\n`, not CRLF `\\r\\n`)"
                    }
                    (crlf, 0) if crlf > 0 => {
                        " (line-ending mismatch: file uses CRLF `\\r\\n`; omit `\\r` in old_string/new_string to match and preserve CRLF automatically)"
                    }
                    (crlf, lf) if crlf > 0 && lf > 0 => {
                        " (line-ending mismatch: file mixes CRLF `\\r\\n` and LF `\\n` line endings)"
                    }
                    _ => "",
                };
            }
        }
        return "";
    }
    if file_crlf == 0
        && file_lf == 0
        && text.contains('\r')
        && old.contains('\n')
        && old.len() <= text.len()
        && text.replace('\r', "\n").contains(old)
    {
        return " (line-ending mismatch: file uses CR `\\r` line endings)";
    }
    ""
}

/// Returns the 1-based starting line numbers for up to `max_items` sorted byte spans.
fn match_line_numbers(text: &str, spans: &[(usize, usize)], max_items: usize) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut lines = Vec::with_capacity(spans.len().min(max_items));
    let mut line = 1usize;
    let mut cursor = 0usize;
    for &(start, _) in spans.iter().take(max_items) {
        let clamped = start.min(bytes.len());
        line += bytes[cursor..clamped]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        cursor = clamped;
        lines.push(line);
    }
    lines
}

pub struct EditTool;

impl Tool for EditTool {
    fn name(&self) -> &'static str {
        "edit"
    }

    fn description(&self) -> &'static str {
        "Edit a file by replacing an exact string match (old_string -> new_string), automatically preserving CRLF/LF line endings. Fails with match line numbers when ambiguous or nearby candidates when not found. Set replace_all to replace every occurrence."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Write
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path (workspace-relative or absolute)" },
                "old_string": { "type": "string", "description": "Exact text to find (must be unique unless replace_all)" },
                "new_string": { "type": "string", "description": "Replacement text" },
                "replace_all": { "type": "boolean", "description": "Replace every occurrence (default false)" }
            },
            "required": ["path", "old_string", "new_string"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(result) = ctx.interruption_result("edit") {
            return Ok(result);
        }
        let path_s = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing path"))?;
        let old = args
            .get("old_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing old_string"))?;
        let new = args
            .get("new_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing new_string"))?;
        let replace_all = args
            .get("replace_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if old.is_empty() {
            return Ok(ToolResult::err("old_string must not be empty"));
        }
        if old == new {
            return Ok(ToolResult::err("old_string and new_string are identical"));
        }
        let path = resolve_write_path(path_s, ctx);
        verify_target_identity(&path)?;
        let path = verify_existing_path_within_roots(&path, &ctx.roots)?;
        let (text, truncated) = read_bounded_strict_utf8(&path, MAX_WRITE_BYTES)
            .map_err(|e| err(&format!("cannot read {}: {e}", path.display())))?;
        if truncated {
            return Ok(ToolResult::err("file is too large to edit safely (>2 MB)"));
        }
        if let Some(result) = ctx.interruption_result("edit") {
            return Ok(result);
        }
        let explicit_cr = old.contains('\r') || new.contains('\r');
        let (file_crlf, file_lf) = count_line_endings(&text);
        let spans = find_edit_spans(&text, old, explicit_cr, file_crlf);
        let count = spans.len();
        if count == 0 {
            let line_ending_note =
                line_ending_mismatch_note(&text, old, file_crlf, file_lf, explicit_cr);
            let hint = match nearest_candidates_with_ctx(&text, old, Some(ctx)) {
                Ok(hint) => hint,
                Err(interrupted) => return Ok(*interrupted),
            };
            let suffix = if hint.is_empty() {
                String::new()
            } else {
                format!(" {hint}")
            };
            return Ok(ToolResult::err(format!(
                "old_string not found in {}{line_ending_note}.{suffix}",
                path.display()
            )));
        }
        if count > 1 && !replace_all {
            const MAX_REPORTED_MATCH_LINES: usize = 10;
            let line_nums = match_line_numbers(&text, &spans, MAX_REPORTED_MATCH_LINES);
            let mut line_list = line_nums
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            if count > MAX_REPORTED_MATCH_LINES {
                line_list.push_str(", …");
            }
            return Ok(ToolResult::err(format!(
                "old_string occurs {count} times (lines {line_list}); add more context to make it unique or set replace_all"
            )));
        }
        let target_spans: &[(usize, usize)] = if replace_all { &spans } else { &spans[..1] };
        let replacements = target_spans.len();
        let file_default = if file_crlf > 0 && file_crlf >= file_lf {
            LineEnding::Crlf
        } else {
            LineEnding::Lf
        };
        let new_lf_count = if explicit_cr {
            0
        } else {
            new.bytes().filter(|&b| b == b'\n').count()
        };
        let new_crlf_len = new.len().saturating_add(new_lf_count);
        let needs_adaptation = !explicit_cr && new_lf_count > 0;
        let mut span_endings = Vec::with_capacity(if needs_adaptation { replacements } else { 0 });
        let mut any_crlf = false;
        let mut removed_bytes = 0u64;
        let mut added_bytes = 0u64;
        for &(start, end) in target_spans {
            let rep_len = if needs_adaptation {
                let ending = line_ending_for_span(&text, start, end, file_default);
                span_endings.push(ending);
                if ending == LineEnding::Crlf {
                    any_crlf = true;
                    new_crlf_len
                } else {
                    new.len()
                }
            } else {
                new.len()
            };
            removed_bytes = removed_bytes.saturating_add((end - start) as u64);
            added_bytes = added_bytes.saturating_add(rep_len as u64);
            // `final_len >= added_bytes` always holds since `removed_bytes <= text.len()`,
            // so reject oversized results before allocating any expanded replacement string.
            if added_bytes > MAX_WRITE_BYTES {
                return Ok(ToolResult::err(
                    "resulting file would exceed 2 MB safety limit",
                ));
            }
        }
        let final_len = (text.len() as u64)
            .saturating_sub(removed_bytes)
            .saturating_add(added_bytes);
        if final_len > MAX_WRITE_BYTES {
            return Ok(ToolResult::err(
                "resulting file would exceed 2 MB safety limit",
            ));
        }
        let crlf_new = any_crlf.then(|| new.replace('\n', "\r\n"));
        let mut updated = String::with_capacity(final_len as usize);
        let mut cursor = 0usize;
        for (idx, &(start, end)) in target_spans.iter().enumerate() {
            updated.push_str(&text[cursor..start]);
            let replacement = if needs_adaptation && span_endings[idx] == LineEnding::Crlf {
                crlf_new.as_deref().unwrap_or(new)
            } else {
                new
            };
            updated.push_str(replacement);
            cursor = end;
        }
        updated.push_str(&text[cursor..]);
        debug_assert_eq!(updated.len() as u64, final_len);
        let diff = match compute_unified_diff(&path.display().to_string(), &text, &updated) {
            DiffResult::Diff(d) => d,
            DiffResult::NoLineDiff => "(line-ending or trailing-newline change only)".into(),
            DiffResult::TooLarge => "(diff too large to render)".into(),
        };
        // Re-verify both identity and the exact approved content right before
        // writing. A path check alone could overwrite an external edit with a
        // stale diff and a stale backup.
        let expected_hash: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        verify_target_identity(&path)?;
        verify_content_unchanged(&path, expected_hash)?;
        ctx.ensure_active("edit")?;
        let backup_opt = store_backup_file_retain(&path, text.as_bytes(), &[]);
        atomic_write(&path, updated.as_bytes(), || {
            ctx.ensure_active("edit")?;
            verify_target_identity(&path)?;
            verify_content_unchanged(&path, expected_hash)
        })?;
        let suffix = if backup_opt.is_some() {
            "; a backup was kept"
        } else {
            ""
        };
        let res = ToolResult::ok(format!(
            "edited {} ({} replacement{}){suffix}",
            path.display(),
            replacements,
            if replacements > 1 { "s" } else { "" },
        ))
        .with_summary(format!(
            "{} replacement{}",
            replacements,
            if replacements > 1 { "s" } else { "" }
        ))
        .with_diff(diff);
        Ok(res.with_write(
            &path,
            backup_opt,
            Some(expected_hash),
            Sha256::digest(updated.as_bytes()).into(),
        ))
    }
}

const MAX_NORM_CHARS: usize = 200;
const MAX_TOKEN_SCAN_CHARS: usize = 512;
const MAX_TOKENS_PER_LINE: usize = 32;
const MAX_CANDIDATE_EXCERPT_CHARS: usize = 160;
const MAX_TARGET_SAMPLE_LINES: usize = 64;
const MAX_ANCHORS: usize = 3;
const MIN_SECONDARY_ANCHOR_CHARS: usize = 4;
const MAX_PER_ANCHOR_CANDIDATES: usize = 128;
const CANCEL_CHECK_INTERVAL: usize = 2048;

fn normalize_for_match_into(s: &str, out: &mut String) -> usize {
    out.clear();
    let mut count = 0usize;
    for ch in s.chars() {
        if !ch.is_whitespace() {
            out.push(ch.to_ascii_lowercase());
            count += 1;
            if count >= MAX_NORM_CHARS {
                break;
            }
        }
    }
    count
}

fn normalize_for_match(s: &str) -> (String, usize) {
    let mut out = String::with_capacity(s.len().min(MAX_NORM_CHARS));
    let count = normalize_for_match_into(s, &mut out);
    (out, count)
}

fn extract_match_token_hashes_into(s: &str, out: &mut Vec<(u64, u16)>) {
    out.clear();
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let mut len = 0u16;
    let mut buf = [0u8; 4];
    for ch in s.chars().take(MAX_TOKEN_SCAN_CHARS) {
        if ch.is_alphanumeric() || ch == '_' {
            let lowered = ch.to_ascii_lowercase();
            for &b in lowered.encode_utf8(&mut buf).as_bytes() {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(FNV_PRIME);
            }
            len = len.saturating_add(1);
        } else if len > 0 {
            if len >= 2 {
                out.push((hash, len));
                if out.len() >= MAX_TOKENS_PER_LINE {
                    len = 0;
                    break;
                }
            }
            hash = FNV_OFFSET;
            len = 0;
        }
    }
    if len >= 2 && out.len() < MAX_TOKENS_PER_LINE {
        out.push((hash, len));
    }
    out.sort_unstable();
    out.dedup();
}

fn token_dice_permille(a: &[(u64, u16)], b: &[(u64, u16)]) -> Option<usize> {
    if a.len() < 2 || b.len() < 2 {
        return None;
    }
    let (mut i, mut j) = (0usize, 0usize);
    let mut shared = 0usize;
    let mut has_informative = false;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Equal => {
                shared += 1;
                if a[i].1 >= 3 {
                    has_informative = true;
                }
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    if shared < 2 || !has_informative {
        return None;
    }
    let permille = (2000 * shared) / (a.len() + b.len());
    (permille >= 550).then_some(permille)
}

fn fill_sorted_char_bigrams(s: &str, out: &mut Vec<u64>) {
    out.clear();
    let mut chars = s.chars();
    let Some(mut prev) = chars.next() else {
        return;
    };
    for ch in chars {
        out.push(((prev as u64) << 32) | (ch as u64));
        prev = ch;
    }
    out.sort_unstable();
}

fn bigram_dice_permille(a: &[u64], b: &[u64]) -> Option<usize> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let (mut i, mut j) = (0usize, 0usize);
    let mut shared = 0usize;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    let permille = (2000 * shared) / (a.len() + b.len());
    (permille >= 650).then_some(permille)
}

fn truncate_excerpt(line: &str, max_chars: usize) -> std::borrow::Cow<'_, str> {
    match line.char_indices().nth(max_chars) {
        Some((idx, _)) => std::borrow::Cow::Owned(format!("{}…", &line[..idx])),
        None => std::borrow::Cow::Borrowed(line),
    }
}

struct MatchAnchor {
    offset: usize,
    norm: String,
    norm_chars: usize,
    token_hashes: Vec<(u64, u16)>,
    bigrams: Vec<u64>,
    /// For ASCII anchors with bigrams: `(byte, count)` pairs used as an exact
    /// O(len) upper bound on shared bigrams to skip sorting non-matching lines.
    ascii_hist: Vec<(u8, u8)>,
}

/// Suggests up to 3 nearby lines when an exact match fails.
/// Picks up to 3 distinct informative anchor lines from `target` so paraphrased
/// or highly duplicated single lines don't hide a matching multi-line block,
/// scores candidates via normalized exact/substring, token Dice, and
/// character-bigram similarity with reused scratch buffers, and reranks using
/// surrounding lines for multi-line targets.
fn nearest_candidates_with_ctx(
    text: &str,
    target: &str,
    ctx: Option<&ToolContext>,
) -> Result<String, Box<ToolResult>> {
    let target_lines: Vec<&str> = target.lines().collect();
    let sample_indices: Vec<usize> = if target_lines.len() <= MAX_TARGET_SAMPLE_LINES {
        (0..target_lines.len()).collect()
    } else {
        let half = MAX_TARGET_SAMPLE_LINES / 2;
        (0..half)
            .chain((target_lines.len() - half)..target_lines.len())
            .collect()
    };
    let target_norms: Vec<(usize, String, usize)> = sample_indices
        .into_iter()
        .map(|offset| {
            let (norm, chars) = normalize_for_match(target_lines[offset]);
            (offset, norm, chars)
        })
        .collect();

    // Rank sampled non-empty lines by normalized char count descending (tie-break earliest).
    let mut ranked_anchors: Vec<usize> = target_norms
        .iter()
        .enumerate()
        .filter(|(_, (_, norm, _))| !norm.is_empty())
        .map(|(idx, _)| idx)
        .collect();
    if ranked_anchors.is_empty() {
        return Ok(String::new());
    }
    ranked_anchors.sort_by(|&a, &b| {
        target_norms[b]
            .2
            .cmp(&target_norms[a].2)
            .then_with(|| target_norms[a].0.cmp(&target_norms[b].0))
    });

    let mut anchors: Vec<MatchAnchor> = Vec::with_capacity(MAX_ANCHORS);
    for idx in ranked_anchors {
        let (offset, ref norm, norm_chars) = target_norms[idx];
        if !anchors.is_empty() && norm_chars < MIN_SECONDARY_ANCHOR_CHARS {
            break;
        }
        if anchors.iter().any(|a| a.norm == *norm) {
            continue;
        }
        let mut token_hashes = Vec::new();
        extract_match_token_hashes_into(target_lines[offset], &mut token_hashes);
        let mut bigrams = Vec::new();
        let mut ascii_hist = Vec::new();
        if norm_chars >= 6 {
            fill_sorted_char_bigrams(norm, &mut bigrams);
            if norm.is_ascii() {
                let mut counts = [0u8; 128];
                for &b in norm.as_bytes() {
                    counts[b as usize] = counts[b as usize].saturating_add(1);
                }
                for (b, &cnt) in counts.iter().enumerate() {
                    if cnt > 0 {
                        ascii_hist.push((b as u8, cnt));
                    }
                }
            }
        }
        anchors.push(MatchAnchor {
            offset,
            norm: norm.clone(),
            norm_chars,
            token_hashes,
            bigrams,
            ascii_hist,
        });
        if anchors.len() >= MAX_ANCHORS {
            break;
        }
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut per_anchor: Vec<Vec<(usize, usize)>> = vec![Vec::new(); anchors.len()];
    let mut exact_counts: Vec<usize> = vec![0; anchors.len()];

    let mut line_norm = String::with_capacity(MAX_NORM_CHARS);
    let mut line_tokens: Vec<(u64, u16)> = Vec::with_capacity(MAX_TOKENS_PER_LINE);
    let mut line_bigrams: Vec<u64> = Vec::with_capacity(MAX_NORM_CHARS);

    for (i, line) in lines.iter().enumerate() {
        if i % CANCEL_CHECK_INTERVAL == 0
            && let Some(ctx) = ctx
            && let Some(interrupted) = ctx.interruption_result("edit")
        {
            return Err(Box::new(interrupted));
        }
        if exact_counts.iter().all(|&c| c >= MAX_PER_ANCHOR_CANDIDATES) {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_norm_chars = normalize_for_match_into(trimmed, &mut line_norm);
        if line_norm_chars == 0 {
            continue;
        }

        let mut tokens_ready = false;
        let mut bigrams_ready = false;
        let mut ascii_counts: Option<[u8; 128]> = None;

        for (a_idx, anchor) in anchors.iter().enumerate() {
            if exact_counts[a_idx] >= MAX_PER_ANCHOR_CANDIDATES {
                continue;
            }
            let score = if line_norm == anchor.norm {
                exact_counts[a_idx] += 1;
                1000 + anchor.norm_chars
            } else if line_norm.contains(anchor.norm.as_str()) {
                600 + anchor.norm_chars
            } else if line_norm_chars >= 3 && anchor.norm.contains(line_norm.as_str()) {
                400 + line_norm_chars
            } else {
                let tok_sim = if anchor.token_hashes.len() >= 2 {
                    if !tokens_ready {
                        extract_match_token_hashes_into(trimmed, &mut line_tokens);
                        tokens_ready = true;
                    }
                    token_dice_permille(&anchor.token_hashes, &line_tokens)
                } else {
                    None
                };
                let bg_sim = if !anchor.bigrams.is_empty()
                    && line_norm_chars >= 6
                    && line_norm_chars * 2 >= anchor.norm_chars
                    && anchor.norm_chars * 2 >= line_norm_chars
                {
                    let can_reach_threshold =
                        if !anchor.ascii_hist.is_empty() && line_norm.is_ascii() {
                            let counts = ascii_counts.get_or_insert_with(|| {
                                let mut c = [0u8; 128];
                                for &b in line_norm.as_bytes() {
                                    c[b as usize] = c[b as usize].saturating_add(1);
                                }
                                c
                            });
                            let mut upper_shared = 0usize;
                            for &(b, a_cnt) in &anchor.ascii_hist {
                                upper_shared += a_cnt.min(counts[b as usize]) as usize;
                            }
                            let total_bg = anchor.bigrams.len() + (line_norm_chars - 1);
                            2000 * upper_shared >= 650 * total_bg
                        } else {
                            true
                        };
                    if can_reach_threshold {
                        if !bigrams_ready {
                            fill_sorted_char_bigrams(&line_norm, &mut line_bigrams);
                            bigrams_ready = true;
                        }
                        bigram_dice_permille(&anchor.bigrams, &line_bigrams)
                    } else {
                        None
                    }
                } else {
                    None
                };
                match tok_sim.max(bg_sim) {
                    Some(sim) => 100 + sim / 4,
                    None => 0,
                }
            };
            if score > 0 {
                per_anchor[a_idx].push((score, i));
            }
        }
    }

    // Collect top candidates per anchor (preserving rarer anchors even when the
    // primary anchor matched >128 times earlier in the file).
    let mut combined: Vec<(usize, usize, usize)> = Vec::new();
    for (a_idx, mut list) in per_anchor.into_iter().enumerate() {
        list.sort_by(|x, y| y.0.cmp(&x.0).then_with(|| x.1.cmp(&y.1)));
        list.truncate(MAX_PER_ANCHOR_CANDIDATES);
        let offset = anchors[a_idx].offset;
        for (score, line_idx) in list {
            combined.push((score, line_idx, offset));
        }
    }

    // For multi-line targets, reward candidates whose neighboring lines also match.
    if target_lines.len() > 1 && combined.len() > 1 {
        for (score, line_idx, anchor_offset) in &mut combined {
            let mut neighbor_hits = 0usize;
            for (k, t_norm, _) in &target_norms {
                if *k == *anchor_offset || t_norm.is_empty() {
                    continue;
                }
                let Some(file_idx) = (*line_idx + *k).checked_sub(*anchor_offset) else {
                    continue;
                };
                if let Some(file_line) = lines.get(file_idx) {
                    normalize_for_match_into(file_line, &mut line_norm);
                    if line_norm == *t_norm {
                        neighbor_hits += 1;
                    }
                }
            }
            *score = score.saturating_add(neighbor_hits * 250);
        }
    }

    combined.sort_by(|x, y| y.0.cmp(&x.0).then_with(|| x.1.cmp(&y.1)));

    let mut hits: Vec<String> = Vec::with_capacity(3);
    let mut seen_blocks: Vec<isize> = Vec::with_capacity(3);
    let mut seen_lines: Vec<usize> = Vec::with_capacity(3);
    for (_, line_idx, anchor_offset) in combined {
        if seen_lines.contains(&line_idx) {
            continue;
        }
        let block_start = line_idx as isize - anchor_offset as isize;
        if target_lines.len() > 1 && seen_blocks.contains(&block_start) {
            continue;
        }
        seen_lines.push(line_idx);
        seen_blocks.push(block_start);
        let excerpt = truncate_excerpt(lines[line_idx].trim(), MAX_CANDIDATE_EXCERPT_CHARS);
        hits.push(format!("line {}: {excerpt}", line_idx + 1));
        if hits.len() >= 3 {
            break;
        }
    }

    if hits.is_empty() {
        Ok("No similar lines found; re-read the file to see current content.".to_string())
    } else {
        Ok(format!("Did you mean:\n{}", hits.join("\n")))
    }
}

#[cfg(test)]
fn nearest_candidates(text: &str, target: &str) -> String {
    nearest_candidates_with_ctx(text, target, None).unwrap_or_default()
}

pub struct WriteFileTool;

impl Tool for WriteFileTool {
    fn name(&self) -> &'static str {
        "write_file"
    }

    fn description(&self) -> &'static str {
        "Create or overwrite a file with the given content. Existing content is backed up first."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Write
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path (workspace-relative or absolute)" },
                "content": { "type": "string", "description": "Full file content" }
            },
            "required": ["path", "content"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(result) = ctx.interruption_result("write_file") {
            return Ok(result);
        }
        let path_s = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing path"))?;
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing content"))?;
        if content.len() as u64 > MAX_WRITE_BYTES {
            return Ok(ToolResult::err(
                "content exceeds 2 MB safety limit for write_file",
            ));
        }
        let path = resolve_write_path(path_s, ctx);
        let existed = std::fs::symlink_metadata(&path).is_ok();
        if existed {
            verify_target_identity(&path)?;
            let path = verify_existing_path_within_roots(&path, &ctx.roots)?;
            let (old, truncated) = read_bounded_strict_utf8(&path, MAX_WRITE_BYTES)
                .map_err(|e| err(&format!("cannot read existing file: {e}")))?;
            if truncated {
                return Ok(ToolResult::err(
                    "existing file is too large to replace safely (>2 MB)",
                ));
            }
            if old == content {
                return Ok(
                    ToolResult::ok("content unchanged; nothing written").with_summary("unchanged")
                );
            }
            // Re-verify the target identity and exact old bytes (TOCTOU).
            let expected_hash: [u8; 32] = Sha256::digest(old.as_bytes()).into();
            verify_target_identity(&path)?;
            verify_content_unchanged(&path, expected_hash)?;
            ctx.ensure_active("write_file")?;
            let backup_opt = store_backup_file_retain(&path, old.as_bytes(), &[]);
            let diff = match compute_unified_diff(&path.display().to_string(), &old, content) {
                DiffResult::Diff(d) => d,
                DiffResult::NoLineDiff => "(line-ending or trailing-newline change only)".into(),
                DiffResult::TooLarge => "(diff too large to render)".into(),
            };
            atomic_write(&path, content.as_bytes(), || {
                ctx.ensure_active("write_file")?;
                verify_target_identity(&path)?;
                verify_content_unchanged(&path, expected_hash)
            })?;
            let summary = format!("{} lines", content.lines().count());
            let suffix = if backup_opt.is_some() {
                "; previous version backed up"
            } else {
                ""
            };
            let res = ToolResult::ok(format!(
                "wrote {} ({} lines{suffix})",
                path.display(),
                content.lines().count()
            ))
            .with_summary(summary)
            .with_diff(diff);
            Ok(res.with_write(
                &path,
                backup_opt,
                Some(expected_hash),
                Sha256::digest(content.as_bytes()).into(),
            ))
        } else {
            // New file: verify the whole parent chain stays inside trusted roots
            // and do not overwrite a file that appeared after approval.
            ctx.ensure_active("write_file")?;
            let resolved = soft_canonicalize(&path).ok_or_else(|| {
                err(&format!(
                    "cannot verify target identity: {}",
                    path.display()
                ))
            })?;
            anyhow::ensure!(
                ctx.roots
                    .iter()
                    .any(|root| path_within_root(&resolved, root)),
                "refusing to write {}: path resolves outside trusted roots",
                path.display()
            );
            verify_new_file_absent(&path)?;
            atomic_write(&path, content.as_bytes(), || {
                ctx.ensure_active("write_file")?;
                verify_new_file_absent(&path)
            })?;
            let mut res = ToolResult::ok(format!(
                "created {} ({} lines)",
                path.display(),
                content.lines().count()
            ))
            .with_summary(format!("created, {} lines", content.lines().count()));
            if let DiffResult::Diff(diff) =
                compute_unified_diff(&path.display().to_string(), "", content)
            {
                res = res.with_diff(diff);
            }
            Ok(res.with_write(
                &resolved,
                None,
                None,
                Sha256::digest(content.as_bytes()).into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "utter-fswrite-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // Canonical so verify_target_identity compares like with like
        // (macOS temp dirs go through /var -> /private/var symlinks).
        dunce::canonicalize(&dir).unwrap_or(dir)
    }

    fn store_backup_file(path: &Path) -> Option<PathBuf> {
        store_backup_file_retain(path, &std::fs::read(path).unwrap(), &[])
    }

    fn trusted(dir: &Path) -> PermissionEngine {
        PermissionEngine::new(vec![dir.to_owned()], Vec::new())
    }

    #[test]
    fn restore_previews_external_edits_and_rejects_stale_confirmations() {
        let dir = tmp_dir();
        let target = dir.join("code.txt");
        std::fs::write(&target, "old\n").unwrap();
        let result = WriteFileTool
            .execute(
                &json!({"path": target, "content": "new\n"}),
                &test_ctx_for(&dir),
            )
            .unwrap();
        let backup = PathBuf::from(result.backup_path.unwrap());
        let engine = trusted(&dir);
        let attempt = |consent| {
            restore_backup_file(
                &engine,
                &target,
                &backup,
                result.pre_write_hash,
                result.post_write_hash,
                false,
                consent,
            )
        };
        let review = || {
            let RestoreOutcome::Review(review) = attempt(None).unwrap() else {
                panic!("overwrote an external edit")
            };
            review
        };

        std::fs::write(&target, "abc\n").unwrap();
        let first = review();
        assert_eq!(first.change, RestoreChange::Changed);
        assert!(first.diff.contains("-abc\n+old"));
        assert_eq!(std::fs::read(&target).unwrap(), b"abc\n");
        assert_eq!(
            backups_for(&target).as_slice(),
            std::slice::from_ref(&backup)
        );

        std::fs::write(&target, "xyz\n").unwrap();
        assert!(attempt(Some(first.confirmation)).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"xyz\n");

        let second = review();
        std::fs::write(&backup, "bad\n").unwrap();
        assert!(attempt(Some(second.confirmation)).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"xyz\n");

        std::fs::write(&backup, "old\n").unwrap();
        assert!(matches!(
            attempt(Some(review().confirmation)).unwrap(),
            RestoreOutcome::Restored(None)
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"old\n");
        assert!(
            backups_for(&target)
                .iter()
                .any(|b| std::fs::read(b).unwrap() == b"xyz\n")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_and_missing_targets_require_consent_and_recheck_trust() {
        let dir = tmp_dir();
        let target = dir.join("legacy.txt");
        std::fs::write(&target, b"before").unwrap();
        let backup = store_backup_file(&target).unwrap();
        std::fs::write(&target, b"after").unwrap();
        let engine = trusted(&dir);
        let attempt = |engine: &PermissionEngine, consent| {
            restore_backup_file(engine, &target, &backup, None, None, false, consent)
        };
        let RestoreOutcome::Review(legacy) = attempt(&engine, None).unwrap() else {
            panic!("legacy restore must prompt")
        };
        assert_eq!(legacy.change, RestoreChange::Unknown);
        assert!(attempt(&PermissionEngine::default(), Some(legacy.confirmation)).is_err());
        let denied = PermissionEngine::new(
            vec![dir.clone()],
            vec![crate::harness::Rule::new(
                "write_file",
                "*",
                crate::harness::Effect::Deny,
            )],
        );
        assert!(attempt(&denied, None).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"after");
        std::fs::remove_file(&target).unwrap();
        let RestoreOutcome::Review(deleted) = attempt(&engine, None).unwrap() else {
            panic!("unexpected file recreation")
        };
        assert_eq!(deleted.change, RestoreChange::Missing);
        assert!(!target.exists());
        std::fs::write(&target, b"replacement").unwrap();
        assert!(attempt(&engine, Some(deleted.confirmation)).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"replacement");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_rejects_unrelated_targets_and_non_files() {
        let dir = tmp_dir();
        let target = dir.join("source.txt");
        let other = dir.join("other.txt");
        std::fs::write(&target, b"source").unwrap();
        std::fs::write(&other, b"other").unwrap();
        let backup = store_backup_file(&target).unwrap();
        let engine = trusted(&dir);
        assert!(restore_backup_file(&engine, &other, &backup, None, None, false, None).is_err());
        std::fs::remove_file(&target).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert!(restore_backup_file(&engine, &target, &backup, None, None, false, None).is_err());
        #[cfg(unix)]
        {
            std::fs::remove_dir(&target).unwrap();
            std::os::unix::fs::symlink(&other, &target).unwrap();
            assert!(
                restore_backup_file(&engine, &target, &backup, None, None, false, None).is_err()
            );
            std::fs::remove_file(&target).unwrap();
            std::os::unix::fs::symlink(dir.join("missing"), &target).unwrap();
            assert!(
                restore_backup_file(&engine, &target, &backup, None, None, false, None).is_err()
            );
        }
        assert_eq!(std::fs::read(&other).unwrap(), b"other");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_never_evicts_the_backup_being_restored() {
        let dir = tmp_dir();
        let f = dir.join("restore-me.txt");
        std::fs::write(&f, "v0\n").unwrap();
        // Fill the per-file backup history to the cap; remember the oldest.
        let mut oldest: Option<std::path::PathBuf> = None;
        for i in 0..MAX_BACKUPS_PER_FILE {
            std::fs::write(&f, format!("v{}\n", i + 1)).unwrap();
            let bak = store_backup_file(&f).expect("backup stored");
            if i == 0 {
                oldest = Some(bak);
            }
        }
        let oldest = oldest.expect("first backup path");
        // Revert to the oldest backup: the pre-restore safety backup shares
        // the same stem and must not prune the restore source away (the
        // naive prune evicted exactly this file, killing the undo history).
        std::fs::write(&f, "dirty-current\n").unwrap();
        let hash = Sha256::digest(b"dirty-current\n").into();
        let outcome =
            restore_backup_file(&trusted(&dir), &f, &oldest, None, Some(hash), false, None)
                .unwrap();
        assert!(matches!(outcome, RestoreOutcome::Restored(None)));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v1\n");
        assert!(
            oldest.exists(),
            "restored-from backup must survive the safety-backup prune"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_replaces_once_and_backs_up() {
        let dir = tmp_dir();
        let f = dir.join("code.txt");
        std::fs::write(&f, "alpha\nbeta\ngamma\n").unwrap();
        let res = EditTool
            .execute(
                &json!({"path": f.to_string_lossy(), "old_string": "beta", "new_string": "BETA"}),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "alpha\nBETA\ngamma\n");
        assert_eq!(
            res.post_write_hash,
            Some(Sha256::digest(b"alpha\nBETA\ngamma\n").into())
        );
        assert!(res.diff.as_deref().unwrap().contains("-beta"));
        assert!(res.diff.as_deref().unwrap().contains("+BETA"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_ambiguous_fails_with_hint() {
        let dir = tmp_dir();
        let f = dir.join("code.txt");
        std::fs::write(&f, "x\nx\nx\n").unwrap();
        let res = EditTool
            .execute(
                &json!({"path": f.to_string_lossy(), "old_string": "x", "new_string": "y"}),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(res.is_error);
        assert!(res.content.contains("3 times"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_missing_suggests_candidates() {
        let dir = tmp_dir();
        let f = dir.join("code.txt");
        std::fs::write(&f, "fn main() {}\nfn other() {}\n").unwrap();
        let res = EditTool
            .execute(
                &json!({"path": f.to_string_lossy(), "old_string": "fn main( ) {}", "new_string": "x"}),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(res.is_error);
        assert!(res.content.contains("Did you mean"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nearest_candidates_skips_blank_lines() {
        let text = "\n\n\nfn target_function(x: i32) {\n    println!(\"{x}\");\n}\n";
        let hint = nearest_candidates(text, "fn target_function( x: i32 ) {");
        assert!(hint.contains("line 4:"), "got: {hint}");
        assert!(!hint.contains("line 1:"), "matched blank line: {hint}");
    }

    #[test]
    fn write_file_creates_and_overwrites() {
        let dir = tmp_dir();
        let f = dir.join("new.txt");
        let res = WriteFileTool
            .execute(
                &json!({"path": f.to_string_lossy(), "content": "one\ntwo\n"}),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!res.is_error);
        assert!(res.diff.as_deref().is_some_and(|d| d.contains("+one")));
        assert_eq!(res.target_path.as_deref().map(Path::new), Some(f.as_path()));
        assert!(res.pre_write_hash.is_none() && res.backup_path.is_none());
        assert_eq!(
            res.post_write_hash,
            Some(Sha256::digest(b"one\ntwo\n").into())
        );
        let noop = WriteFileTool
            .execute(
                &json!({"path": f, "content": "one\ntwo\n"}),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(noop.target_path.is_none() && noop.post_write_hash.is_none());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "one\ntwo\n");
        let res2 = WriteFileTool
            .execute(
                &json!({"path": f.to_string_lossy(), "content": "one\nthree\n"}),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "one\nthree\n");
        assert_eq!(
            res2.post_write_hash,
            Some(Sha256::digest(b"one\nthree\n").into())
        );
        assert!(res2.diff.as_deref().unwrap().contains("-two"));
        assert_eq!(res2.pre_write_hash, res.post_write_hash);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_detects_no_change() {
        assert!(preview_unified_diff("f.txt", "same\n", "same\n").is_none());
        let d = preview_unified_diff("f.txt", "a\nb\n", "a\nc\n").unwrap();
        assert!(d.contains("-b"));
        assert!(d.contains("+c"));
    }

    #[test]
    fn verify_target_identity_detects_swap() {
        let dir = tmp_dir();
        let f = dir.join("real.txt");
        std::fs::write(&f, "x").unwrap();
        // A canonical existing target passes.
        let canon = dunce::canonicalize(&f).unwrap();
        assert!(verify_target_identity(&canon).is_ok());
        // A not-yet-existing file passes while its parent is itself.
        assert!(verify_target_identity(&dir.join("fresh.txt")).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // A symlink as the target resolves elsewhere -> swap detected.
            let link = dir.join("link.txt");
            symlink(&canon, &link).unwrap();
            assert!(verify_target_identity(&link).is_err());
            // A symlinked parent for a not-yet-existing file -> swap detected,
            // including a chain of directories that do not exist yet.
            let plink = dir.join("plink");
            symlink(&dir, &plink).unwrap();
            assert!(verify_target_identity(&plink.join("fresh.txt")).is_err());
            assert!(verify_target_identity(&plink.join("a/b/fresh.txt")).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn edit_aborts_when_target_swaps_to_symlink() {
        let dir = tmp_dir();
        let real = dir.join("real.txt");
        std::fs::write(&real, "alpha\n").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let res = EditTool.execute(
            &json!({"path": link.to_string_lossy(), "old_string": "alpha", "new_string": "BETA"}),
            &test_ctx_for(&dir),
        );
        assert!(res.is_err(), "expected identity abort");
        // The swap target was left untouched.
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "alpha\n");
    }

    #[test]
    fn content_change_before_rename_aborts_without_clobbering() {
        let dir = tmp_dir();
        let target = dir.join("content-race.txt");
        std::fs::write(&target, b"approved").unwrap();
        let expected: [u8; 32] = Sha256::digest(b"approved").into();
        let result = atomic_write(&target, b"replacement", || {
            std::fs::write(&target, b"external edit")?;
            verify_content_unchanged(&target, expected)
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"external edit");
        assert!(
            !std::fs::read_dir(&dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|entry| { entry.file_name().to_string_lossy().contains(".utter-tmp-") })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_names_preserve_unix_case_and_global_caps_protect_retain() {
        if cfg!(unix) {
            assert_ne!(
                backup_stem(Path::new("/tmp/Main.rs")),
                backup_stem(Path::new("/tmp/main.rs"))
            );
        } else {
            assert_eq!(
                backup_stem(Path::new("/tmp/Main.rs")),
                backup_stem(Path::new("/tmp/main.rs"))
            );
        }
        let dir = std::env::temp_dir().join(format!("utter-backup-cap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, bytes) in [("a.bak", 2), ("b.bak", 2), ("c.bak", 2), ("keep.bak", 2)] {
            std::fs::write(dir.join(name), vec![b'x'; bytes]).unwrap();
        }
        let keep = dir.join("keep.bak");
        prune_global_backups(&dir, &[keep.as_path()], 2, 3);
        assert!(keep.exists());
        let remaining: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .collect();
        assert!(remaining.len() <= 2);
        assert!(
            remaining
                .iter()
                .map(|entry| entry.metadata().unwrap().len())
                .sum::<u64>()
                <= 3
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn backups_for(path: &std::path::Path) -> Vec<std::path::PathBuf> {
        let prefix = format!("{}-", backup_stem(path));
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(backups_dir())
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        files
    }

    #[test]
    fn oversized_target_requires_consent_bound_to_the_entire_file() {
        let dir = tmp_dir();
        let target = dir.join("big-restore.txt");
        std::fs::write(&target, "original\n").unwrap();
        let before = backups_for(&target).len();
        let bak = store_backup_file(&target).expect("backup stored");
        assert_eq!(backups_for(&target).len(), before + 1);
        // Grow the current target past the safety-backup cap.
        let mut big = vec![b'z'; MAX_SAFETY_BACKUP_BYTES as usize + 1024];
        big.push(b'\n');
        std::fs::write(&target, &big).unwrap();
        let engine = trusted(&dir);
        let attempt =
            |consent| restore_backup_file(&engine, &target, &bak, None, None, false, consent);
        let RestoreOutcome::Review(first) = attempt(None).unwrap() else {
            panic!("unsafe overwrite")
        };
        assert_eq!(first.confirmation.safety, Some(SafetyIssue::Oversized));
        assert!(first.partial && first.diff.contains("+original"));
        assert_eq!(std::fs::metadata(&target).unwrap().len(), big.len() as u64);
        *big.last_mut().unwrap() = b'x';
        std::fs::write(&target, &big).unwrap();
        assert!(attempt(Some(first.confirmation)).is_err());
        let RestoreOutcome::Review(second) = attempt(None).unwrap() else {
            panic!("unsafe overwrite")
        };
        assert!(matches!(
            attempt(Some(second.confirmation)).unwrap(),
            RestoreOutcome::Restored(Some(SafetyIssue::Oversized))
        ));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original\n");
        // No safety backup of the oversized file was created (the count is
        // unchanged — only the original backup exists for this stem).
        assert_eq!(backups_for(&target).len(), before + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_makes_safety_backup_for_normal_target() {
        let dir = tmp_dir();
        let target = dir.join("normal-restore.txt");
        std::fs::write(&target, "old\n").unwrap();
        let before = backups_for(&target).len();
        let bak = store_backup_file(&target).expect("backup stored");
        std::fs::write(&target, "current\n").unwrap();
        let hash = Sha256::digest(b"current\n").into();
        let outcome =
            restore_backup_file(&trusted(&dir), &target, &bak, None, Some(hash), false, None)
                .unwrap();
        assert!(matches!(outcome, RestoreOutcome::Restored(None)));
        // Restore succeeded and a safety backup of "current" was kept.
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old\n");
        assert_eq!(backups_for(&target).len(), before + 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_ctx_for(dir: &Path) -> ToolContext {
        ToolContext {
            roots: vec![dir.to_path_buf()],
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
            shell_timeout: std::time::Duration::from_secs(10),
            web: Default::default(),
        }
    }

    #[test]
    fn expired_deadline_never_changes_the_target() {
        let dir = tmp_dir();
        let target = dir.join("deadline.txt");
        std::fs::write(&target, "original\n").unwrap();
        let mut ctx = test_ctx_for(&dir);
        ctx.deadline = std::time::Instant::now() - std::time::Duration::from_millis(1);
        let result = WriteFileTool
            .execute(&json!({"path": target, "content": "replacement\n"}), &ctx)
            .unwrap();
        assert!(result.is_error);
        assert_eq!(result.summary.as_deref(), Some("timed out"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_preserves_crlf_on_multiline_lf_input() {
        let dir = tmp_dir();
        let f = dir.join("win.rs");
        let orig = "fn main() {\r\n    println!(\"hi\");\r\n}\r\n";
        std::fs::write(&f, orig).unwrap();
        let res = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "fn main() {\n    println!(\"hi\");\n}",
                    "new_string": "fn main() {\n    println!(\"hello\");\n    println!(\"world\");\n}",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!res.is_error, "unexpected error: {}", res.content);
        let expected =
            "fn main() {\r\n    println!(\"hello\");\r\n    println!(\"world\");\r\n}\r\n";
        let actual = std::fs::read_to_string(&f).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(count_line_endings(&actual), (4, 0));
        assert_eq!(
            res.pre_write_hash,
            Some(Sha256::digest(orig.as_bytes()).into())
        );
        assert_eq!(
            res.post_write_hash,
            Some(Sha256::digest(expected.as_bytes()).into())
        );
        let bak = PathBuf::from(res.backup_path.expect("backup path"));
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), orig);
        let diff = res.diff.expect("unified diff");
        assert!(diff.contains("-    println!(\"hi\");"));
        assert!(diff.contains("+    println!(\"hello\");"));
        assert!(diff.contains("+    println!(\"world\");"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_preserves_crlf_when_single_line_match_inserts_newlines() {
        let dir = tmp_dir();
        let f = dir.join("single.txt");
        std::fs::write(&f, "alpha\r\nbeta\r\ngamma\r\n").unwrap();
        let res = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "beta",
                    "new_string": "beta1\nbeta2",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!res.is_error, "unexpected error: {}", res.content);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "alpha\r\nbeta1\r\nbeta2\r\ngamma\r\n"
        );

        // Also works on the final line when there is no trailing newline.
        let f2 = dir.join("no-trailing.txt");
        std::fs::write(&f2, "alpha\r\nbeta").unwrap();
        let res2 = EditTool
            .execute(
                &json!({
                    "path": f2.to_string_lossy(),
                    "old_string": "beta",
                    "new_string": "beta1\nbeta2",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!res2.is_error, "unexpected error: {}", res2.content);
        assert_eq!(
            std::fs::read_to_string(&f2).unwrap(),
            "alpha\r\nbeta1\r\nbeta2"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_mixed_line_endings_preserves_local_style_and_detects_ambiguity() {
        let dir = tmp_dir();
        let f = dir.join("mixed.txt");
        std::fs::write(&f, "foo\nbar\n\nfoo\r\nbar\r\n").unwrap();

        // Both LF and CRLF regions look identical after read_file, so edit must
        // refuse ambiguous single replacement and report both line numbers.
        let ambig = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "foo\nbar",
                    "new_string": "x\ny",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(ambig.is_error);
        assert!(
            ambig.content.contains("2 times (lines 1, 4)"),
            "got: {}",
            ambig.content
        );
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "foo\nbar\n\nfoo\r\nbar\r\n"
        );

        // With replace_all, each occurrence keeps its own local line ending.
        let all = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "foo\nbar",
                    "new_string": "x\ny",
                    "replace_all": true,
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!all.is_error, "unexpected error: {}", all.content);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "x\ny\n\nx\r\ny\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_explicit_cr_allows_deliberate_line_ending_conversion_and_hints_mismatch() {
        let dir = tmp_dir();
        let crlf_file = dir.join("crlf.txt");
        std::fs::write(&crlf_file, "a\r\nb\r\n").unwrap();
        let to_lf = EditTool
            .execute(
                &json!({
                    "path": crlf_file.to_string_lossy(),
                    "old_string": "a\r\nb",
                    "new_string": "a\nb",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!to_lf.is_error, "unexpected error: {}", to_lf.content);
        assert_eq!(std::fs::read_to_string(&crlf_file).unwrap(), "a\nb\r\n");

        let lf_file = dir.join("lf.txt");
        std::fs::write(&lf_file, "a\nb\n").unwrap();
        let mismatch = EditTool
            .execute(
                &json!({
                    "path": lf_file.to_string_lossy(),
                    "old_string": "a\r\nb",
                    "new_string": "a\nb",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(mismatch.is_error);
        assert!(
            mismatch.content.contains("line-ending mismatch"),
            "got: {}",
            mismatch.content
        );

        let to_crlf = EditTool
            .execute(
                &json!({
                    "path": lf_file.to_string_lossy(),
                    "old_string": "a\nb",
                    "new_string": "a\r\nb",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(!to_crlf.is_error, "unexpected error: {}", to_crlf.content);
        assert_eq!(std::fs::read_to_string(&lf_file).unwrap(), "a\r\nb\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_crlf_deletion_leading_newline_lone_cr_multibyte_utf8_and_bom() {
        let dir = tmp_dir();
        let f = dir.join("edges.txt");
        let orig = "\u{feff}héllo 🌍\r\nprogress\r100%\r\ndelete_me\r\n世界\r\n";
        std::fs::write(&f, orig).unwrap();
        let ctx = test_ctx_for(&dir);

        // Delete a whole CRLF line using LF old_string: no stray `\r` left behind.
        let r1 = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "delete_me\n",
                    "new_string": "",
                }),
                &ctx,
            )
            .unwrap();
        assert!(!r1.is_error, "r1: {}", r1.content);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "\u{feff}héllo 🌍\r\nprogress\r100%\r\n世界\r\n"
        );

        // Leading-newline match in CRLF + multi-byte UTF-8 preserves BOM, lone `\r`, and CRLF.
        let r2 = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "\n世界",
                    "new_string": "\nbonjour 🚀",
                }),
                &ctx,
            )
            .unwrap();
        assert!(!r2.is_error, "r2: {}", r2.content);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "\u{feff}héllo 🌍\r\nprogress\r100%\r\nbonjour 🚀\r\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_enforces_2mb_limit_after_crlf_expansion() {
        let dir = tmp_dir();
        let f = dir.join("near-cap.txt");
        // Leave 120 bytes of headroom below MAX_WRITE_BYTES in a CRLF file.
        let mut content = "a\r\n".repeat((MAX_WRITE_BYTES as usize - 120) / 3);
        content.push_str("MARKER\r\n");
        std::fs::write(&f, &content).unwrap();
        // Replacement is 100 `\n` bytes (fits in LF), but expands to 200 bytes
        // in CRLF — pushing final size past MAX_WRITE_BYTES.
        let big_new = "\n".repeat(100);
        let res = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "MARKER",
                    "new_string": big_new,
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(res.is_error);
        assert!(
            res.content.contains("2 MB safety limit"),
            "got: {}",
            res.content
        );
        assert_eq!(std::fs::read_to_string(&f).unwrap(), content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_ambiguous_reports_exact_line_numbers_and_caps_list() {
        let dir = tmp_dir();
        let f = dir.join("many.txt");
        let content = "dup\r\n".repeat(15);
        std::fs::write(&f, &content).unwrap();
        let res = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "dup",
                    "new_string": "one",
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(res.is_error);
        assert!(
            res.content
                .contains("15 times (lines 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, …)"),
            "got: {}",
            res.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nearest_candidates_handles_leading_blank_or_brace_typos_multiline_blocks_and_long_lines() {
        // 1. Multi-line target starting with blank line + `{` picks informative anchor.
        let text = "fn header() {\n    let alpha = 1;\n}\nfn body() {\n    let computed_widget_value = alpha + beta;\n}\n";
        let hint1 = nearest_candidates(
            text,
            "\n{\n    let computed_widget_value = alpha + gamma;\n}",
        );
        assert!(hint1.contains("line 5:"), "got: {hint1}");

        // 2. Single-char type typo (`u32` vs `usize`) found via token similarity.
        let text2 =
            "fn unrelated() {}\nfn process_widget(count: usize, flag: bool) -> Result<()> {\n}\n";
        let hint2 = nearest_candidates(
            text2,
            "fn process_widget(count: u32, flag: bool) -> Result<()> {",
        );
        assert!(hint2.contains("line 2:"), "got: {hint2}");

        // 3. Single-identifier typo found via character-bigram similarity.
        let text3 = "const OTHER: usize = 1;\nfn compute_widget_score() {}\n";
        let hint3 = nearest_candidates(text3, "fn compute_widgit_score() {}");
        assert!(hint3.contains("line 2:"), "got: {hint3}");

        // 4. Duplicate anchor line disambiguated by surrounding lines.
        let text4 = "\
fn alpha() {
    let shared = compute();
    alpha_body();
}

fn beta() {
    let shared = compute();
    right_body();
}
";
        let hint4 = nearest_candidates(
            text4,
            "fn beta() {\n    let shared = compute();\n    wrong_typo();\n}",
        );
        let first_hit = hint4.lines().nth(1).unwrap_or("");
        assert!(
            first_hit.starts_with("line 7:"),
            "expected beta block first, got: {hint4}"
        );

        // 5. Completely unrelated target produces no false positives.
        let hint5 = nearest_candidates(text2, "xyzzy_completely_unrelated_symbol");
        assert!(hint5.contains("No similar lines found"), "got: {hint5}");

        // 6. Very long UTF-8 line excerpt is bounded cleanly.
        let long_line = format!("let target_symbol = \"{}\";", "é".repeat(500));
        let hint6 = nearest_candidates(&long_line, "let target_symbol = \"x\";");
        assert!(hint6.contains("line 1:"), "got: {hint6}");
        assert!(
            hint6.contains('…'),
            "expected truncation ellipsis, got: {hint6}"
        );
        assert!(
            hint6.chars().count() < 220,
            "excerpt too long: {}",
            hint6.chars().count()
        );
    }

    #[test]
    fn read_file_to_edit_round_trip_on_crlf_file() {
        let dir = tmp_dir();
        let f = dir.join("roundtrip.rs");
        std::fs::write(
            &f,
            "pub fn add(a: i32, b: i32) -> i32 {\r\n    a + b\r\n}\r\n",
        )
        .unwrap();
        let ctx = test_ctx_for(&dir);
        let read = crate::harness::fs_read::ReadFileTool
            .execute(&json!({ "path": f.to_string_lossy() }), &ctx)
            .unwrap();
        assert!(!read.is_error);
        // Reconstruct logical LF content from `read_file`'s numbered output.
        let seen_by_model = read
            .content
            .lines()
            .filter_map(|line| line.split_once(" | ").map(|(_, body)| body))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!seen_by_model.contains('\r'));

        let edit = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": seen_by_model,
                    "new_string": "pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}",
                }),
                &ctx,
            )
            .unwrap();
        assert!(!edit.is_error, "edit failed: {}", edit.content);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "pub fn add(a: i32, b: i32) -> i32 {\r\n    a.saturating_add(b)\r\n}\r\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_line_ending_mismatch_notes_are_accurate_for_crlf_mixed_cr_and_whitespace() {
        let dir = tmp_dir();
        let ctx = test_ctx_for(&dir);

        // 1. Pure CRLF file + mixed CRLF/LF old_string must NOT blame LF.
        let pure_crlf = dir.join("pure_crlf.txt");
        std::fs::write(&pure_crlf, "a\r\nb\r\nc\r\n").unwrap();
        let r_crlf = EditTool
            .execute(
                &json!({
                    "path": pure_crlf.to_string_lossy(),
                    "old_string": "a\r\nb\nc",
                    "new_string": "x",
                }),
                &ctx,
            )
            .unwrap();
        assert!(r_crlf.is_error);
        assert!(
            r_crlf
                .content
                .contains("line-ending mismatch: file uses CRLF"),
            "got: {}",
            r_crlf.content
        );
        assert!(
            !r_crlf.content.contains("while the file uses LF"),
            "misleading LF claim on pure CRLF file: {}",
            r_crlf.content
        );

        // 2. Mixed LF/CRLF file reports mixed endings accurately.
        let mixed = dir.join("mixed_endings.txt");
        std::fs::write(&mixed, "a\r\nb\nc\r\n").unwrap();
        let r_mixed = EditTool
            .execute(
                &json!({
                    "path": mixed.to_string_lossy(),
                    "old_string": "a\r\nb\r\nc",
                    "new_string": "x",
                }),
                &ctx,
            )
            .unwrap();
        assert!(r_mixed.is_error);
        assert!(
            r_mixed
                .content
                .contains("line-ending mismatch: file mixes CRLF"),
            "got: {}",
            r_mixed.content
        );

        // 3. Classic CR-only file gets an accurate CR mismatch hint.
        let cr_only = dir.join("classic_cr.txt");
        std::fs::write(&cr_only, "a\rb\rc").unwrap();
        let r_cr = EditTool
            .execute(
                &json!({
                    "path": cr_only.to_string_lossy(),
                    "old_string": "a\nb",
                    "new_string": "x",
                }),
                &ctx,
            )
            .unwrap();
        assert!(r_cr.is_error);
        assert!(
            r_cr.content.contains("file uses CR `\\r` line endings"),
            "got: {}",
            r_cr.content
        );

        // 4. Whitespace-only old_string formats cleanly without trailing space.
        let ws = dir.join("ws.txt");
        std::fs::write(&ws, "hello\nworld\n").unwrap();
        let r_ws = EditTool
            .execute(
                &json!({
                    "path": ws.to_string_lossy(),
                    "old_string": "   \n   ",
                    "new_string": "x",
                }),
                &ctx,
            )
            .unwrap();
        assert!(r_ws.is_error);
        assert!(
            r_ws.content.ends_with('.'),
            "unexpected trailing whitespace or suffix: {:?}",
            r_ws.content
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_replace_all_rejects_massive_crlf_expansion_without_amplification() {
        let dir = tmp_dir();
        let f = dir.join("many_crlf.txt");
        // 100,000 matches * 10 KiB new_string (~1.5 GB if expanded eagerly) must
        // short-circuit before allocating any expanded replacement string.
        let orig = "x\r\n".repeat(100_000);
        std::fs::write(&f, &orig).unwrap();
        let huge_new = "a\n".repeat(5_000);
        let res = EditTool
            .execute(
                &json!({
                    "path": f.to_string_lossy(),
                    "old_string": "x",
                    "new_string": huge_new,
                    "replace_all": true,
                }),
                &test_ctx_for(&dir),
            )
            .unwrap();
        assert!(res.is_error);
        assert!(
            res.content.contains("2 MB safety limit"),
            "got: {}",
            res.content
        );
        assert_eq!(std::fs::metadata(&f).unwrap().len(), orig.len() as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nearest_candidates_multi_anchor_recovers_paraphrased_longest_line_and_many_duplicates() {
        // 1. Longest line paraphrased, while surrounding lines match verbatim.
        let text1 = "\
fn handle_request(req: Request) -> Response {
    // Validate incoming headers and payload before routing
    let user = authenticate(&req)?;
    dispatch(user, req)
}
";
        let hint1 = nearest_candidates(
            text1,
            "fn handle_request(req: Request) -> Response {\n    // Check request auth and route it to the handler for processing\n    let user = authenticate(&req)?;\n    dispatch(user, req)\n}",
        );
        let first_hit1 = hint1.lines().nth(1).unwrap_or("");
        assert!(
            first_hit1.starts_with("line 1:"),
            "expected line 1 first when longest line was paraphrased, got: {hint1}"
        );

        // 2. Primary anchor occurs >256 times before the true target block; secondary anchor finds it.
        let mut text2 = String::new();
        for i in 0..300 {
            text2.push_str(&format!(
                "fn decoy_{i}() {{\n    let ctx = build_default_context();\n    decoy_body();\n}}\n"
            ));
        }
        text2.push_str(
            "fn unique_target_at_end() {\n    let ctx = build_default_context();\n    right_body();\n}\n",
        );
        let hint2 = nearest_candidates(
            &text2,
            "fn unique_target_at_end() {\n    let ctx = build_default_context();\n    typo_body();\n}",
        );
        let first_hit2 = hint2.lines().nth(1).unwrap_or("");
        assert!(
            first_hit2.starts_with("line 1201:"),
            "expected line 1201 first despite 300 earlier duplicate anchors, got: {hint2}"
        );

        // 3. Cancellation stops candidate scanning cooperatively.
        let dir = tmp_dir();
        let ctx = test_ctx_for(&dir);
        ctx.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let interrupted = nearest_candidates_with_ctx(&text2, "missing_symbol_xyz", Some(&ctx))
            .expect_err("expected cooperative cancellation");
        assert!(interrupted.is_error);
        assert_eq!(interrupted.summary.as_deref(), Some("cancelled"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
