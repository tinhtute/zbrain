// Durable pending-transition journal for supersession writes: pretty JSON in
// struct field order, target bytes as padded standard base64. The reader
// accepts every journal written by earlier releases (see the old-journal
// recovery test).
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::boundary::{safe_relative_path, validate_workspace, BoundaryError};
use crate::coordination::{
    begin_canonical_mutation_unlocked, run_workspace_generation_test_hook,
    PENDING_TRANSITION_FILE_NAME, WORKSPACE_CONTROL_DIRECTORY_NAME,
    WORKSPACE_GENERATION_HOOK_BEFORE_CANONICAL_WRITE,
    WORKSPACE_GENERATION_HOOK_TRANSITION_BEFORE_TARGET_VALIDATION,
};
use crate::paths::{ensure_file_mode, Paths, RUNTIME_METADATA_MODE};

pub const TRANSITION_PREIMAGE_MISSING: &str = "sha256:missing";

pub const CLAIM_TRANSITION_KINDS: [&str; 5] = [
    "approve",
    "supersede",
    "revoke",
    "ontology-apply",
    "ontology-rollback",
];

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingTransition {
    pub operation_id: String,
    pub kind: String,
    pub workspace: String,
    pub targets: Vec<PendingTransitionTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingTransitionTarget {
    pub path: String,
    pub preimage_sha256: String,
    pub target_sha256: String,
    /// Base64 (standard alphabet, padded) of the target bytes.
    #[serde(with = "base64_bytes")]
    pub target_bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum TransitionError {
    Boundary(BoundaryError),
    Io(std::io::Error),
    Message(String),
    /// The journal does not exist.
    NotFound,
}

impl TransitionError {
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound)
    }
}

impl std::fmt::Display for TransitionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Boundary(source) => write!(f, "{source}"),
            Self::Io(source) => write!(f, "{source}"),
            Self::Message(message) => write!(f, "{message}"),
            Self::NotFound => write!(f, "pending transition journal not found"),
        }
    }
}

impl std::error::Error for TransitionError {}

impl From<std::io::Error> for TransitionError {
    fn from(source: std::io::Error) -> Self {
        Self::Io(source)
    }
}

impl From<BoundaryError> for TransitionError {
    fn from(source: BoundaryError) -> Self {
        Self::Boundary(source)
    }
}

pub fn message(err: impl std::fmt::Display) -> TransitionError {
    TransitionError::Message(err.to_string())
}

pub fn new_pending_transition_id() -> Result<String, std::io::Error> {
    let mut buf = [0u8; 16];
    getrandom_fill(&mut buf)?;
    Ok(format!("txn_{}", hex_lower(&buf)))
}

fn getrandom_fill(buf: &mut [u8]) -> std::io::Result<()> {
    // Fill from the OS CSPRNG via /dev/urandom.
    use std::io::Read;
    let mut file = std::fs::File::open("/dev/urandom")?;
    file.read_exact(buf)
}

pub fn pending_transition_path(paths: &Paths, workspace: &str) -> Result<PathBuf, TransitionError> {
    let root = validate_workspace(paths, workspace)?;
    let directory = root.join(WORKSPACE_CONTROL_DIRECTORY_NAME);
    validate_pending_transition_directory(&root, &directory)?;
    Ok(directory.join(PENDING_TRANSITION_FILE_NAME))
}

pub fn write_pending_transition(
    paths: &Paths,
    workspace: &str,
    pending: PendingTransition,
) -> Result<(), TransitionError> {
    let _lock =
        crate::coordination::acquire_workspace_lock(paths, workspace, true).map_err(message)?;
    write_pending_transition_unlocked(paths, workspace, pending)
}

pub fn write_pending_transition_unlocked(
    paths: &Paths,
    workspace: &str,
    pending: PendingTransition,
) -> Result<(), TransitionError> {
    let journal_path = pending_transition_path(paths, workspace)?;
    let normalized = normalize_pending_transition(workspace, pending)?;
    let mut encoded = serde_json::to_vec_pretty(&normalized)
        .map_err(|err| message(format!("marshal pending transition: {err}")))?;
    encoded.push(b'\n');

    if let Some(dir) = journal_path.parent() {
        crate::paths::ensure_directory_mode(dir, crate::paths::RUNTIME_DIRECTORY_MODE)
            .map_err(|err| message(format!("create pending transition directory: {err}")))?;
    }
    let dir = journal_path.parent().expect("journal path has parent");
    let file_name = PENDING_TRANSITION_FILE_NAME;
    let mut temporary_path = None;
    for attempt in 0..64 {
        let candidate = dir.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            attempt
        ));
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(RUNTIME_METADATA_MODE)
            .open(&candidate)
        {
            Ok(mut file) => {
                use std::io::Write as _;
                file.write_all(&encoded)
                    .map_err(|err| message(format!("write pending transition journal: {err}")))?;
                file.sync_all()
                    .map_err(|err| message(format!("sync pending transition journal: {err}")))?;
                drop(file);
                temporary_path = Some(candidate);
                break;
            }
            Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(message(format!(
                    "create pending transition temporary file: {source}"
                )))
            }
        }
    }
    let Some(temporary_path) = temporary_path else {
        return Err(message(
            "create pending transition temporary file: exhausted attempts",
        ));
    };
    let result = (|| -> Result<(), TransitionError> {
        // hard_link fails when the destination exists, which makes the journal
        // exclusive: a second publish while one is pending errors out.
        std::fs::hard_link(&temporary_path, &journal_path)
            .map_err(|err| message(format!("publish pending transition journal: {err}")))?;
        ensure_file_mode(&journal_path, RUNTIME_METADATA_MODE)
            .map_err(|err| message(format!("set pending transition journal permissions: {err}")))?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&temporary_path);
    result
}

pub fn read_pending_transition(
    paths: &Paths,
    workspace: &str,
) -> Result<PendingTransition, TransitionError> {
    let _lock =
        crate::coordination::acquire_workspace_lock(paths, workspace, false).map_err(message)?;
    read_pending_transition_unlocked(paths, workspace)
}

