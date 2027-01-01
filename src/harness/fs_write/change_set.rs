//! Local checks and confirmed, fail-closed restores of chronological native writes.

use super::{
    MAX_BACKUP_BYTES_TOTAL, MAX_BACKUPS_TOTAL, MAX_WRITE_BYTES, PathResolution, PermissionEngine,
    Snapshot, atomic_write, same_location, snapshot, store_backup_file_retain,
    validate_restore_paths, validate_restore_target, verify_content_unchanged,
};
use crate::harness::{Decision, permission::is_reparse_or_symlink_meta};
use anyhow::{Context, Result, bail, ensure};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Write {
    pub id: String,
    pub target: PathBuf,
    pub backup: Option<PathBuf>,
    pub before: Option<[u8; 32]>,
    pub after: [u8; 32],
    pub created: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Clean,
    Changed,
    Deleted,
    Unavailable,
}

pub(crate) struct Outcome {
    pub restored: Vec<String>,
    pub error: Option<String>,
}

fn readable(engine: &PermissionEngine, target: &Path) -> Result<PathBuf> {
    let raw = target.to_str().context("invalid file path")?;
    let PathResolution::Inside(resolved) = engine.resolve_path(raw) else {
        bail!("file is outside the active workspace or cannot be resolved");
    };
    ensure!(
        target.is_absolute()
            && (resolved == target || cfg!(windows) && same_location(&resolved, target))
            && engine.decide("read_file", &serde_json::json!({"path": raw})) != Decision::Deny,
        "file moved or read access denied"
    );
    Ok(resolved)
}

// A native write cannot be this large. Don't hash a potentially huge replacement.
fn oversized(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.len() > MAX_WRITE_BYTES && meta.is_file() && !is_reparse_or_symlink_meta(path, &meta)
    })
}

/// Local status is about the latest write, not whether undo is available.
pub(crate) fn state(engine: &PermissionEngine, write: &Write) -> State {
    let Ok(path) = readable(engine, &write.target) else {
        return State::Unavailable;
    };
    if oversized(&path) {
        return State::Changed;
    }
    match snapshot(&path, false, false) {
        Ok(Some(now)) if now.hash == write.after => State::Clean,
        Ok(Some(_)) => State::Changed,
        Ok(None) => State::Deleted,
        Err(_) => State::Unavailable,
    }
}

/// The first write supplies the restore source; the last supplies the expected
/// on-disk state. Pin even a legacy source to its hash from preflight.
struct FileChange<'a> {
    original: Option<(&'a Path, [u8; 32])>,
    latest: &'a Write,
    safety: PathBuf,
}

fn checked_backup(
    engine: &PermissionEngine,
    target: &Path,
    path: &Path,
    expected: Option<[u8; 32]>,
    keep_bytes: bool,
) -> Result<Snapshot> {
    validate_restore_paths(engine, target, path)?;
    let saved = snapshot(path, true, keep_bytes)?.context("missing backup")?;
    ensure!(
        expected.is_none_or(|hash| hash == saved.hash),
        "backup changed"
    );
    Ok(saved)
}

impl FileChange<'_> {
    fn current(&self, engine: &PermissionEngine, keep_bytes: bool) -> Result<Snapshot> {
        let target = &self.latest.target;
        validate_restore_target(engine, target)?;
        readable(engine, target)?;
        ensure!(
            !oversized(target),
            "file grew beyond the native write limit"
        );
        let now = snapshot(target, false, keep_bytes)?.context("file was deleted")?;
        ensure!(
            now.len <= MAX_WRITE_BYTES && now.hash == self.latest.after,
            "file changed since the last write"
        );
        Ok(now)
    }

    fn apply(&self, engine: &PermissionEngine) -> Result<()> {
        let target = &self.latest.target;
        let verify = || {
            checked_backup(engine, target, &self.safety, Some(self.latest.after), false)?;
            if let Some((path, hash)) = self.original {
                checked_backup(engine, target, path, Some(hash), false)?;
            }
            readable(engine, target)?;
            ensure!(
                !oversized(target),
                "file grew beyond the native write limit"
            );
            verify_content_unchanged(target, self.latest.after)
        };
        if let Some((path, hash)) = self.original {
            let saved = checked_backup(engine, target, path, Some(hash), true)?;
            // Includes every retry after a Windows lock, not just the first rename.
            atomic_write(target, &saved.bytes, verify)
        } else {
            verify()?;
            fs::remove_file(target)?;
            Ok(())
        }
    }
}