pub fn read_pending_transition_unlocked(
    paths: &Paths,
    workspace: &str,
) -> Result<PendingTransition, TransitionError> {
    let journal_path = pending_transition_path(paths, workspace)?;
    let contents = match std::fs::read(&journal_path) {
        Ok(contents) => contents,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            return Err(TransitionError::NotFound)
        }
        Err(source) => return Err(source.into()),
    };
    let pending: PendingTransition = serde_json::from_slice(&contents)
        .map_err(|err| message(format!("decode pending transition journal: {err}")))?;
    validate_pending_transition_inner(workspace, &pending, true)?;
    Ok(pending)
}

/// CheckPendingTransition is read-only and blocks trust while a journal exists.
pub fn check_pending_transition(paths: &Paths, workspace: &str) -> Result<(), TransitionError> {
    let _lock =
        crate::coordination::acquire_workspace_lock(paths, workspace, false).map_err(message)?;
    check_pending_transition_unlocked(paths, workspace)
}

pub fn check_pending_transition_unlocked(
    paths: &Paths,
    workspace: &str,
) -> Result<(), TransitionError> {
    match read_pending_transition_unlocked(paths, workspace) {
        Ok(pending) => Err(message(format!(
            "workspace {workspace:?} has pending transition {:?}; run zbrain reindex",
            pending.operation_id
        ))),
        Err(err) if err.is_not_found() => Ok(()),
        Err(err) => Err(message(format!(
            "workspace {workspace:?} pending transition is invalid: {err}"
        ))),
    }
}

/// Marks the index dirty before applying a pending journal.
pub fn recover_pending_transition_for_mutation(
    paths: &Paths,
    workspace: &str,
) -> Result<(), TransitionError> {
    let _lock =
        crate::coordination::acquire_workspace_lock(paths, workspace, true).map_err(message)?;
    recover_pending_transition_for_mutation_unlocked(paths, workspace)
}

pub fn recover_pending_transition_for_mutation_unlocked(
    paths: &Paths,
    workspace: &str,
) -> Result<(), TransitionError> {
    let pending = match read_pending_transition_unlocked(paths, workspace) {
        Ok(pending) => pending,
        Err(err) if err.is_not_found() => return Ok(()),
        Err(err) => {
            return Err(message(format!(
                "workspace {workspace:?} pending transition is invalid: {err}"
            )))
        }
    };
    begin_canonical_mutation_unlocked(paths, workspace).map_err(|err| {
        message(format!(
            "mark workspace dirty before pending transition recovery: {err}"
        ))
    })?;
    recover_pending_transition_unlocked(paths, workspace).map_err(|err| {
        message(format!(
            "recover pending transition {:?}: {err}",
            pending.operation_id
        ))
    })
}

pub fn recover_pending_transition(paths: &Paths, workspace: &str) -> Result<(), TransitionError> {
    let _lock =
        crate::coordination::acquire_workspace_lock(paths, workspace, true).map_err(message)?;
    recover_pending_transition_unlocked(paths, workspace)
}

pub fn recover_pending_transition_unlocked(
    paths: &Paths,
    workspace: &str,
) -> Result<(), TransitionError> {
    let pending = match read_pending_transition_unlocked(paths, workspace) {
        Ok(pending) => pending,
        Err(err) if err.is_not_found() => return Ok(()),
        Err(err) => return Err(err),
    };
    let journal_path = pending_transition_path(paths, workspace)?;

    struct TargetState {
        path: PathBuf,
        apply: bool,
    }
    let mut states: Vec<TargetState> = Vec::with_capacity(pending.targets.len());
    for target in &pending.targets {
        let path = resolve_target_path(paths, workspace, &target.path)?;
        reconcile_transition_capture(&path, target, &pending.operation_id)?;
        states.push(TargetState {
            apply: pending_target_action(&path, target)?,
            path,
        });
    }

    for (index, target) in pending.targets.iter().enumerate() {
        // Recovery first validates every target so a known mismatch prevents
        // partial writes, then revalidates immediately before each mutation.
        // The second check is what keeps an external edit made between those
        // phases from being silently overwritten by the journal.
        run_workspace_generation_test_hook(
            WORKSPACE_GENERATION_HOOK_TRANSITION_BEFORE_TARGET_VALIDATION,
        );
        let apply = pending_target_action(&states[index].path, target)?;
        if apply != states[index].apply {
            return Err(message(format!(
                "pending transition target {:?} changed during recovery",
                target.path
            )));
        }
        if !apply {
            continue;
        }
        if target.target_sha256 == TRANSITION_PREIMAGE_MISSING {
            delete_transition_file_if_preimage(
                &states[index].path,
                &target.preimage_sha256,
                &pending.operation_id,
            )
            .map_err(|err| {
                message(format!(
                    "delete pending transition target {:?}: {err}",
                    target.path
                ))
            })?;
        } else {
            write_transition_bytes_if_preimage(
                &states[index].path,
                &target.target_bytes,
                &target.preimage_sha256,
                &pending.operation_id,
            )
            .map_err(|err| {
                message(format!(
                    "apply pending transition target {:?}: {err}",
                    target.path
                ))
            })?;
        }
    }
    for (index, target) in pending.targets.iter().enumerate() {
        if target.target_sha256 == TRANSITION_PREIMAGE_MISSING {
            if states[index].path.exists() {
                return Err(message(format!(
                    "pending transition target {:?} still exists after deletion",
                    target.path
                )));
            }
            continue;
        }
        let contents = std::fs::read(&states[index].path).map_err(|err| {
            message(format!(
                "verify pending transition target {:?}: {err}",
                target.path
            ))
        })?;
        let got = transition_sha256(&contents);
        if got != target.target_sha256 {
            return Err(message(format!(
                "pending transition target {:?} did not reach target hash: got {got}, want {}",
                target.path, target.target_sha256
            )));
        }
    }
    std::fs::remove_file(&journal_path).map_err(|err| {
        message(format!(
            "remove completed pending transition journal: {err}"
        ))
    })?;
    Ok(())
}

fn pending_target_action(
    path: &Path,
    target: &PendingTransitionTarget,
) -> Result<bool, TransitionError> {
    let contents = match std::fs::read(path) {
        Ok(contents) => Some(contents),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(message(format!(
                "read pending transition target {:?}: {source}",
                target.path
            )))
        }
    };
    let target_absent = target.target_sha256 == TRANSITION_PREIMAGE_MISSING;
    match contents {
        None if target_absent => Ok(false),
        None if target.preimage_sha256 == TRANSITION_PREIMAGE_MISSING => Ok(true),
        None => Err(message(format!(
            "pending transition target {:?} is missing; expected preimage {}",
            target.path, target.preimage_sha256
        ))),
        Some(contents) => {
            let current = transition_sha256(&contents);
            if target_absent {
                if target.preimage_sha256 == TRANSITION_PREIMAGE_MISSING
                    || current != target.preimage_sha256
                {
                    return Err(message(format!(
                        "pending transition target {:?} preimage mismatch for deletion: got {current}, want {}",
                        target.path, target.preimage_sha256
                    )));
                }
                Ok(true)
            } else if current == target.target_sha256 {
                Ok(false)
            } else if target.preimage_sha256 == TRANSITION_PREIMAGE_MISSING {
                Err(message(format!(
                    "pending transition target {:?} exists but its preimage was missing",
                    target.path
                )))
            } else if current == target.preimage_sha256 {
                Ok(true)
            } else {
                Err(message(format!(
                    "pending transition target {:?} preimage mismatch: got {current}, want {} or {}",
                    target.path, target.preimage_sha256, target.target_sha256
                )))
            }
        }
    }
}

fn resolve_target_path(
    paths: &Paths,
    workspace: &str,
    relative: &str,
) -> Result<PathBuf, TransitionError> {
    crate::boundary::resolve_workspace_path(paths, workspace, relative).map_err(|err| {
        message(format!(
            "resolve pending transition target {relative:?}: {err}"
        ))
    })
}

pub fn validate_pending_transition(
    workspace: &str,
    pending: &PendingTransition,
) -> Result<(), TransitionError> {
    validate_pending_transition_inner(workspace, pending, false)
}

fn normalize_pending_transition(
    workspace: &str,
    pending: PendingTransition,
) -> Result<PendingTransition, TransitionError> {
    validate_pending_transition_inner(workspace, &pending, false)?;
    let mut normalized = pending;
    normalized
        .targets
        .sort_by(|left, right| left.path.cmp(&right.path));
    Ok(normalized)
}

fn validate_pending_transition_inner(
    workspace: &str,
    pending: &PendingTransition,
    require_sorted: bool,
) -> Result<(), TransitionError> {
    if !crate::paths::is_safe_workspace_name(workspace) {
        return Err(message("pending transition workspace is not safe"));
    }
    if pending.workspace != workspace {
        return Err(message(format!(
            "pending transition workspace {:?} does not match {workspace:?}",
            pending.workspace
        )));
    }
    if pending.operation_id.trim().is_empty() {
        return Err(message("pending transition operation_id is required"));
    }
    if !CLAIM_TRANSITION_KINDS.contains(&pending.kind.as_str()) {
        return Err(message(format!(
            "pending transition kind {:?} is not supported",
            pending.kind
        )));
    }
    if pending.targets.is_empty() {
        return Err(message("pending transition targets are required"));
    }
    let mut previous = String::new();
    for target in &pending.targets {
        if safe_relative_path(&target.path).is_err() {
            return Err(message(format!(
                "pending transition target {:?} is unsafe: unsafe relative path",
                target.path
            )));
        }
        if Path::new(&target.path)
            .components()
            .collect::<PathBuf>()
            .to_string_lossy()
            != target.path
        {
            return Err(message(format!(
                "pending transition target {:?} is not slash-normalized",
                target.path
            )));
        }
        if target.preimage_sha256 != TRANSITION_PREIMAGE_MISSING
            && !is_transition_sha256(&target.preimage_sha256)
        {
            return Err(message(format!(
                "pending transition target {:?} has invalid preimage hash",
                target.path
            )));
        }
        if target.target_sha256 != TRANSITION_PREIMAGE_MISSING
            && !is_transition_sha256(&target.target_sha256)
        {
            return Err(message(format!(
                "pending transition target {:?} has invalid target hash",
                target.path
            )));
        }
        if target.target_sha256 == TRANSITION_PREIMAGE_MISSING {
            if !target.target_bytes.is_empty() {
                return Err(message(format!(
                    "pending transition deletion target {:?} must not carry bytes",
                    target.path
                )));
            }
        } else if transition_sha256(&target.target_bytes) != target.target_sha256 {
            return Err(message(format!(
                "pending transition target {:?} target hash does not match target bytes",
                target.path
            )));
        }
        if target.preimage_sha256 == TRANSITION_PREIMAGE_MISSING
            && target.target_sha256 == TRANSITION_PREIMAGE_MISSING
        {
            return Err(message(format!(
                "pending transition target {:?} cannot transition from missing to missing",
                target.path
            )));
        }
        if !previous.is_empty() && target.path <= previous {
            if target.path == previous {
                return Err(message(format!(
                    "pending transition target {:?} is duplicated",
                    target.path
                )));
            }
            if require_sorted {
                return Err(message(format!(
                    "pending transition targets are not sorted at {:?}",
                    target.path
                )));
            }
        }
        previous = target.path.clone();
    }
    Ok(())
}

fn validate_pending_transition_directory(
    root: &Path,
    directory: &Path,
) -> Result<(), TransitionError> {
    let info = match std::fs::symlink_metadata(directory) {
        Ok(info) => info,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(source.into()),
    };
    if info.file_type().is_symlink() {
        return Err(message(
            "pending transition directory must not be a symlink",
        ));
    }
    if !info.is_dir() {
        return Err(message("pending transition directory is not a directory"));
    }
    let resolved = std::fs::canonicalize(directory)
        .map_err(|err| message(format!("resolve pending transition directory: {err}")))?;
    if !crate::boundary::path_within(root, &resolved) {
        return Err(message(
            "pending transition directory resolves outside workspace",
        ));
    }
    Ok(())
}