struct Plan<'a> {
    writes: &'a [Write],
    files: Vec<FileChange<'a>>,
    file_indices: Vec<usize>,
}

fn prepare<'a>(engine: &PermissionEngine, writes: &'a [Write]) -> Result<Plan<'a>> {
    ensure!(!writes.is_empty(), "no file changes to restore");
    let mut files: Vec<FileChange<'a>> = Vec::new();
    let mut indices = HashMap::<PathBuf, usize>::new();
    let mut ids = HashSet::new();
    let mut file_indices = Vec::with_capacity(writes.len());
    let mut bytes = 0;
    for write in writes {
        ensure!(
            !write.id.is_empty() && ids.insert(&write.id),
            "ambiguous file change ID"
        );
        let target = &write.target;
        let resolved = readable(engine, target).with_context(|| target.display().to_string())?;
        let index = *indices.entry(resolved).or_insert(files.len());
        let previous = files.get_mut(index);
        let original = if write.created {
            ensure!(
                previous.is_none() && write.before.is_none() && write.backup.is_none(),
                "invalid creation history: {}",
                target.display()
            );
            None
        } else {
            let path = write
                .backup
                .as_deref()
                .with_context(|| format!("no backup for {}", target.display()))?;
            let saved = checked_backup(engine, target, path, write.before, false)
                .with_context(|| format!("cannot verify backup for {}", target.display()))?;
            if previous.is_none() {
                bytes += saved.len;
            }
            Some((path, saved.hash))
        };
        if let Some(file) = previous {
            ensure!(
                original.is_some_and(|(_, hash)| hash == file.latest.after),
                "file changed between writes: {}",
                target.display()
            );
            file.latest = write;
        } else {
            files.push(FileChange {
                original,
                latest: write,
                safety: PathBuf::new(),
            });
        }
        file_indices.push(index);
    }

    // Never let safety copies rotate another file's restore source or an
    // earlier safety copy. Intermediate versions are no longer needed.
    let mut retain: Vec<_> = files
        .iter()
        .filter_map(|file| file.original.map(|(path, _)| path))
        .collect();
    ensure!(
        files.len() + retain.len() <= MAX_BACKUPS_TOTAL,
        "too many files to back up safely"
    );
    for file in &files {
        let now = file
            .current(engine, false)
            .with_context(|| file.latest.target.display().to_string())?;
        bytes += now.len;
    }
    ensure!(
        bytes <= MAX_BACKUP_BYTES_TOTAL,
        "not enough space in the backup budget"
    );
    for file in &mut files {
        let target = &file.latest.target;
        let now = file
            .current(engine, true)
            .with_context(|| target.display().to_string())?;
        file.safety = store_backup_file_retain(target, &now.bytes, &retain)
            .with_context(|| format!("cannot create safety backup for {}", target.display()))?;
        retain.push(&file.safety);
    }
    Ok(Plan {
        writes,
        files,
        file_indices,
    })
}

impl Plan<'_> {
    fn execute(self, engine: &PermissionEngine) -> Outcome {
        let mut completed = self.files.len();
        let mut error = None;
        for (index, file) in self.files.iter().enumerate() {
            if let Err(e) = file.apply(engine) {
                completed = index;
                error = Some(format!("{}: {e:#}", file.latest.target.display()));
                break;
            }
        }
        // Even on a late OS error, mark every write for each completed file
        // (and only those writes), in the original transcript order.
        let restored = self
            .writes
            .iter()
            .zip(self.file_indices)
            .filter(|(_, index)| *index < completed)
            .map(|(write, _)| write.id.clone())
            .collect();
        Outcome { restored, error }
    }
}