pub fn is_transition_sha256(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn transition_sha256(contents: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(contents);
    format!("sha256:{}", hex_lower(&hash.finalize()))
}

fn transition_capture_path(path: &Path, operation_id: &str) -> Result<PathBuf, TransitionError> {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| message("target path has no file name"))?;
    let digest = transition_sha256(operation_id.as_bytes());
    Ok(path.with_file_name(format!(".{file_name}.transition-{}.tmp", &digest[7..39])))
}

fn create_capture_file(path: &Path, contents: &[u8]) -> Result<(), TransitionError> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(RUNTIME_METADATA_MODE)
        .open(path)?;
    use std::io::Write as _;
    file.write_all(contents)?;
    file.sync_all()?;
    Ok(())
}

fn optional_file_sha256(path: &Path) -> Result<Option<String>, TransitionError> {
    match std::fs::read(path) {
        Ok(contents) => Ok(Some(transition_sha256(&contents))),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(source.into()),
    }
}

fn atomic_failure_is_unsupported(err: &TransitionError) -> bool {
    let TransitionError::Io(source) = err else {
        return false;
    };
    matches!(
        source.raw_os_error(),
        // EINVAL (Linux NFS), ENOSYS, EOPNOTSUPP/ENOTSUP on Linux and macOS.
        Some(22 | 38 | 45 | 95)
    )
}

fn rename_noreplace_best_effort(from: &Path, to: &Path) -> Result<(), TransitionError> {
    match atomic_rename_noreplace(from, to) {
        Ok(()) => Ok(()),
        Err(err) if atomic_failure_is_unsupported(&err) => {
            if to.exists() {
                return Err(message(format!(
                    "rename destination {} already exists",
                    to.display()
                )));
            }
            std::fs::rename(from, to).map_err(TransitionError::Io)
        }
        Err(err) => Err(err),
    }
}

fn reconcile_transition_capture(
    path: &Path,
    target: &PendingTransitionTarget,
    operation_id: &str,
) -> Result<(), TransitionError> {
    let capture = transition_capture_path(path, operation_id)?;
    if !capture.exists() {
        return Ok(());
    }
    let captured = std::fs::read(&capture).map_err(TransitionError::Io)?;
    let captured_hash = transition_sha256(&captured);
    let current = optional_file_sha256(path)?;
    let deletion = target.target_sha256 == TRANSITION_PREIMAGE_MISSING;
    let creation = target.preimage_sha256 == TRANSITION_PREIMAGE_MISSING;

    if deletion {
        if captured_hash == target.preimage_sha256 {
            match current.as_deref() {
                None => {
                    std::fs::remove_file(&capture).map_err(TransitionError::Io)?;
                    return Ok(());
                }
                Some(current) if current == target.preimage_sha256 => {
                    std::fs::remove_file(&capture).map_err(TransitionError::Io)?;
                    return Ok(());
                }
                // Compatibility with an interrupted exchange-based deletion
                // written by the previous implementation: the canonical path is
                // the empty placeholder and the capture is the valid preimage.
                Some(current) if current == transition_sha256(&[]) => {
                    std::fs::remove_file(path).map_err(TransitionError::Io)?;
                    std::fs::remove_file(&capture).map_err(TransitionError::Io)?;
                    return Ok(());
                }
                Some(_) => {
                    return Err(message(format!(
                        "pending transition deletion target {:?} exists concurrently with captured preimage {}; reconcile {} manually",
                        target.path,
                        capture.display(),
                        path.display()
                    )))
                }
            }
        }
        if current.is_none() {
            match rename_noreplace_best_effort(&capture, path) {
                Ok(()) => {
                    return Err(message(format!(
                        "pending transition deletion target {:?} changed before interruption; captured content was restored",
                        target.path
                    )))
                }
                Err(err) => {
                    return Err(message(format!(
                        "pending transition deletion target {:?} changed before interruption; captured content is preserved in {} and could not be restored: {err}",
                        target.path,
                        capture.display()
                    )))
                }
            }
        }
        return Err(message(format!(
            "pending transition deletion target {:?} has an unreconciled captured file {}; reconcile it manually",
            target.path,
            capture.display()
        )));
    }

    if creation {
        if current.is_none() || current.as_deref() == Some(target.target_sha256.as_str()) {
            std::fs::remove_file(&capture).map_err(TransitionError::Io)?;
            return Ok(());
        }
        return Err(message(format!(
            "pending transition creation target {:?} changed while a temporary file remained at {}",
            target.path,
            capture.display()
        )));
    }

    if captured_hash == target.target_sha256 {
        std::fs::remove_file(&capture).map_err(TransitionError::Io)?;
        return Ok(());
    }
    if captured_hash == target.preimage_sha256
        && current.as_deref() == Some(target.target_sha256.as_str())
    {
        std::fs::remove_file(&capture).map_err(TransitionError::Io)?;
        return Ok(());
    }
    if current.as_deref() == Some(target.preimage_sha256.as_str()) {
        // A crash before the atomic exchange can leave a partial temporary
        // replacement. It cannot be captured user content while the canonical
        // path is still the unchanged preimage.
        std::fs::remove_file(&capture).map_err(TransitionError::Io)?;
        return Ok(());
    }
    Err(message(format!(
        "pending transition target {:?} has captured content in {} that does not match its journal preimage; reconcile it manually",
        target.path,
        capture.display()
    )))
}

fn create_transition_temp_file(path: &Path, contents: &[u8]) -> Result<PathBuf, TransitionError> {
    let dir = path
        .parent()
        .ok_or_else(|| message("target path has no parent"))?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| message("target path has no file name"))?;
    for attempt in 0..64 {
        let candidate = dir.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            attempt
        ));
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(RUNTIME_METADATA_MODE)
            .open(&candidate)
        {
            Ok(mut file) => {
                use std::io::Write as _;
                file.write_all(contents)?;
                file.sync_all()?;
                drop(file);
                return Ok(candidate);
            }
            Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(source.into()),
        }
    }
    Err(message(
        "create transition temporary file: exhausted attempts",
    ))
}

fn path_cstring(path: &Path) -> Result<std::ffi::CString, TransitionError> {
    std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(|source| {
        message(format!(
            "encode transition path {}: {source}",
            path.display()
        ))
    })
}

#[cfg(target_os = "linux")]
fn atomic_exchange_paths(first: &Path, second: &Path) -> Result<(), TransitionError> {
    let first = path_cstring(first)?;
    let second = path_cstring(second)?;
    // SAFETY: both CStrings live for the duration of the syscall and refer to
    // paths in the same directory. renameat2 does not retain the pointers.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            first.as_ptr(),
            libc::AT_FDCWD,
            second.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn atomic_exchange_paths(first: &Path, second: &Path) -> Result<(), TransitionError> {
    let first = path_cstring(first)?;
    let second = path_cstring(second)?;
    // SAFETY: both CStrings live for the duration of the syscall and refer to
    // paths in the same directory. renamex_np does not retain the pointers.
    let rc = unsafe { libc::renamex_np(first.as_ptr(), second.as_ptr(), libc::RENAME_SWAP) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn atomic_exchange_paths(_first: &Path, _second: &Path) -> Result<(), TransitionError> {
    Err(message(
        "atomic path exchange is unsupported on this platform",
    ))
}

#[cfg(target_os = "linux")]
fn atomic_rename_noreplace(from: &Path, to: &Path) -> Result<(), TransitionError> {
    let from = path_cstring(from)?;
    let to = path_cstring(to)?;
    // SAFETY: both CStrings live for the duration of the syscall and refer to
    // paths in the same directory. renameat2 does not retain the pointers.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn atomic_rename_noreplace(from: &Path, to: &Path) -> Result<(), TransitionError> {
    let from = path_cstring(from)?;
    let to = path_cstring(to)?;
    // SAFETY: both CStrings live for the duration of the syscall and refer to
    // paths in the same directory. renamex_np does not retain the pointers.
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn atomic_rename_noreplace(_from: &Path, _to: &Path) -> Result<(), TransitionError> {
    Err(message(
        "atomic no-replace rename is unsupported on this platform",
    ))
}

pub fn write_transition_bytes_atomic(path: &Path, contents: &[u8]) -> Result<(), TransitionError> {
    let temporary_path = create_transition_temp_file(path, contents)?;
    let result = (|| -> Result<(), TransitionError> {
        std::fs::rename(&temporary_path, path)?;
        ensure_file_mode(path, RUNTIME_METADATA_MODE)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary_path);
    }
    result
}

/// Atomically exchanges the target with a fully written replacement, then
/// validates the captured inode's bytes. Validation after the exchange is the
/// point: because the exchange itself is atomic, the captured path is exactly
/// what occupied the target at the replacement instant. A mismatch means a
/// non-cooperating writer changed the target after the earlier preimage check;
/// restore that captured content best-effort and fail the transition instead
/// of silently erasing it.
fn write_transition_bytes_if_preimage(
    path: &Path,
    contents: &[u8],
    preimage_sha256: &str,
    operation_id: &str,
) -> Result<(), TransitionError> {
    if preimage_sha256 == TRANSITION_PREIMAGE_MISSING {
        let temporary_path = create_transition_temp_file(path, contents)?;
        let result = (|| -> Result<(), TransitionError> {
            match atomic_rename_noreplace(&temporary_path, path) {
                Ok(()) => Ok(()),
                Err(err) if atomic_failure_is_unsupported(&err) => {
                    if path.exists() {
                        return Err(message(format!(
                            "publish new transition target {:?}: target appeared concurrently",
                            path.file_name().unwrap_or_default()
                        )));
                    }
                    std::fs::rename(&temporary_path, path).map_err(TransitionError::Io)
                }
                Err(err) => Err(message(format!(
                    "publish new transition target {:?} without replacing existing content: {err}",
                    path.file_name().unwrap_or_default()
                ))),
            }?;
            ensure_file_mode(path, RUNTIME_METADATA_MODE)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary_path);
        }
        return result;
    }

    let replacement = transition_capture_path(path, operation_id)?;
    create_capture_file(&replacement, contents)?;
    let replacement_hash = transition_sha256(contents);
    let mut exchanged = false;
    let result = (|| -> Result<(), TransitionError> {
        run_workspace_generation_test_hook(WORKSPACE_GENERATION_HOOK_BEFORE_CANONICAL_WRITE);
        if let Err(err) = atomic_exchange_paths(&replacement, path) {
            if atomic_failure_is_unsupported(&err) {
                // NFS and some other filesystems do not implement atomic exchange.
                // Keep those workspaces usable with the strongest portable check:
                // re-read immediately before the atomic rename. This is narrower
                // than exchange semantics, but it never leaves recovery blocked.
                let current = std::fs::read(path).map_err(TransitionError::Io)?;
                if transition_sha256(&current) != preimage_sha256 {
                    return Err(message(format!(
                        "pending transition target {:?} changed before replacement",
                        path.file_name().unwrap_or_default()
                    )));
                }
                return write_transition_bytes_atomic(path, contents);
            }
            return Err(message(format!(
                "exchange transition target {:?}: {err}",
                path.file_name().unwrap_or_default()
            )));
        }
        exchanged = true;
        let captured = std::fs::read(&replacement).map_err(|err| {
            message(format!(
                "read captured transition preimage {:?}: {err}",
                path.file_name().unwrap_or_default()
            ))
        })?;
        if transition_sha256(&captured) != preimage_sha256 {
            let restore = atomic_exchange_paths(&replacement, path);
            if restore.is_err() {
                // Keep the captured inode as a temporary file when the swap-back
                // fails; deleting it here would destroy the only copy of the
                // concurrent write we are refusing to overwrite.
                return Err(message(format!(
                    "pending transition target {:?} changed during atomic replacement; captured content could not be restored and was left in {}",
                    path.file_name().unwrap_or_default(),
                    replacement.display()
                )));
            }
            let leftover = std::fs::read(&replacement).unwrap_or_default();
            if transition_sha256(&leftover) == replacement_hash {
                let _ = std::fs::remove_file(&replacement);
                return Err(message(format!(
                    "pending transition target {:?} changed during atomic replacement; captured content was restored",
                    path.file_name().unwrap_or_default()
                )));
            }
            return Err(message(format!(
                "pending transition target {:?} changed during atomic replacement; captured content was restored and a newer replacement is preserved in {}",
                path.file_name().unwrap_or_default(),
                replacement.display()
            )));
        }
        ensure_file_mode(path, RUNTIME_METADATA_MODE)?;
        Ok(())
    })();
    if result.is_ok() || !exchanged {
        let _ = std::fs::remove_file(&replacement);
    }
    result
}

fn delete_transition_file_if_preimage(
    path: &Path,
    preimage_sha256: &str,
    operation_id: &str,
) -> Result<(), TransitionError> {
    let capture = transition_capture_path(path, operation_id)?;
    if capture.exists() {
        return Err(message(format!(
            "transition capture path {} already exists",
            capture.display()
        )));
    }
    run_workspace_generation_test_hook(WORKSPACE_GENERATION_HOOK_BEFORE_CANONICAL_WRITE);
    rename_noreplace_best_effort(path, &capture).map_err(|err| {
        message(format!(
            "move transition deletion target {:?} aside: {err}",
            path.file_name().unwrap_or_default()
        ))
    })?;
    let captured = std::fs::read(&capture).map_err(|err| {
        message(format!(
            "read captured transition deletion preimage {:?}: {err}",
            path.file_name().unwrap_or_default()
        ))
    })?;
    if transition_sha256(&captured) != preimage_sha256 {
        if path.exists() {
            return Err(message(format!(
                "pending transition deletion target {:?} changed before deletion and a newer file exists; captured content is preserved in {}",
                path.file_name().unwrap_or_default(),
                capture.display()
            )));
        }
        return match rename_noreplace_best_effort(&capture, path) {
            Ok(()) => Err(message(format!(
                "pending transition deletion target {:?} changed before deletion; captured content was restored",
                path.file_name().unwrap_or_default()
            ))),
            Err(err) => Err(message(format!(
                "pending transition deletion target {:?} changed before deletion; captured content is preserved in {} and could not be restored: {err}",
                path.file_name().unwrap_or_default(),
                capture.display()
            ))),
        };
    }
    std::fs::remove_file(&capture).map_err(|err| {
        message(format!(
            "delete captured transition target {:?}: {err}",
            path.file_name().unwrap_or_default()
        ))
    })?;
    Ok(())
}

mod base64_bytes {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(value))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;
    use crate::config::ensure_config;
    use crate::paths::Options;
    use chrono::{TimeZone, Utc};

    fn fixture(name: &str) -> (PathBuf, Paths) {
        let dir =
            std::env::temp_dir().join(format!("zbrain-transition-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Paths::resolve(Options {
            cwd: Some(dir.clone()),
            home_dir: Some(dir.clone()),
            runtime_dir: Some(dir.join(".zbrain")),
        })
        .unwrap();
        paths.key_dir = crate::signing::test_key_dir();
        ensure_config(&paths.config_file).unwrap();
        let clock = FixedClock::new(Utc.with_ymd_and_hms(2026, 7, 30, 9, 0, 0).unwrap());
        crate::workspace::create_workspace(&paths, "research", &clock).unwrap();
        (dir, paths)
    }

    fn pending_target(path: &str, before: &[u8], target: &[u8]) -> PendingTransitionTarget {
        PendingTransitionTarget {
            path: path.into(),
            preimage_sha256: transition_sha256(before),
            target_sha256: transition_sha256(target),
            target_bytes: target.to_vec(),
        }
    }

    fn assert_file_bytes(path: &Path, want: &[u8]) {
        let got = std::fs::read(path).unwrap();
        assert_eq!(got, want, "{}", path.display());
    }

    fn assert_no_pending_transition(paths: &Paths, workspace: &str) {
        let path = pending_transition_path(paths, workspace).unwrap();
        assert!(!path.exists(), "pending transition journal still exists");
    }

    #[test]
    fn transition_journal_path() {
        let (dir, paths) = fixture("journal-path");
        let journal_path = pending_transition_path(&paths, "research").unwrap();
        let workspace_root = crate::boundary::validate_workspace(&paths, "research").unwrap();
        assert_eq!(
            journal_path,
            workspace_root
                .join(".zbrain")
                .join(PENDING_TRANSITION_FILE_NAME)
        );
        assert!(
            !journal_path.parent().unwrap().exists(),
            "journal directory must not be created by path resolution"
        );
        assert!(pending_transition_path(&paths, "../outside").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transition_journal() {
        let (dir, paths) = fixture("journal");
        let first_path = paths.workspaces_dir.join("research/wiki/projects/first.md");
        let second_path = paths
            .workspaces_dir
            .join("research/wiki/projects/second.md");
        std::fs::write(&first_path, b"first before\n").unwrap();
        std::fs::write(&second_path, b"second before\n").unwrap();
        let pending = PendingTransition {
            operation_id: "txn_test".into(),
            kind: "supersede".into(),
            workspace: "research".into(),
            targets: vec![
                pending_target(
                    "wiki/projects/second.md",
                    b"second before\n",
                    b"second after\n",
                ),
                pending_target(
                    "wiki/projects/first.md",
                    b"first before\n",
                    b"first after\n",
                ),
            ],
        };
        write_pending_transition(&paths, "research", pending.clone()).unwrap();
        let read = read_pending_transition(&paths, "research").unwrap();
        assert_eq!(read.targets.len(), 2);
        assert_eq!(read.targets[0].path, "wiki/projects/first.md");
        assert_eq!(read.targets[1].path, "wiki/projects/second.md");
        assert_eq!(read.targets[0].target_bytes, b"first after\n");
        assert_eq!(read.targets[1].target_bytes, b"second after\n");
        // Second publish must fail: the journal is exclusive.
        assert!(write_pending_transition(&paths, "research", pending).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transition_recovery() {
        let (dir, paths) = fixture("recovery");
        let first_path = paths.workspaces_dir.join("research/wiki/projects/first.md");
        let second_path = paths
            .workspaces_dir
            .join("research/wiki/projects/second.md");
        std::fs::write(&first_path, b"first before\n").unwrap();
        std::fs::write(&second_path, b"second before\n").unwrap();
        write_pending_transition(
            &paths,
            "research",
            PendingTransition {
                operation_id: "txn_recovery".into(),
                kind: "supersede".into(),
                workspace: "research".into(),
                targets: vec![
                    pending_target(
                        "wiki/projects/first.md",
                        b"first before\n",
                        b"first after\n",
                    ),
                    pending_target(
                        "wiki/projects/second.md",
                        b"second before\n",
                        b"second after\n",
                    ),
                ],
            },
        )
        .unwrap();
        // Simulate an interruption after the first canonical rename.
        std::fs::write(&first_path, b"first after\n").unwrap();
        recover_pending_transition(&paths, "research").unwrap();
        assert_file_bytes(&first_path, b"first after\n");
        assert_file_bytes(&second_path, b"second after\n");
        assert_no_pending_transition(&paths, "research");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transition_recovery_at_each_rename() {
        for interruption in 0..=2 {
            let (dir, paths) = fixture(&format!("each-{interruption}"));
            let files = [
                (
                    "wiki/projects/first.md",
                    &b"first before\n"[..],
                    &b"first after\n"[..],
                ),
                (
                    "wiki/projects/second.md",
                    &b"second before\n"[..],
                    &b"second after\n"[..],
                ),
            ];
            for (relative, before, _target) in files {
                std::fs::write(paths.workspaces_dir.join("research").join(relative), before)
                    .unwrap();
            }
            write_pending_transition(
                &paths,
                "research",
                PendingTransition {
                    operation_id: "txn_each_rename".into(),
                    kind: "supersede".into(),
                    workspace: "research".into(),
                    targets: vec![
                        pending_target(files[0].0, files[0].1, files[0].2),
                        pending_target(files[1].0, files[1].1, files[1].2),
                    ],
                },
            )
            .unwrap();
            for file in files.iter().take(interruption) {
                std::fs::write(paths.workspaces_dir.join("research").join(file.0), file.2).unwrap();
            }
            recover_pending_transition(&paths, "research").unwrap();
            for (relative, _before, target) in files {
                assert_file_bytes(
                    &paths.workspaces_dir.join("research").join(relative),
                    target,
                );
            }
            assert_no_pending_transition(&paths, "research");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn transition_recovery_idempotent() {
        let (dir, paths) = fixture("idempotent");
        let path = paths.workspaces_dir.join("research/wiki/projects/claim.md");
        std::fs::write(&path, b"before\n").unwrap();
        write_pending_transition(
            &paths,
            "research",
            PendingTransition {
                operation_id: "txn_idempotent".into(),
                kind: "supersede".into(),
                workspace: "research".into(),
                targets: vec![pending_target(
                    "wiki/projects/claim.md",
                    b"before\n",
                    b"target\n",
                )],
            },
        )
        .unwrap();
        recover_pending_transition(&paths, "research").unwrap();
        recover_pending_transition(&paths, "research").unwrap();
        assert_file_bytes(&path, b"target\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transition_preimage_mismatch() {
        let (dir, paths) = fixture("mismatch");
        let first_path = paths.workspaces_dir.join("research/wiki/projects/first.md");
        let second_path = paths
            .workspaces_dir
            .join("research/wiki/projects/second.md");
        std::fs::write(&first_path, b"first before\n").unwrap();
        std::fs::write(&second_path, b"unexpected\n").unwrap();
        write_pending_transition(
            &paths,
            "research",
            PendingTransition {
                operation_id: "txn_mismatch".into(),
                kind: "supersede".into(),
                workspace: "research".into(),
                targets: vec![
                    pending_target(
                        "wiki/projects/first.md",
                        b"first before\n",
                        b"first after\n",
                    ),
                    pending_target(
                        "wiki/projects/second.md",
                        b"second before\n",
                        b"second after\n",
                    ),
                ],
            },
        )
        .unwrap();
        let err = recover_pending_transition(&paths, "research")
            .unwrap_err()
            .to_string();
        assert!(err.contains("preimage mismatch"), "{err}");
        assert_file_bytes(&first_path, b"first before\n");
        assert_file_bytes(&second_path, b"unexpected\n");
        assert!(read_pending_transition(&paths, "research").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transition_journal_rejects_unsafe_or_malformed_targets() {
        let (dir, paths) = fixture("malformed");
        let base = PendingTransition {
            operation_id: "txn_invalid".into(),
            kind: "supersede".into(),
            workspace: "research".into(),
            targets: vec![pending_target(
                "wiki/projects/claim.md",
                b"before\n",
                b"target\n",
            )],
        };
        struct Case {
            name: &'static str,
            mutate: Box<dyn Fn(&mut PendingTransition)>,
        }
        let cases = vec![
            Case {
                name: "path escape",
                mutate: Box::new(|pending: &mut PendingTransition| {
                    pending.targets[0].path = "../outside".into();
                }),
            },
            Case {
                name: "duplicate target",
                mutate: Box::new(|pending: &mut PendingTransition| {
                    let duplicate = pending.targets[0].clone();
                    pending.targets.push(duplicate);
                }),
            },
            Case {
                name: "target bytes hash mismatch",
                mutate: Box::new(|pending: &mut PendingTransition| {
                    pending.targets[0].target_sha256 = transition_sha256(b"other\n");
                }),
            },
        ];
        for case in cases {
            let mut candidate = base.clone();
            (case.mutate)(&mut candidate);
            assert!(
                write_pending_transition(&paths, "research", candidate).is_err(),
                "{}",
                case.name
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_transition_bytes_atomic_errors() {
        let tmp = std::env::temp_dir().join(format!("zbrain-tbytes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let success_path = tmp.join("success.md");
        write_transition_bytes_atomic(&success_path, b"hello\n").unwrap();
        assert_eq!(std::fs::read(&success_path).unwrap(), b"hello\n");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&success_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        // CreateTemp failure: parent is a file, not a directory.
        let blocker = tmp.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        assert!(write_transition_bytes_atomic(&blocker.join("target.md"), b"content").is_err());
        // Rename failure: target is an existing directory.
        let dir_target = tmp.join("dirTarget");
        std::fs::create_dir(&dir_target).unwrap();
        assert!(write_transition_bytes_atomic(&dir_target, b"content").is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn check_pending_transition_coverage() {
        let (dir, paths) = fixture("check");
        assert!(check_pending_transition(&paths, "research").is_ok());
        write_pending_transition(
            &paths,
            "research",
            PendingTransition {
                operation_id: "txn_check".into(),
                kind: "supersede".into(),
                workspace: "research".into(),
                targets: vec![pending_target(
                    "wiki/projects/check.md",
                    b"before\n",
                    b"after\n",
                )],
            },
        )
        .unwrap();
        std::fs::create_dir_all(paths.workspaces_dir.join("research/wiki/projects")).unwrap();
        std::fs::write(
            paths.workspaces_dir.join("research/wiki/projects/check.md"),
            b"before\n",
        )
        .unwrap();
        let err = check_pending_transition(&paths, "research")
            .unwrap_err()
            .to_string();
        assert!(err.contains("pending transition"), "{err}");
        let journal_path = pending_transition_path(&paths, "research").unwrap();
        std::fs::write(&journal_path, b"not json").unwrap();
        let err = check_pending_transition(&paths, "research")
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid"), "{err}");
        assert!(check_pending_transition(&paths, "../outside").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_pending_transition_coverage() {
        let valid = PendingTransition {
            operation_id: "txn_valid".into(),
            kind: "approve".into(),
            workspace: "research".into(),
            targets: vec![pending_target(
                "wiki/projects/valid.md",
                b"before\n",
                b"after\n",
            )],
        };
        validate_pending_transition("research", &valid).unwrap();

        let mut invalid = valid.clone();
        invalid.workspace = "other".into();
        assert!(validate_pending_transition("research", &invalid).is_err());

        let mut invalid = valid.clone();
        invalid.operation_id = String::new();
        assert!(validate_pending_transition("research", &invalid).is_err());

        let mut invalid = valid;
        invalid.kind = "unknown".into();
        assert!(validate_pending_transition("research", &invalid).is_err());
    }

    #[test]
    fn transition_coverage_extras() {
        assert!(!is_transition_sha256("sha256:zzzz"));
        assert!(!is_transition_sha256(&format!("sha256:{}", "a".repeat(63))));
        assert_eq!(transition_sha256(b"test").len(), "sha256:".len() + 64);
        let id = new_pending_transition_id().unwrap();
        assert!(id.starts_with("txn_"), "{id}");

        let (dir, paths) = fixture("symlink-journal");
        let workspace_root = crate::boundary::validate_workspace(&paths, "research").unwrap();
        let zbrain_dir = workspace_root.join(".zbrain");
        let _ = std::fs::remove_dir_all(&zbrain_dir);
        let outside = dir.join("outside-control");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &zbrain_dir).unwrap();
        assert!(pending_transition_path(&paths, "research").is_err());
        std::fs::remove_file(&zbrain_dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A journal written by an earlier release (literal bytes, not produced by
    /// the current writer) must still recover, and the writer must still emit
    /// the same layout.
    #[test]
    fn transition_recovers_old_format_journal() {
        const OLD_JOURNAL: &str = r#"{
  "operation_id": "txn_00112233445566778899aabbccddeeff",
  "kind": "supersede",
  "workspace": "research",
  "targets": [
    {
      "path": "wiki/projects/a.md",
      "preimage_sha256": "sha256:3cd58b89fd72640b063ff03fd8fb5fb03803aa0167f055774f7f3a26ce608151",
      "target_sha256": "sha256:d96413af59a063bd4c6cd85b0c4be5381b9aef2d8d72f61b8dc4b2418a37ddd4",
      "target_bytes": "YiBhZnRlcgo="
    },
    {
      "path": "wiki/projects/second.md",
      "preimage_sha256": "sha256:5a1dca75354b3de70a564122d27642f47a60a379a482183ee8b31dd06e9ced88",
      "target_sha256": "sha256:eaf00330ac76bc9921b812bdcc81be325452f88172bfc41ba750057c4f700b24",
      "target_bytes": "c2Vjb25kIGFmdGVyCg=="
    }
  ]
}
"#;
        let (dir, paths) = fixture("old-journal");
        let a_path = paths.workspaces_dir.join("research/wiki/projects/a.md");
        let second_path = paths
            .workspaces_dir
            .join("research/wiki/projects/second.md");
        std::fs::write(&a_path, b"b before\n").unwrap();
        std::fs::write(&second_path, b"second before\n").unwrap();
        let journal_path = pending_transition_path(&paths, "research").unwrap();
        crate::paths::ensure_directory_mode(
            journal_path.parent().unwrap(),
            crate::paths::RUNTIME_DIRECTORY_MODE,
        )
        .unwrap();
        std::fs::write(&journal_path, OLD_JOURNAL).unwrap();
        ensure_file_mode(&journal_path, RUNTIME_METADATA_MODE).unwrap();

        let pending = read_pending_transition(&paths, "research").unwrap();
        assert_eq!(pending.targets[0].target_bytes, b"b after\n");
        assert_eq!(pending.targets[1].target_bytes, b"second after\n");
        recover_pending_transition(&paths, "research").unwrap();
        assert_file_bytes(&a_path, b"b after\n");
        assert_file_bytes(&second_path, b"second after\n");
        assert_no_pending_transition(&paths, "research");

        write_pending_transition(&paths, "research", pending).unwrap();
        assert_file_bytes(&journal_path, OLD_JOURNAL.as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