/// Caller holds the shared tool lock and has obtained confirmation for the
/// entire set. No workspace mutation until all checks and safety copies pass.
pub(crate) fn restore(engine: &PermissionEngine, writes: &[Write]) -> Outcome {
    match prepare(engine, writes) {
        Ok(plan) => plan.execute(engine),
        Err(e) => Outcome {
            restored: Vec::new(),
            error: Some(format!("{e:#}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::{backup_stem, backups_dir};
    use super::*;
    use crate::harness::{Effect, Rule};
    use sha2::{Digest, Sha256};

    struct Project {
        root: PathBuf,
        engine: PermissionEngine,
    }

    impl Project {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("utter-changes-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            let root = dunce::canonicalize(root).unwrap();
            let engine = PermissionEngine::default().for_project(root.to_str().unwrap());
            Self { root, engine }
        }

        fn write(&self, id: &str, name: &str, bytes: &[u8]) -> Write {
            let target = self.root.join(name);
            let old = target.exists().then(|| fs::read(&target).unwrap());
            let backup = old
                .as_deref()
                .map(|bytes| store_backup_file_retain(&target, bytes, &[]).unwrap());
            fs::write(&target, bytes).unwrap();
            Write {
                id: id.into(),
                target,
                backup,
                before: old.as_deref().map(|bytes| Sha256::digest(bytes).into()),
                after: Sha256::digest(bytes).into(),
                created: old.is_none(),
            }
        }

        fn backups(&self, name: &str) -> Vec<PathBuf> {
            let prefix = format!("{}-", backup_stem(&self.root.join(name)));
            fs::read_dir(backups_dir())
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .map(|e| e.path())
                .collect()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            for name in ["a", "b"] {
                for backup in self.backups(name) {
                    let _ = fs::remove_file(backup);
                }
            }
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn rejected(engine: &PermissionEngine, writes: &[Write]) {
        let result = restore(engine, writes);
        assert!(result.error.is_some());
        assert!(result.restored.is_empty());
    }

    #[test]
    fn restores_interleaved_edits_and_creation_with_safety_copies() {
        let project = Project::new();
        fs::write(project.root.join("a"), b"old\r\n").unwrap();
        let mut writes = [
            project.write("1", "a", b"first"),
            project.write("2", "b", b"created"),
            project.write("3", "a", b"last"),
            project.write("4", "b", b"updated"),
        ];
        writes[0].before = None; // Legacy original and intermediate backup.
        writes[3].before = None;
        let outcome = restore(&project.engine, &writes);
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.restored, ["1", "2", "3", "4"]);
        assert_eq!(fs::read(&writes[0].target).unwrap(), b"old\r\n");
        assert!(!writes[1].target.exists());
        for (name, expected) in [("a", "last"), ("b", "updated")] {
            assert!(
                project
                    .backups(name)
                    .iter()
                    .any(|p| fs::read_to_string(p).unwrap() == expected)
            );
        }
    }

    #[test]
    fn changed_and_deleted_files_block_the_entire_set() {
        let project = Project::new();
        let writes = [
            project.write("1", "a", b"first"),
            project.write("2", "b", b"second"),
        ];
        let b = &writes[1];
        assert_eq!(state(&project.engine, b), State::Clean);
        fs::write(&b.target, b"external").unwrap();
        assert_eq!(state(&project.engine, b), State::Changed);
        rejected(&project.engine, &writes);
        assert_eq!(fs::read(&b.target).unwrap(), b"external");
        fs::remove_file(&b.target).unwrap();
        assert_eq!(state(&project.engine, b), State::Deleted);
        rejected(&project.engine, &writes);
        assert!(!b.target.exists());
        assert_eq!(fs::read(&writes[0].target).unwrap(), b"first");
    }

    #[test]
    fn checks_active_project_and_read_and_write_denials() {
        let project = Project::new();
        let other = Project::new();
        let writes = [
            project.write("1", "a", b"first"),
            project.write("2", "b", b"second"),
        ];
        let b = &writes[1];
        assert_eq!(state(&other.engine, b), State::Unavailable);
        rejected(&other.engine, &writes);
        for tool in ["read_file", "write_file"] {
            let mut engine = project.engine.clone();
            engine.add_session_rule(Rule::new(tool, b.target.to_str().unwrap(), Effect::Deny));
            if tool == "read_file" {
                assert_eq!(state(&engine, b), State::Unavailable);
            }
            rejected(&engine, &writes);
        }
        assert_eq!(fs::read(&writes[0].target).unwrap(), b"first");
        assert_eq!(fs::read(&b.target).unwrap(), b"second");
    }

    #[test]
    fn rejects_external_edits_between_writes_even_if_latest_matches() {
        let project = Project::new();
        let first = project.write("1", "a", b"created");
        fs::write(&first.target, b"external").unwrap();
        let mut last = project.write("2", "a", b"latest");
        last.before = None;
        rejected(&project.engine, &[first, last]);
        assert_eq!(fs::read(project.root.join("a")).unwrap(), b"latest");
    }

    #[test]
    fn tampered_or_missing_backup_blocks_other_targets_too() {
        let project = Project::new();
        fs::write(project.root.join("b"), b"old").unwrap();
        let writes = [
            project.write("1", "a", b"created"),
            project.write("2", "b", b"new"),
        ];
        let backup = writes[1].backup.as_ref().unwrap();
        fs::write(backup, b"forged").unwrap();
        rejected(&project.engine, &writes);
        fs::remove_file(backup).unwrap();
        rejected(&project.engine, &writes);
        assert_eq!(fs::read(&writes[0].target).unwrap(), b"created");
        assert_eq!(fs::read(&writes[1].target).unwrap(), b"new");
    }

    #[test]
    fn pins_legacy_source_and_requires_safety_copy_until_execution() {
        let project = Project::new();
        fs::write(project.root.join("a"), b"old").unwrap();
        let mut writes = [project.write("1", "a", b"new")];
        writes[0].before = None;
        let source = writes[0].backup.as_ref().unwrap();
        let plan = prepare(&project.engine, &writes).unwrap();
        fs::write(source, b"replacement").unwrap();
        let outcome = plan.execute(&project.engine);
        assert!(outcome.error.is_some() && outcome.restored.is_empty());
        assert_eq!(fs::read(&writes[0].target).unwrap(), b"new");

        fs::write(source, b"old").unwrap();
        let plan = prepare(&project.engine, &writes).unwrap();
        fs::remove_file(&plan.files[0].safety).unwrap();
        let outcome = plan.execute(&project.engine);
        assert!(outcome.error.is_some() && outcome.restored.is_empty());
        assert_eq!(fs::read(&writes[0].target).unwrap(), b"new");
    }

    #[test]
    fn late_change_preserves_external_bytes_and_reports_only_completed_ids() {
        let project = Project::new();
        let writes = [
            project.write("1", "a", b"first"),
            project.write("2", "b", b"second"),
            project.write("3", "a", b"third"),
        ];
        let plan = prepare(&project.engine, &writes).unwrap();
        fs::write(&writes[1].target, b"external").unwrap();
        let outcome = plan.execute(&project.engine);
        assert!(outcome.error.is_some());
        assert_eq!(outcome.restored, ["1", "3"]);
        assert!(!writes[0].target.exists());
        assert_eq!(fs::read(&writes[1].target).unwrap(), b"external");
    }
}
