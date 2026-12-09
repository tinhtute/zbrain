//! termination.rs — the owner-signed termination set for revoke and supersede.
//!
//! Every revoke or supersede appends one line to a per-workspace set at
//! `{workspace}/lifecycle/terminations.jsonl` (`0600`, dir `0700`). Each line
//! is one canonical JSON object `{workspace, id, digest, kind, at, by}`
//! ending in `\n`. A constant-size head in the owner key directory,
//! `{key_dir}/heads/{runtime_hash}/{workspace}.yaml` (`0600`, dirs `0700`),
//! signs the line count and the sha256 of the set bytes with the owner key
//! under the `zbrain.termination/v1` domain. A writer who can edit
//! `ZBRAIN_HOME` but cannot use the key therefore cannot drop, change or add a
//! line without the head failing to verify.
//!
//! `runtime_hash` is the sha256 of the realpath of the runtime directory, so a
//! symlinked `ZBRAIN_HOME` finds the same head and a different runtime never
//! shares one.
//!
//! An append writes an intent file `{workspace}.pending` beside the head first.
//! It holds the sha256 of the one line about to be appended, then that line;
//! while it exists readers fail closed, and only `resolve_intent` (run by the
//! next lifecycle command under the workspace lock) clears it. Holding the
//! line lets recovery truncate a torn tail only when it is a byte prefix of
//! the intended line.
//!
//! Callers hold the workspace lock around every mutating call.

use std::collections::HashMap;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use ed25519_dalek::Signer as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::signing::{self, KeyError, KeyStore};
use crate::yaml::{self, Yaml, YamlStyle};

pub const HEAD_SCHEMA: &str = "zbrain.termination-head/v1";
pub const TERMINATION_SIGNING_DOMAIN: &str = "zbrain.termination/v1";
pub const KIND_REVOKED: &str = "revoked";
pub const KIND_SUPERSEDED: &str = "superseded";
/// Test hook boundary between the fsynced set line and the head write.
pub const TERMINATION_HOOK_AFTER_LINE: &str = "termination-after-line";

const SET_DIR: &str = "lifecycle";
const SET_FILE: &str = "terminations.jsonl";
const HEADS_DIR: &str = "heads";
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;
const HEAD_FIELDS: [&str; 7] = [
    "schema",
    "workspace",
    "counter",
    "set_digest",
    "signed_at",
    "key_id",
    "sig",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminationError {
    /// No head exists for this workspace: it was never created or seeded.
    NoHead,
    /// The head verifies but the set on disk is not what it signs.
    HeadMismatch(String),
    /// The head signature, its key, or the key's validity window fails.
    BadSignature(String),
    /// An append was interrupted; `resolve_intent` must run first.
    PendingIntent(PathBuf),
    /// Malformed files, loose modes, placement, I/O, or a refused operation.
    Invalid(String),
}

impl std::fmt::Display for TerminationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoHead => f.write_str("termination head is missing; the workspace is not seeded"),
            Self::HeadMismatch(message) => {
                write!(f, "termination set does not match its head: {message}")
            }
            Self::BadSignature(message) => {
                write!(f, "termination head signature is invalid: {message}")
            }
            Self::PendingIntent(path) => write!(
                f,
                "a termination write was interrupted ({}); run a lifecycle command to resolve it",
                path.display()
            ),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for TerminationError {}

fn invalid(message: impl Into<String>) -> TerminationError {
    TerminationError::Invalid(message.into())
}

fn key_invalid(err: KeyError) -> TerminationError {
    TerminationError::Invalid(err.to_string())
}

/// One line of the set. Field order is the canonical encoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminationEntry {
    pub workspace: String,
    pub id: String,
    pub digest: String,
    pub kind: String,
    pub at: String,
    pub by: String,
}

impl TerminationEntry {
    fn validate(&self, workspace: &str) -> Result<(), TerminationError> {
        if self.workspace != workspace {
            return Err(invalid(format!(
                "termination entry workspace {:?} is not {workspace:?}",
                self.workspace
            )));
        }
        if !crate::claims::is_claim_id(&self.id) {
            return Err(invalid(format!(
                "termination entry id {:?} is not a claim id",
                self.id
            )));
        }
        let digest_ok = self
            .digest
            .strip_prefix("sha256:")
            .is_some_and(crate::index_state::is_sha256_digest);
        if !digest_ok {
            return Err(invalid(format!(
                "termination entry {} digest is not sha256:<64 hex>",
                self.id
            )));
        }
        if self.kind != KIND_REVOKED && self.kind != KIND_SUPERSEDED {
            return Err(invalid(format!(
                "termination entry {} kind {:?} must be revoked or superseded",
                self.id, self.kind
            )));
        }
        crate::clock::parse_rfc3339(&self.at).map_err(|_| {
            invalid(format!(
                "termination entry {} at {:?} is not RFC3339",
                self.id, self.at
            ))
        })?;
        if self.by.trim().is_empty() {
            return Err(invalid(format!("termination entry {} has no by", self.id)));
        }
        Ok(())
    }

    /// The canonical line: compact JSON in field order, then `\n`.
    fn encode(&self) -> Result<Vec<u8>, TerminationError> {
        let mut line = serde_json::to_vec(self)
            .map_err(|err| invalid(format!("encode termination entry: {err}")))?;
        line.push(b'\n');
        Ok(line)
    }
}

/// The signed head fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub workspace: String,
    pub counter: u64,
    pub set_digest: String,
    pub signed_at: String,
    pub key_id: String,
    pub sig: String,
}

/// A set whose bytes match a verified head.
#[derive(Debug, Clone)]
pub struct VerifiedSet {
    head: Head,
    entries: Vec<TerminationEntry>,
    /// Claim id to the index of its earliest entry.
    index: HashMap<String, usize>,
}

impl VerifiedSet {
    pub fn head(&self) -> &Head {
        &self.head
    }

    pub fn entries(&self) -> &[TerminationEntry] {
        &self.entries
    }

    /// The entry that terminates claim `id`: membership is by id at every
    /// digest (the entry's digest is informational). With several entries
    /// for one id, the one with the earliest `at`.
    pub fn get(&self, id: &str) -> Option<&TerminationEntry> {
        self.index.get(id).map(|&at| &self.entries[at])
    }

    pub fn contains(&self, id: &str) -> bool {
        self.index.contains_key(id)
    }
}

/// The termination time of each terminated claim id: the earliest `at` of
/// its entries. Membership is by id; the stored digest does not narrow it.
pub fn earliest_by_id(
    entries: &[TerminationEntry],
) -> Result<HashMap<String, DateTime<Utc>>, TerminationError> {
    Ok(earliest_index(entries)?
        .into_iter()
        .map(|(id, (_, at))| (id, at))
        .collect())
}

fn earliest_index(
    entries: &[TerminationEntry],
) -> Result<HashMap<String, (usize, DateTime<Utc>)>, TerminationError> {
    let mut earliest: HashMap<String, (usize, DateTime<Utc>)> = HashMap::new();
    for (position, entry) in entries.iter().enumerate() {
        let at = crate::clock::parse_rfc3339(&entry.at).map_err(|_| {
            invalid(format!(
                "termination entry {} at {:?} is not RFC3339",
                entry.id, entry.at
            ))
        })?;
        match earliest.get(&entry.id) {
            Some(&(_, seen)) if seen <= at => {}
            _ => {
                earliest.insert(entry.id.clone(), (position, at));
            }
        }
    }
    Ok(earliest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendOutcome {
    Appended,
    /// The claim id was already in the set; nothing changed.
    Duplicate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentOutcome {
    /// No intent was pending.
    None,
    /// The intended line was on disk one past the head; the head now covers it.
    Accepted,
    /// The set is exactly what the head signs; the intent was dropped.
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateOutcome {
    Created,
    /// A verified empty head was already there.
    Existing,
}

/// Where a workspace stands before seeding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedState {
    /// A head (or a pending intent) exists and verifies with its set.
    Seeded,
    /// No head and no intent: the workspace still needs its seed.
    Unseeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedOutcome {
    Seeded,
    /// A head already verifies; seeding is a no-op.
    AlreadySeeded,
}

/// The set path relative to the workspace root, as the trust-input manifest
/// records it.
pub const SET_RELATIVE_PATH: &str = "lifecycle/terminations.jsonl";

/// `{workspace_root}/lifecycle/terminations.jsonl`.
pub fn set_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join(SET_DIR).join(SET_FILE)
}

/// sha256 hex of the realpath of `runtime_dir`. A missing runtime is an error.
pub fn runtime_hash(runtime_dir: &Path) -> Result<String, TerminationError> {
    let real = std::fs::canonicalize(runtime_dir).map_err(|err| {
        invalid(format!(
            "resolve runtime directory {}: {err}",
            runtime_dir.display()
        ))
    })?;
    Ok(sha256_hex(real.as_os_str().as_bytes()))
}

/// `{key_dir}/heads/{runtime_hash}/{workspace}.yaml`.
pub fn head_path(
    key_dir: &Path,
    runtime_dir: &Path,
    workspace: &str,
) -> Result<PathBuf, TerminationError> {
    Ok(head_dir(key_dir, runtime_dir)?.join(head_file_name(workspace)?))
}

/// `{workspace}.pending` beside the head.
pub fn intent_path(
    key_dir: &Path,
    runtime_dir: &Path,
    workspace: &str,
) -> Result<PathBuf, TerminationError> {
    Ok(head_dir(key_dir, runtime_dir)?.join(intent_file_name(workspace)?))
}

fn head_dir(key_dir: &Path, runtime_dir: &Path) -> Result<PathBuf, TerminationError> {
    Ok(key_dir.join(HEADS_DIR).join(runtime_hash(runtime_dir)?))
}

fn check_workspace(workspace: &str) -> Result<(), TerminationError> {
    if crate::paths::is_safe_workspace_name(workspace) {
        Ok(())
    } else {
        Err(invalid(format!("unsafe workspace name {workspace:?}")))
    }
}

fn head_file_name(workspace: &str) -> Result<String, TerminationError> {
    check_workspace(workspace)?;
    Ok(format!("{workspace}.yaml"))
}

fn intent_file_name(workspace: &str) -> Result<String, TerminationError> {
    check_workspace(workspace)?;
    Ok(format!("{workspace}.pending"))
}

/// The byte-exact signed message.
fn head_message(
    workspace: &str,
    counter: u64,
    set_digest: &str,
    signed_at: &str,
    key_id: &str,
) -> Vec<u8> {
    format!(
        "{TERMINATION_SIGNING_DOMAIN}\n{workspace}\n{counter}\n{set_digest}\n{signed_at}\n{key_id}"
    )
    .into_bytes()
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn exists(path: &Path) -> Result<bool, TerminationError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(invalid(format!("stat {}: {err}", path.display()))),
    }
}

/// Resolved, checked locations for one workspace. Read-only.
struct Location {
    head_dir: PathBuf,
    head: PathBuf,
    intent: PathBuf,
    set: PathBuf,
}

fn locate(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
) -> Result<Location, TerminationError> {
    signing::check_placement(store.dir(), runtime_dir).map_err(key_invalid)?;
    signing::check_directory(store.dir()).map_err(key_invalid)?;
    let head_dir = head_dir(store.dir(), runtime_dir)?;
    Ok(Location {
        head: head_dir.join(head_file_name(workspace)?),
        intent: head_dir.join(intent_file_name(workspace)?),
        head_dir,
        set: set_path(workspace_root),
    })
}

impl Location {
    /// Check the head directories when they exist; `false` when either is
    /// missing (no head can exist then).
    fn head_dirs_present(&self) -> Result<bool, TerminationError> {
        let heads = self.head_dir.parent().unwrap_or(&self.head_dir);
        for dir in [heads, self.head_dir.as_path()] {
            if !exists(dir)? {
                return Ok(false);
            }
            signing::check_directory(dir).map_err(key_invalid)?;
        }
        Ok(true)
    }

    fn create_head_dirs(&self) -> Result<(), TerminationError> {
        let heads = self.head_dir.parent().unwrap_or(&self.head_dir);
        for dir in [heads, self.head_dir.as_path()] {
            if !exists(dir)? {
                // Concurrent creators (other workspaces) may race here.
                match std::fs::DirBuilder::new().mode(DIR_MODE).create(dir) {
                    Ok(()) => {
                        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(DIR_MODE))
                            .map_err(|err| {
                                invalid(format!("set mode on {}: {err}", dir.display()))
                            })?;
                        // Make the new directory entry durable in its parent.
                        sync_dir(dir.parent().unwrap_or(dir))?;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => {
                        return Err(invalid(format!("create {}: {err}", dir.display())));
                    }
                }
            }
            signing::check_directory(dir).map_err(key_invalid)?;
        }
        Ok(())
    }

    fn intent_pending(&self) -> Result<bool, TerminationError> {
        Ok(self.head_dirs_present()? && exists(&self.intent)?)
    }

    fn head_present(&self) -> Result<bool, TerminationError> {
        Ok(self.head_dirs_present()? && exists(&self.head)?)
    }
}

/// Parse and validate the head file strictly: exact key set and the
/// canonical encoding this module writes.
fn parse_head(bytes: &[u8]) -> Result<Head, TerminationError> {
    let map =
        yaml::de::document(bytes).map_err(|err| invalid(format!("termination head: {err}")))?;
    let keys: Vec<&str> = map.keys().map(String::as_str).collect();
    let mut expected = HEAD_FIELDS.to_vec();
    expected.sort_unstable();
    if keys != expected {
        return Err(invalid(format!(
            "termination head fields must be exactly {HEAD_FIELDS:?}, got {keys:?}"
        )));
    }
    let field = |name: &str| {
        yaml::de::string(&map, name).map_err(|err| invalid(format!("termination head: {err}")))
    };
    if field("schema")? != HEAD_SCHEMA {
        return Err(invalid(format!(
            "termination head schema must be {HEAD_SCHEMA:?}"
        )));
    }
    let counter = yaml::de::integer(&map, "counter")
        .map_err(|err| invalid(format!("termination head: {err}")))?;
    let head = Head {
        workspace: field("workspace")?,
        counter: u64::try_from(counter)
            .map_err(|_| invalid("termination head counter is negative"))?,
        set_digest: field("set_digest")?,
        signed_at: field("signed_at")?,
        key_id: field("key_id")?,
        sig: field("sig")?,
    };
    check_workspace(&head.workspace)?;
    if !crate::index_state::is_sha256_digest(&head.set_digest) {
        return Err(invalid(
            "termination head set_digest is not 64 lowercase hex",
        ));
    }
    crate::clock::parse_rfc3339(&head.signed_at)
        .map_err(|_| invalid("termination head signed_at is not RFC3339"))?;
    if !signing::is_approval_key_id(&head.key_id) {
        return Err(invalid("termination head key_id is not a 16-hex key id"));
    }
    if !signing::is_approval_signature(&head.sig) {
        return Err(invalid(
            "termination head sig is not a base64 Ed25519 signature",
        ));
    }
    if emit_head(&head) != bytes {
        return Err(invalid("termination head is not canonically encoded"));
    }
    Ok(head)
}

fn emit_head(head: &Head) -> Vec<u8> {
    yaml::emit(&Yaml::map(vec![
        ("schema", Yaml::scalar(HEAD_SCHEMA)),
        ("workspace", Yaml::scalar(&head.workspace)),
        (
            "counter",
            Yaml::Scalar {
                value: head.counter.to_string(),
                style: YamlStyle::Plain,
            },
        ),
        ("set_digest", Yaml::scalar(&head.set_digest)),
        ("signed_at", Yaml::scalar(&head.signed_at)),
        ("key_id", Yaml::scalar(&head.key_id)),
        ("sig", Yaml::scalar(&head.sig)),
    ]))
}

/// Read the head and check its signature (key known, allowed at
/// `signed_at`, Ed25519 strict) and that it names `workspace`.
fn read_verified_head(
    store: &KeyStore,
    location: &Location,
    workspace: &str,
) -> Result<Head, TerminationError> {
    if !location.head_present()? {
        return Err(TerminationError::NoHead);
    }
    signing::check_file(&location.head).map_err(key_invalid)?;
    let bytes = std::fs::read(&location.head)
        .map_err(|err| invalid(format!("read {}: {err}", location.head.display())))?;
    let head = parse_head(&bytes)?;
    let key = store
        .keys()
        .iter()
        .find(|key| key.key_id == head.key_id)
        .ok_or_else(|| {
            TerminationError::BadSignature(format!("signed by unknown key {}", head.key_id))
        })?;
    signing::key_allows_at(key, &head.signed_at)
        .map_err(|err| TerminationError::BadSignature(err.to_string()))?;
    let signature = signing::decode_signature(&head.sig)
        .map_err(|err| TerminationError::BadSignature(err.to_string()))?;
    let message = head_message(
        &head.workspace,
        head.counter,
        &head.set_digest,
        &head.signed_at,
        &head.key_id,
    );
    key.public_key
        .verify_strict(&message, &signature)
        .map_err(|_| TerminationError::BadSignature("signature does not verify".into()))?;
    if head.workspace != workspace {
        return Err(TerminationError::HeadMismatch(format!(
            "head names workspace {:?}, not {workspace:?}",
            head.workspace
        )));
    }
    Ok(head)
}

/// Read the set bytes after the placement and mode checks. A missing file
/// reads as empty, which only a counter-0 head matches.
fn read_set_bytes(set: &Path) -> Result<Vec<u8>, TerminationError> {
    let dir = set.parent().unwrap_or(set);
    if !exists(dir)? {
        return Ok(Vec::new());
    }
    check_mode(dir, true)?;
    if !exists(set)? {
        return Ok(Vec::new());
    }
    check_mode(set, false)?;
    std::fs::read(set).map_err(|err| invalid(format!("read {}: {err}", set.display())))
}

fn check_mode(path: &Path, directory: bool) -> Result<(), TerminationError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|err| invalid(format!("stat {}: {err}", path.display())))?;
    if metadata.file_type().is_symlink() {
        return Err(invalid(format!("{} is a symlink", path.display())));
    }
    let (kind_ok, expected) = if directory {
        (metadata.is_dir(), DIR_MODE)
    } else {
        (metadata.is_file(), FILE_MODE)
    };
    if !kind_ok {
        return Err(invalid(format!(
            "{} has the wrong file type",
            path.display()
        )));
    }
    let actual = metadata.mode() & 0o777;
    if actual & !expected != 0 {
        return Err(invalid(format!(
            "{} has mode {actual:o}; expected {expected:o} or stricter",
            path.display()
        )));
    }
    Ok(())
}

/// Strictly parse set bytes: every line ends in `\n`, is a canonical entry
/// for `workspace`, and no `(id, digest)` repeats.
pub fn parse_set(bytes: &[u8], workspace: &str) -> Result<Vec<TerminationEntry>, TerminationError> {
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        return Err(invalid("termination set does not end with a newline"));
    }
    let mut entries = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (number, line) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        let body = &line[..line.len() - 1];
        let entry: TerminationEntry = serde_json::from_slice(body)
            .map_err(|err| invalid(format!("termination set line {}: {err}", number + 1)))?;
        entry.validate(workspace)?;
        if entry.encode()? != line {
            return Err(invalid(format!(
                "termination set line {} is not canonically encoded",
                number + 1
            )));
        }
        if !seen.insert((entry.id.clone(), entry.digest.clone())) {
            return Err(invalid(format!(
                "termination set line {} repeats ({}, {})",
                number + 1,
                entry.id,
                entry.digest
            )));
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// Read and strictly parse the set file (no head check).
pub fn read_set(
    workspace_root: &Path,
    workspace: &str,
) -> Result<Vec<TerminationEntry>, TerminationError> {
    parse_set(&read_set_bytes(&set_path(workspace_root))?, workspace)
}

/// Read the set bytes with the placement and mode checks (no head check).
/// `None` when the set file or its directory does not exist.
pub fn read_set_file(workspace_root: &Path) -> Result<Option<Vec<u8>>, TerminationError> {
    let set = set_path(workspace_root);
    let dir = set.parent().unwrap_or(&set);
    if !exists(dir)? || !exists(&set)? {
        return Ok(None);
    }
    read_set_bytes(&set).map(Some)
}

fn line_count(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|&&b| b == b'\n').count() as u64
}

/// Verify the head and that the set bytes are exactly what it signs.
/// Read-only; fails closed while an intent is pending.
pub fn verify(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
) -> Result<VerifiedSet, TerminationError> {
    let location = locate(store, runtime_dir, workspace, workspace_root)?;
    verify_at(store, &location, workspace).map(|(set, _)| set)
}

fn verify_at(
    store: &KeyStore,
    location: &Location,
    workspace: &str,
) -> Result<(VerifiedSet, Vec<u8>), TerminationError> {
    if location.intent_pending()? {
        return Err(TerminationError::PendingIntent(location.intent.clone()));
    }
    let head = read_verified_head(store, location, workspace)?;
    let bytes = read_set_bytes(&location.set)?;
    if sha256_hex(&bytes) != head.set_digest {
        return Err(TerminationError::HeadMismatch(
            "set digest differs from the signed head".into(),
        ));
    }
    if line_count(&bytes) != head.counter {
        return Err(TerminationError::HeadMismatch(
            "set line count differs from the signed head".into(),
        ));
    }
    let entries = parse_set(&bytes, workspace)?;
    let index = earliest_index(&entries)?
        .into_iter()
        .map(|(id, (position, _))| (id, position))
        .collect();
    Ok((
        VerifiedSet {
            head,
            entries,
            index,
        },
        bytes,
    ))
}

/// Sign and atomically write a head over `counter` lines hashing to
/// `set_digest`.
fn write_head(
    store: &KeyStore,
    location: &Location,
    workspace: &str,
    counter: u64,
    set_digest: String,
    now: DateTime<Utc>,
) -> Result<Head, TerminationError> {
    let (key_id, signing_key) = store.active_signing_key().map_err(key_invalid)?;
    let signed_at = crate::clock::rfc3339(now);
    let message = head_message(workspace, counter, &set_digest, &signed_at, &key_id);
    let sig =
        base64::engine::general_purpose::STANDARD.encode(signing_key.sign(&message).to_bytes());
    let head = Head {
        workspace: workspace.to_string(),
        counter,
        set_digest,
        signed_at,
        key_id,
        sig,
    };
    location.create_head_dirs()?;
    signing::write_key_file(
        &location.head_dir,
        &head_file_name(workspace)?,
        &emit_head(&head),
    )
    .map_err(key_invalid)?;
    Ok(head)
}

/// The intent body: `{sha256(line)}\n` followed by the line itself.
/// Written 0600 through temp + fsync + rename + directory fsync
/// (`signing::write_key_file`).
fn write_intent(location: &Location, workspace: &str, line: &[u8]) -> Result<(), TerminationError> {
    location.create_head_dirs()?;
    let mut body = format!("{}\n", sha256_hex(line)).into_bytes();
    body.extend_from_slice(line);
    signing::write_key_file(&location.head_dir, &intent_file_name(workspace)?, &body)
        .map_err(key_invalid)?;
    Ok(())
}

/// The intended line: one `\n`-terminated line whose sha256 is the header
/// and that is a canonical entry for `workspace`; anything else is refused.
fn read_intent(location: &Location, workspace: &str) -> Result<Vec<u8>, TerminationError> {
    signing::check_file(&location.intent).map_err(key_invalid)?;
    let bytes = std::fs::read(&location.intent)
        .map_err(|err| invalid(format!("read {}: {err}", location.intent.display())))?;
    let malformed = || invalid(format!("{} is malformed", location.intent.display()));
    let split = bytes
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(malformed)?;
    let (hash, line) = (&bytes[..split], &bytes[split + 1..]);
    let hash = std::str::from_utf8(hash)
        .ok()
        .filter(|hash| crate::index_state::is_sha256_digest(hash))
        .ok_or_else(malformed)?;
    if line.last() != Some(&b'\n') || line_count(line) != 1 || sha256_hex(line) != hash {
        return Err(malformed());
    }
    parse_set(line, workspace).map_err(|err| {
        invalid(format!(
            "{} does not hold a canonical entry for workspace {workspace}: {err}",
            location.intent.display()
        ))
    })?;
    Ok(line.to_vec())
}

/// Cut the set back to `len` bytes and fsync it.
fn truncate_set(set: &Path, len: usize) -> Result<(), TerminationError> {
    check_mode(set, false)?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(set)
        .map_err(|err| invalid(format!("open {}: {err}", set.display())))?;
    file.set_len(len as u64)
        .map_err(|err| invalid(format!("truncate {}: {err}", set.display())))?;
    file.sync_all()
        .map_err(|err| invalid(format!("sync {}: {err}", set.display())))
}

/// Unlink the intent, then fsync its directory so the removal is durable.
fn remove_intent(location: &Location) -> Result<(), TerminationError> {
    std::fs::remove_file(&location.intent)
        .map_err(|err| invalid(format!("remove {}: {err}", location.intent.display())))?;
    sync_dir(&location.head_dir)
}

fn ensure_set_dir(set: &Path) -> Result<(), TerminationError> {
    let dir = set.parent().unwrap_or(set);
    if !exists(dir)? {
        crate::paths::ensure_directory_mode(dir, DIR_MODE)
            .map_err(|err| invalid(format!("create {}: {err}", dir.display())))?;
        check_mode(dir, true)?;
        // Make the new directory entry durable in the workspace root.
        sync_dir(dir.parent().unwrap_or(dir))?;
    }
    check_mode(dir, true)
}

fn sync_dir(dir: &Path) -> Result<(), TerminationError> {
    std::fs::File::open(dir)
        .and_then(|handle| handle.sync_all())
        .map_err(|err| invalid(format!("sync {}: {err}", dir.display())))
}

/// Record one termination: intent, then the line (fsync), then the signed
/// head, then drop the intent. A claim id already in the set, at any
/// digest, is a no-op. The new head signs the verified bytes plus the new line, so any
/// concurrent edit to the set makes it fail to verify.
pub fn append(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
    entry: &TerminationEntry,
    now: DateTime<Utc>,
) -> Result<AppendOutcome, TerminationError> {
    let location = locate(store, runtime_dir, workspace, workspace_root)?;
    entry.validate(workspace)?;
    let (verified, mut bytes) = verify_at(store, &location, workspace)?;
    if verified.contains(&entry.id) {
        return Ok(AppendOutcome::Duplicate);
    }
    // Fail before writing anything when the key cannot sign.
    store.active_signing_key().map_err(key_invalid)?;
    let line = entry.encode()?;
    ensure_set_dir(&location.set)?;
    write_intent(&location, workspace, &line)?;
    let created = !exists(&location.set)?;
    {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(FILE_MODE)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&location.set)
            .map_err(|err| invalid(format!("open {}: {err}", location.set.display())))?;
        check_mode(&location.set, false)?;
        file.write_all(&line)
            .map_err(|err| invalid(format!("append {}: {err}", location.set.display())))?;
        file.sync_all()
            .map_err(|err| invalid(format!("sync {}: {err}", location.set.display())))?;
    }
    if created {
        sync_dir(location.set.parent().unwrap_or(&location.set))?;
    }
    crate::coordination::run_workspace_generation_test_hook(TERMINATION_HOOK_AFTER_LINE);
    bytes.extend_from_slice(&line);
    write_head(
        store,
        &location,
        workspace,
        verified.head.counter + 1,
        sha256_hex(&bytes),
        now,
    )?;
    remove_intent(&location)?;
    Ok(AppendOutcome::Appended)
}

/// Resolve an interrupted append from the intent file alone:
/// - the set is exactly what the head signs (the line never landed, or the
///   head already covers it): drop the intent;
/// - the set is the signed bytes plus a torn tail (no `\n`) that is a byte
///   prefix of the intended line: truncate the tail, then drop the intent;
/// - the set is the signed bytes plus exactly one line whose sha256 is the
///   intent: sign a head over it, then drop the intent;
/// - anything else fails closed and leaves every file untouched.
pub fn resolve_intent(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
    now: DateTime<Utc>,
) -> Result<IntentOutcome, TerminationError> {
    let location = locate(store, runtime_dir, workspace, workspace_root)?;
    if !location.intent_pending()? {
        return Ok(IntentOutcome::None);
    }
    let intent = read_intent(&location, workspace)?;
    let head = read_verified_head(store, &location, workspace)?;
    let bytes = read_set_bytes(&location.set)?;
    if sha256_hex(&bytes) == head.set_digest && line_count(&bytes) == head.counter {
        remove_intent(&location)?;
        return Ok(IntentOutcome::Discarded);
    }
    let last_start = match bytes.strip_suffix(b"\n") {
        Some(rest) => rest
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1),
        None => {
            let tail_start = bytes
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |at| at + 1);
            let (prefix, tail) = bytes.split_at(tail_start);
            if sha256_hex(prefix) == head.set_digest
                && line_count(prefix) == head.counter
                && intent.len() > tail.len()
                && intent.starts_with(tail)
            {
                truncate_set(&location.set, tail_start)?;
                remove_intent(&location)?;
                return Ok(IntentOutcome::Discarded);
            }
            return Err(TerminationError::HeadMismatch(
                "set ends in a partial line that is not part of the intended line".into(),
            ));
        }
    };
    let (prefix, last) = bytes.split_at(last_start);
    if sha256_hex(prefix) != head.set_digest
        || line_count(prefix) != head.counter
        || last != intent.as_slice()
    {
        return Err(TerminationError::HeadMismatch(
            "set is neither the signed set nor the signed set plus the intended line".into(),
        ));
    }
    parse_set(&bytes, workspace)?;
    store.active_signing_key().map_err(key_invalid)?;
    write_head(
        store,
        &location,
        workspace,
        head.counter + 1,
        sha256_hex(&bytes),
        now,
    )?;
    remove_intent(&location)?;
    Ok(IntentOutcome::Accepted)
}

/// Sign an empty head for a new workspace. An existing verified empty head
/// is accepted; a non-empty or unverifiable head, or a non-empty set with no
/// head, is refused.
pub fn create_empty_head(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
    now: DateTime<Utc>,
) -> Result<CreateOutcome, TerminationError> {
    let location = locate(store, runtime_dir, workspace, workspace_root)?;
    if location.head_present()? || location.intent_pending()? {
        let (verified, _) = verify_at(store, &location, workspace)?;
        if verified.head.counter == 0 {
            return Ok(CreateOutcome::Existing);
        }
        return Err(invalid(format!(
            "workspace {workspace} already has a non-empty termination head"
        )));
    }
    if !read_set_bytes(&location.set)?.is_empty() {
        return Err(invalid(format!(
            "{} is not empty but has no head; refusing to sign an empty head over it",
            location.set.display()
        )));
    }
    write_head(store, &location, workspace, 0, sha256_hex(b""), now)?;
    Ok(CreateOutcome::Created)
}

/// Write the set from `entries` (deduplicated by `(id, digest)`, first wins)
/// atomically, then sign its head. A head that verifies makes this a no-op;
/// one that does not is refused. Existing unsigned set lines are replaced,
/// never folded in.
pub fn seed(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
    entries: &[TerminationEntry],
    now: DateTime<Utc>,
) -> Result<SeedOutcome, TerminationError> {
    let location = locate(store, runtime_dir, workspace, workspace_root)?;
    if location.head_present()? || location.intent_pending()? {
        verify_at(store, &location, workspace)?;
        return Ok(SeedOutcome::AlreadySeeded);
    }
    let (bytes, counter) = seed_set(entries, workspace)?;
    store.active_signing_key().map_err(key_invalid)?;
    ensure_set_dir(&location.set)?;
    write_set_atomic(&location.set, &bytes)?;
    write_head(
        store,
        &location,
        workspace,
        counter,
        sha256_hex(&bytes),
        now,
    )?;
    Ok(SeedOutcome::Seeded)
}

/// Whether `workspace` is seeded. A head or intent that does not verify is
/// an error: seeding over it is refused. Read-only.
pub fn seed_state(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
) -> Result<SeedState, TerminationError> {
    let location = locate(store, runtime_dir, workspace, workspace_root)?;
    if location.head_present()? || location.intent_pending()? {
        verify_at(store, &location, workspace)?;
        return Ok(SeedState::Seeded);
    }
    Ok(SeedState::Unseeded)
}

/// The set bytes [`seed`] writes for `entries` (validated, deduplicated by
/// `(id, digest)`, first wins) and their line count.
pub fn seed_set(
    entries: &[TerminationEntry],
    workspace: &str,
) -> Result<(Vec<u8>, u64), TerminationError> {
    let mut bytes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut counter = 0u64;
    for entry in entries {
        entry.validate(workspace)?;
        if seen.insert((entry.id.clone(), entry.digest.clone())) {
            bytes.extend_from_slice(&entry.encode()?);
            counter += 1;
        }
    }
    Ok((bytes, counter))
}

/// The `set_digest` the seed head signs for `entries`: what the owner
/// confirms in the seed ceremony.
pub fn seed_digest(
    entries: &[TerminationEntry],
    workspace: &str,
) -> Result<String, TerminationError> {
    Ok(sha256_hex(&seed_set(entries, workspace)?.0))
}

/// Write `bytes` to a fresh temporary file beside `set`, then rename it
/// over `set`. The temporary is created `O_EXCL | O_NOFOLLOW` and its mode
/// is set on the open descriptor, so a path planted in the (writable)
/// lifecycle directory is never followed.
fn write_set_atomic(set: &Path, bytes: &[u8]) -> Result<(), TerminationError> {
    let dir = set.parent().unwrap_or(set);
    let mut created = None;
    for attempt in 0..64 {
        let candidate = dir.join(format!(".{SET_FILE}.{}.{attempt}.tmp", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(FILE_MODE)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&candidate)
        {
            Ok(file) => {
                created = Some((candidate, file));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(invalid(format!("create {}: {err}", candidate.display())));
            }
        }
    }
    let (temporary, mut file) = created.ok_or_else(|| {
        invalid(format!(
            "create a temporary set file in {}: exhausted attempts",
            dir.display()
        ))
    })?;
    {
        file.set_permissions(std::fs::Permissions::from_mode(FILE_MODE))
            .map_err(|err| invalid(format!("set mode on {}: {err}", temporary.display())))?;
        file.write_all(bytes)
            .map_err(|err| invalid(format!("write {}: {err}", temporary.display())))?;
        file.sync_all()
            .map_err(|err| invalid(format!("sync {}: {err}", temporary.display())))?;
    }
    std::fs::rename(&temporary, set).map_err(|err| {
        invalid(format!(
            "rename {} to {}: {err}",
            temporary.display(),
            set.display()
        ))
    })
}

/// What `doctor` reports about one workspace's termination head. Each
/// variant names one failure case; the display text starts with
/// `termination head: ` and names the case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadFinding {
    /// No head and no set lines: the workspace was never seeded (NG6).
    Unseeded(String),
    /// Set lines exist but the head is missing.
    SetWithoutHead(PathBuf),
    /// The head signs lines but the set file is gone.
    HeadWithoutSet { counter: u64, set: PathBuf },
    /// The head verifies but the set bytes are not what it signs.
    SetDigestMismatch(String),
    /// The head signature, its encoding or its key is not valid.
    BadSignature(String),
    /// The signing key is known but refuses the head's `signed_at`
    /// (retired before it, or revoked).
    KeyRefused(String),
    /// An interrupted append left its intent file.
    PendingIntent(PathBuf),
    /// Malformed files, loose modes, placement or I/O.
    Invalid(String),
}

impl std::fmt::Display for HeadFinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unseeded(workspace) => write!(
                f,
                "termination head: workspace {workspace} is not seeded; revoke and supersede \
                 refuse until it is, and reads cannot block a resurrected claim (NG6)"
            ),
            Self::SetWithoutHead(set) => write!(
                f,
                "termination head: set without a head: {} has entries but no signed head \
                 covers them; trusted reads fail closed",
                set.display()
            ),
            Self::HeadWithoutSet { counter, set } => write!(
                f,
                "termination head: head counter {counter} > 0 without a set: {} is missing; \
                 trusted reads fail closed",
                set.display()
            ),
            Self::SetDigestMismatch(message) => write!(
                f,
                "termination head: set digest differs from the head: {message}; trusted \
                 reads fail closed"
            ),
            Self::BadSignature(message) => {
                write!(f, "termination head: bad signature: {message}")
            }
            Self::KeyRefused(message) => {
                write!(f, "termination head: key refused at signed_at: {message}")
            }
            Self::PendingIntent(path) => write!(
                f,
                "termination head: pending intent {}: a termination write was interrupted; \
                 the next lifecycle command (for example `zbrain claim revoke`) resolves it",
                path.display()
            ),
            Self::Invalid(message) => write!(f, "termination head: {message}"),
        }
    }
}

/// Verify the head and set like [`verify`], and on failure name the case.
/// Read-only.
pub fn diagnose(
    store: &KeyStore,
    runtime_dir: &Path,
    workspace: &str,
    workspace_root: &Path,
) -> Result<VerifiedSet, HeadFinding> {
    let location = locate(store, runtime_dir, workspace, workspace_root)
        .map_err(|err| HeadFinding::Invalid(err.to_string()))?;
    let err = match verify_at(store, &location, workspace) {
        Ok((set, _)) => return Ok(set),
        Err(err) => err,
    };
    Err(match err {
        TerminationError::PendingIntent(path) => HeadFinding::PendingIntent(path),
        TerminationError::NoHead => match read_set_file(workspace_root) {
            Ok(Some(bytes)) if !bytes.is_empty() => HeadFinding::SetWithoutHead(location.set),
            Ok(_) => HeadFinding::Unseeded(workspace.to_string()),
            Err(err) => HeadFinding::Invalid(err.to_string()),
        },
        TerminationError::BadSignature(message) => {
            let refused = read_head_unverified(&location).ok().is_some_and(|head| {
                store
                    .keys()
                    .iter()
                    .find(|key| key.key_id == head.key_id)
                    .is_some_and(|key| signing::key_allows_at(key, &head.signed_at).is_err())
            });
            if refused {
                HeadFinding::KeyRefused(message)
            } else {
                HeadFinding::BadSignature(message)
            }
        }
        TerminationError::HeadMismatch(message) => {
            let head = read_head_unverified(&location).ok();
            let set_missing = matches!(read_set_file(workspace_root), Ok(None));
            match head {
                Some(head) if set_missing && head.counter > 0 => HeadFinding::HeadWithoutSet {
                    counter: head.counter,
                    set: location.set,
                },
                _ => HeadFinding::SetDigestMismatch(message),
            }
        }
        TerminationError::Invalid(message) => HeadFinding::Invalid(message),
    })
}

/// The head file parsed and validated, without its signature check.
fn read_head_unverified(location: &Location) -> Result<Head, TerminationError> {
    signing::check_file(&location.head).map_err(key_invalid)?;
    let bytes = std::fs::read(&location.head)
        .map_err(|err| invalid(format!("read {}: {err}", location.head.display())))?;
    parse_head(&bytes)
}

/// A head that verified, with its set, under the anchor as it stood before a
/// key recovery.
#[derive(Debug, Clone)]
pub struct RotationHead {
    workspace: String,
    workspace_root: PathBuf,
    head: Head,
}

impl RotationHead {
    pub fn workspace(&self) -> &str {
        &self.workspace
    }
}

/// Every head of this runtime, each verified under `previous` (the
/// pre-recovery anchor) with its set digest and line count. Read-only. Any
/// failure (a bad or refused signature, a set that differs, a pending intent,
/// a missing workspace) refuses the whole rotation, so a recovery never
/// re-signs a head it could not verify. Heads of other runtimes are left to
/// keep verifying under the retired key.
pub fn check_heads_for_rotation(
    previous: &KeyStore,
    runtime_dir: &Path,
    workspace_root: impl Fn(&str) -> Result<PathBuf, String>,
) -> Result<Vec<RotationHead>, TerminationError> {
    signing::check_placement(previous.dir(), runtime_dir).map_err(key_invalid)?;
    signing::check_directory(previous.dir()).map_err(key_invalid)?;
    let dir = head_dir(previous.dir(), runtime_dir)?;
    let heads = dir.parent().unwrap_or(&dir);
    for candidate in [heads, dir.as_path()] {
        if !exists(candidate)? {
            return Ok(Vec::new());
        }
        signing::check_directory(candidate).map_err(key_invalid)?;
    }
    let mut workspaces = std::collections::BTreeSet::new();
    let listing =
        std::fs::read_dir(&dir).map_err(|err| invalid(format!("read {}: {err}", dir.display())))?;
    for entry in listing {
        let entry = entry.map_err(|err| invalid(format!("read {}: {err}", dir.display())))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with('.') {
            continue;
        }
        if let Some(workspace) = name
            .strip_suffix(".yaml")
            .or_else(|| name.strip_suffix(".pending"))
        {
            workspaces.insert(workspace.to_string());
        }
    }
    let mut checked = Vec::with_capacity(workspaces.len());
    for workspace in workspaces {
        let refuse = |err: &dyn std::fmt::Display| {
            invalid(format!(
                "termination head for workspace {workspace} does not verify: {err}"
            ))
        };
        let root = workspace_root(&workspace).map_err(|err| refuse(&err))?;
        let location =
            locate(previous, runtime_dir, &workspace, &root).map_err(|err| refuse(&err))?;
        let (verified, _) =
            verify_at(previous, &location, &workspace).map_err(|err| refuse(&err))?;
        checked.push(RotationHead {
            workspace,
            workspace_root: root,
            head: verified.head,
        });
    }
    Ok(checked)
}

/// Re-sign a head that [`check_heads_for_rotation`] verified under the active key
/// of `store`. The head file must still be exactly the verified head and the
/// set must still hash to it; counter and set digest are carried over, never
/// recomputed. The caller holds the workspace lock.
pub fn resign_head(
    store: &KeyStore,
    runtime_dir: &Path,
    checked: &RotationHead,
    now: DateTime<Utc>,
) -> Result<(), TerminationError> {
    let workspace = checked.workspace.as_str();
    let location = locate(store, runtime_dir, workspace, &checked.workspace_root)?;
    if location.intent_pending()? {
        return Err(TerminationError::PendingIntent(location.intent));
    }
    if !location.head_present()? {
        return Err(TerminationError::NoHead);
    }
    if read_head_unverified(&location)? != checked.head {
        return Err(TerminationError::HeadMismatch(
            "the head changed after it was verified".into(),
        ));
    }
    let bytes = read_set_bytes(&location.set)?;
    if sha256_hex(&bytes) != checked.head.set_digest || line_count(&bytes) != checked.head.counter {
        return Err(TerminationError::HeadMismatch(
            "the set changed after it was verified".into(),
        ));
    }
    write_head(
        store,
        &location,
        workspace,
        checked.head.counter,
        checked.head.set_digest.clone(),
        now,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::{Options, Paths};
    use chrono::TimeZone;

    struct Fixture {
        root: PathBuf,
        store: KeyStore,
        paths: Paths,
        runtime: PathBuf,
        workspace_root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const WS: &str = "research";

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 6, 10, 0, 0).unwrap()
    }

    fn later() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 6, 11, 0, 0).unwrap()
    }

    #[test]
    fn set_relative_path_matches_set_path() {
        let root = Path::new("/ws");
        assert_eq!(set_path(root), root.join(SET_RELATIVE_PATH));
        let missing = std::env::temp_dir().join(format!("zbrain-no-set-{}", std::process::id()));
        assert_eq!(read_set_file(&missing).unwrap(), None);
    }

    /// A planted symlink at a temporary set path must not redirect the
    /// seed write: the victim stays intact and the set holds the bytes.
    #[test]
    fn write_set_atomic_does_not_follow_a_planted_temp_symlink() {
        let root =
            std::env::temp_dir().join(format!("zbrain-set-temp-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("lifecycle");
        std::fs::create_dir_all(&dir).unwrap();
        let victim = root.join("victim");
        std::fs::write(&victim, b"owner secret\n").unwrap();
        let victim_mode = std::fs::metadata(&victim).unwrap().permissions().mode();
        for name in [
            format!(".{SET_FILE}.tmp"),
            format!(".{SET_FILE}.{}.0.tmp", std::process::id()),
        ] {
            std::os::unix::fs::symlink(&victim, dir.join(name)).unwrap();
        }
        let set = dir.join(SET_FILE);

        write_set_atomic(&set, b"line\n").unwrap();

        assert_eq!(std::fs::read(&victim).unwrap(), b"owner secret\n");
        assert_eq!(
            std::fs::metadata(&victim).unwrap().permissions().mode(),
            victim_mode
        );
        assert!(!std::fs::symlink_metadata(&set)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&set).unwrap(), b"line\n");
        assert_eq!(
            std::fs::metadata(&set).unwrap().permissions().mode() & 0o777,
            FILE_MODE
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A fresh key dir and runtime dir per test; never the shared test key.
    fn fixture(name: &str) -> Fixture {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "zbrain-termination-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let runtime = root.join(".zbrain");
        let workspace_root = runtime.join("workspaces").join(WS);
        std::fs::create_dir_all(&workspace_root).unwrap();
        let mut paths = Paths::resolve(Options {
            cwd: Some(root.clone()),
            home_dir: Some(root.clone()),
            runtime_dir: Some(runtime.clone()),
        })
        .unwrap();
        paths.key_dir = root.join("xdg/zbrain-keys");
        KeyStore::init(&paths, now()).unwrap();
        let store = KeyStore::open(&paths).unwrap();
        Fixture {
            root,
            store,
            paths,
            runtime,
            workspace_root,
        }
    }

    fn entry(n: u8, kind: &str) -> TerminationEntry {
        TerminationEntry {
            workspace: WS.into(),
            id: format!("clm_{:032}", n),
            digest: format!("sha256:{}", format!("{n:02x}").repeat(32)),
            kind: kind.into(),
            at: "2026-12-06T09:00:00Z".into(),
            by: "owner".into(),
        }
    }

    impl Fixture {
        fn verify(&self) -> Result<VerifiedSet, TerminationError> {
            verify(&self.store, &self.runtime, WS, &self.workspace_root)
        }
        fn append(&self, entry: &TerminationEntry) -> Result<AppendOutcome, TerminationError> {
            append(
                &self.store,
                &self.runtime,
                WS,
                &self.workspace_root,
                entry,
                now(),
            )
        }
        fn create(&self) -> Result<CreateOutcome, TerminationError> {
            create_empty_head(&self.store, &self.runtime, WS, &self.workspace_root, now())
        }
        fn resolve(&self) -> Result<IntentOutcome, TerminationError> {
            resolve_intent(
                &self.store,
                &self.runtime,
                WS,
                &self.workspace_root,
                later(),
            )
        }
        fn location(&self) -> Location {
            locate(&self.store, &self.runtime, WS, &self.workspace_root).unwrap()
        }
        fn head_bytes(&self) -> Vec<u8> {
            std::fs::read(self.location().head).unwrap()
        }
        fn set_bytes(&self) -> Vec<u8> {
            std::fs::read(set_path(&self.workspace_root)).unwrap()
        }
        fn write_set(&self, bytes: &[u8]) {
            crate::paths::write_file(&set_path(&self.workspace_root), bytes, FILE_MODE).unwrap();
        }
        /// A head of two entries that verifies.
        fn with_two(&self) -> VerifiedSet {
            assert_eq!(self.create().unwrap(), CreateOutcome::Created);
            assert_eq!(
                self.append(&entry(1, KIND_REVOKED)).unwrap(),
                AppendOutcome::Appended
            );
            assert_eq!(
                self.append(&entry(2, KIND_SUPERSEDED)).unwrap(),
                AppendOutcome::Appended
            );
            self.verify().unwrap()
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn termination_append_dedupes_by_id() {
        let fx = fixture("dedupe-id");
        fx.with_two();
        let before = fx.set_bytes();
        let mut other = entry(1, KIND_SUPERSEDED);
        other.digest = format!("sha256:{}", "e".repeat(64));
        other.at = "2026-12-01T09:00:00Z".into();
        assert_eq!(fx.append(&other).unwrap(), AppendOutcome::Duplicate);
        assert_eq!(fx.set_bytes(), before);
        assert_eq!(fx.verify().unwrap().head().counter, 2);
    }

    #[test]
    fn termination_round_trip() {
        let fx = fixture("round-trip");
        assert_eq!(fx.verify().unwrap_err(), TerminationError::NoHead);
        let set = fx.with_two();
        assert_eq!(set.head().counter, 2);
        assert_eq!(
            set.entries(),
            &[entry(1, KIND_REVOKED), entry(2, KIND_SUPERSEDED)]
        );
        let e2 = entry(2, KIND_SUPERSEDED);
        assert_eq!(set.get(&e2.id), Some(&e2));
        assert!(!set.contains("clm_ffffffffffffffffffffffffffffffff"));
        assert_eq!(set.head().signed_at, "2026-12-06T10:00:00Z");
        assert_eq!(set.head().set_digest, sha256_hex(&fx.set_bytes()));

        let location = fx.location();
        assert_eq!(
            location.head,
            fx.store
                .dir()
                .join("heads")
                .join(runtime_hash(&fx.runtime).unwrap())
                .join("research.yaml")
        );
        assert_eq!(mode(&location.head), 0o600);
        assert_eq!(mode(location.head_dir.parent().unwrap()), 0o700);
        assert_eq!(mode(&location.head_dir), 0o700);
        assert_eq!(mode(&set_path(&fx.workspace_root)), 0o600);
        assert_eq!(mode(set_path(&fx.workspace_root).parent().unwrap()), 0o700);
        assert!(!location.intent.exists());

        let text = String::from_utf8(fx.set_bytes()).unwrap();
        let first = text.lines().next().unwrap();
        assert_eq!(
            first,
            format!(
                r#"{{"workspace":"research","id":"{}","digest":"{}","kind":"revoked","at":"2026-12-06T09:00:00Z","by":"owner"}}"#,
                entry(1, KIND_REVOKED).id,
                entry(1, KIND_REVOKED).digest
            )
        );
        assert_eq!(read_set(&fx.workspace_root, WS).unwrap().len(), 2);
    }

    #[test]
    fn termination_tampered_set_line_fails() {
        let fx = fixture("tamper-line");
        fx.with_two();
        let text = String::from_utf8(fx.set_bytes()).unwrap();
        fx.write_set(
            text.replacen("\"by\":\"owner\"", "\"by\":\"other\"", 1)
                .as_bytes(),
        );
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::HeadMismatch(_))
        ));
    }

    #[test]
    fn termination_removed_line_fails() {
        let fx = fixture("remove-line");
        fx.with_two();
        let text = String::from_utf8(fx.set_bytes()).unwrap();
        let first_line_len = text.find('\n').unwrap() + 1;
        fx.write_set(&text.as_bytes()[first_line_len..]);
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::HeadMismatch(_))
        ));
        fx.write_set(b"");
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::HeadMismatch(_))
        ));
        delete_file(&set_path(&fx.workspace_root));
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::HeadMismatch(_))
        ));
    }

    fn delete_file(path: &Path) {
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn termination_appended_line_fails() {
        let fx = fixture("append-line");
        fx.with_two();
        let mut bytes = fx.set_bytes();
        bytes.extend_from_slice(&entry(3, KIND_REVOKED).encode().unwrap());
        fx.write_set(&bytes);
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::HeadMismatch(_))
        ));
    }

    #[test]
    fn termination_tampered_head_field_fails() {
        let fx = fixture("tamper-head");
        fx.with_two();
        let head = String::from_utf8(fx.head_bytes()).unwrap();
        let path = fx.location().head;
        for (from, to) in [
            ("counter: 2", "counter: 1"),
            (
                "signed_at: \"2026-12-06T10:00:00Z\"",
                "signed_at: \"2026-12-06T10:00:01Z\"",
            ),
        ] {
            assert!(head.contains(from), "{from} not in {head}");
            std::fs::write(&path, head.replace(from, to)).unwrap();
            assert!(
                matches!(fx.verify(), Err(TerminationError::BadSignature(_))),
                "{from} -> {to}"
            );
        }
        // A forged digest over a tampered set still fails on the signature.
        let set_digest = &fx.verify_unchecked_head().set_digest;
        let mut bytes = fx.set_bytes();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(
            &path,
            head.replace(set_digest.as_str(), &sha256_hex(&bytes)),
        )
        .unwrap();
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::BadSignature(_))
        ));
        // An unknown field or a non-canonical encoding is rejected.
        std::fs::write(&path, format!("{head}extra: x\n")).unwrap();
        assert!(matches!(fx.verify(), Err(TerminationError::Invalid(_))));
        std::fs::write(&path, head.replace("counter: 2", "counter:  2")).unwrap();
        assert!(matches!(fx.verify(), Err(TerminationError::Invalid(_))));
        std::fs::write(&path, &head).unwrap();
        fx.verify().unwrap();
    }

    impl Fixture {
        fn verify_unchecked_head(&self) -> Head {
            parse_head(&self.head_bytes()).unwrap()
        }
    }

    #[test]
    fn termination_wrong_key_fails() {
        let fx = fixture("wrong-key-a");
        let other = fixture("wrong-key-b");
        fx.with_two();
        let head = fx.verify_unchecked_head();

        // Same key id, but a signature made by another key over the same message.
        let (_, other_key) = other.store.active_signing_key().unwrap();
        let message = head_message(
            WS,
            head.counter,
            &head.set_digest,
            &head.signed_at,
            &head.key_id,
        );
        let forged = Head {
            sig: base64::engine::general_purpose::STANDARD
                .encode(other_key.sign(&message).to_bytes()),
            ..head.clone()
        };
        std::fs::write(fx.location().head, emit_head(&forged)).unwrap();
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::BadSignature(_))
        ));

        // A head signed by the other key is from an unknown key.
        std::fs::write(fx.location().head, emit_head(&head)).unwrap();
        fx.verify().unwrap();
        other.create().unwrap();
        let (other_id, _) = other.store.active_signing_key().unwrap();
        let other_head = other.verify_unchecked_head();
        assert_eq!(other_head.key_id, other_id);
        // Point fx at an empty set so only the signature can fail.
        let set = set_path(&fx.workspace_root);
        std::fs::write(&set, b"").unwrap();
        std::fs::write(fx.location().head, other.head_bytes()).unwrap();
        match fx.verify() {
            Err(TerminationError::BadSignature(message)) => {
                assert!(message.contains("unknown key"))
            }
            other => panic!("expected an unknown key, got {other:?}"),
        }
    }

    #[test]
    fn termination_retired_key_window() {
        let fx = fixture("retired");
        fx.with_two();
        let (old_id, old_key) = fx.store.active_signing_key().unwrap();
        let retired_at = Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap();
        // Recovery is the lost-key path: drop the private key first.
        delete_file(&fx.paths.key_dir.join(signing::PRIVATE_KEY_FILE));
        KeyStore::recover(&fx.paths, retired_at)
            .unwrap()
            .commit()
            .unwrap();
        let store = KeyStore::open(&fx.paths).unwrap();
        // Signed at 10:00 by a key retired at 12:00: still valid.
        let head = verify(&store, &fx.runtime, WS, &fx.workspace_root).unwrap();
        assert_eq!(head.head().key_id, old_id);
        // The retired key signing after its retirement is refused.
        let signed_at = "2026-12-06T13:00:00Z".to_string();
        let current = fx.verify_unchecked_head();
        let message = head_message(
            WS,
            current.counter,
            &current.set_digest,
            &signed_at,
            &old_id,
        );
        let late = Head {
            signed_at,
            sig: base64::engine::general_purpose::STANDARD
                .encode(old_key.sign(&message).to_bytes()),
            ..current
        };
        std::fs::write(fx.location().head, emit_head(&late)).unwrap();
        assert!(matches!(
            verify(&store, &fx.runtime, WS, &fx.workspace_root),
            Err(TerminationError::BadSignature(_))
        ));
    }

    #[test]
    fn termination_loose_modes_fail() {
        use std::os::unix::fs::PermissionsExt;
        let fx = fixture("loose");
        fx.with_two();
        let head = fx.location().head;
        let set = set_path(&fx.workspace_root);
        for path in [&head, &set] {
            fx.verify().unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(
                matches!(fx.verify(), Err(TerminationError::Invalid(_))),
                "{}",
                path.display()
            );
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        fx.verify().unwrap();
        let heads_dir = fx.location().head_dir;
        std::fs::set_permissions(&heads_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(fx.verify(), Err(TerminationError::Invalid(_))));
    }

    /// Simulate a crash after the intent and the line, before the head.
    fn crash_after_line(fx: &Fixture, intended: &TerminationEntry, written: &TerminationEntry) {
        let location = fx.location();
        write_intent(&location, WS, &intended.encode().unwrap()).unwrap();
        let mut bytes = fx.set_bytes();
        bytes.extend_from_slice(&written.encode().unwrap());
        fx.write_set(&bytes);
    }

    #[test]
    fn termination_intent_accepts_only_matching_line() {
        let fx = fixture("intent-match");
        fx.with_two();
        let e3 = entry(3, KIND_REVOKED);
        crash_after_line(&fx, &e3, &e3);
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::PendingIntent(_))
        ));
        assert!(matches!(
            fx.append(&entry(4, KIND_REVOKED)),
            Err(TerminationError::PendingIntent(_))
        ));
        assert_eq!(fx.resolve().unwrap(), IntentOutcome::Accepted);
        let set = fx.verify().unwrap();
        assert_eq!(set.head().counter, 3);
        assert_eq!(set.head().signed_at, "2026-12-06T11:00:00Z");
        assert!(set.contains(&e3.id));
        assert!(!fx.location().intent.exists());
        assert_eq!(fx.resolve().unwrap(), IntentOutcome::None);
    }

    #[test]
    fn termination_intent_rejects_other_line() {
        let fx = fixture("intent-other");
        fx.with_two();
        crash_after_line(&fx, &entry(3, KIND_REVOKED), &entry(4, KIND_REVOKED));
        let head = fx.head_bytes();
        let intent = std::fs::read(fx.location().intent).unwrap();
        assert!(matches!(
            fx.resolve(),
            Err(TerminationError::HeadMismatch(_))
        ));
        assert_eq!(fx.head_bytes(), head);
        assert_eq!(std::fs::read(fx.location().intent).unwrap(), intent);

        // The matching line after an edited earlier line is refused too.
        let e3 = entry(3, KIND_REVOKED);
        let mut bytes = String::from_utf8(fx.set_bytes()).unwrap();
        bytes.truncate(bytes.trim_end().rfind('\n').unwrap() + 1);
        let bytes = bytes.replacen("\"by\":\"owner\"", "\"by\":\"other\"", 1);
        fx.write_set(&[bytes.as_bytes(), &e3.encode().unwrap()].concat());
        assert!(matches!(
            fx.resolve(),
            Err(TerminationError::HeadMismatch(_))
        ));
        assert_eq!(fx.head_bytes(), head);

        // Two lines past the head are refused.
        let mut bytes = String::from_utf8(fx.set_bytes()).unwrap();
        bytes = bytes.replacen("\"by\":\"other\"", "\"by\":\"owner\"", 1);
        let two = [bytes.as_bytes(), &entry(5, KIND_REVOKED).encode().unwrap()].concat();
        fx.write_set(&two);
        assert!(matches!(
            fx.resolve(),
            Err(TerminationError::HeadMismatch(_))
        ));
        assert_eq!(fx.head_bytes(), head);
    }

    #[test]
    fn termination_intent_rejects_a_bad_intent_file() {
        let fx = fixture("intent-bad");
        fx.with_two();
        let head = fx.head_bytes();
        let set = fx.set_bytes();
        let path = fx.location().intent;
        let line = entry(3, KIND_REVOKED).encode().unwrap();
        let mut other_ws = entry(3, KIND_REVOKED);
        other_ws.workspace = "other".into();
        let other_ws = other_ws.encode().unwrap();
        let spaced = String::from_utf8(line.clone())
            .unwrap()
            .replacen("\":\"", "\": \"", 1)
            .into_bytes();
        let bodies: Vec<Vec<u8>> = vec![
            // Hash does not match the stored line.
            [format!("{}\n", sha256_hex(b"x")).as_bytes(), &line].concat(),
            // Not newline-terminated.
            [
                format!("{}\n", sha256_hex(&line[..line.len() - 1])).as_bytes(),
                &line[..line.len() - 1],
            ]
            .concat(),
            // Not canonically encoded.
            [format!("{}\n", sha256_hex(&spaced)).as_bytes(), &spaced].concat(),
            // Another workspace.
            [format!("{}\n", sha256_hex(&other_ws)).as_bytes(), &other_ws].concat(),
        ];
        for body in bodies {
            fx.write_set(&[set.as_slice(), &line[..10]].concat());
            signing::write_key_file(
                &fx.location().head_dir,
                &intent_file_name(WS).unwrap(),
                &body,
            )
            .unwrap();
            assert!(
                matches!(fx.resolve(), Err(TerminationError::Invalid(_))),
                "{}",
                String::from_utf8_lossy(&body)
            );
            assert_eq!(std::fs::read(&path).unwrap(), body);
            assert_eq!(fx.head_bytes(), head);
            assert_eq!(fx.set_bytes(), [set.as_slice(), &line[..10]].concat());
        }
    }

    #[test]
    fn termination_intent_truncates_only_a_torn_prefix() {
        let fx = fixture("intent-torn");
        fx.with_two();
        let head = fx.head_bytes();
        let set = fx.set_bytes();
        let line = entry(3, KIND_REVOKED).encode().unwrap();
        write_intent(&fx.location(), WS, &line).unwrap();
        let mode = std::fs::metadata(fx.location().intent)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        // A tail that is not a prefix of the intended line: refused.
        let foreign = [set.as_slice(), b"{\"workspace\":\"other"].concat();
        fx.write_set(&foreign);
        assert!(matches!(
            fx.resolve(),
            Err(TerminationError::HeadMismatch(_))
        ));
        assert_eq!(fx.set_bytes(), foreign);
        assert!(fx.location().intent.exists());

        // A prefix after signed bytes that were edited: refused.
        let edited = String::from_utf8(set.clone())
            .unwrap()
            .replacen("\"by\":\"owner\"", "\"by\":\"other\"", 1)
            .into_bytes();
        let torn_edited = [edited.as_slice(), &line[..line.len() / 2]].concat();
        fx.write_set(&torn_edited);
        assert!(matches!(
            fx.resolve(),
            Err(TerminationError::HeadMismatch(_))
        ));
        assert_eq!(fx.set_bytes(), torn_edited);

        // A strict prefix after the signed bytes: truncated, intent dropped.
        fx.write_set(&[set.as_slice(), &line[..line.len() - 1]].concat());
        assert_eq!(fx.resolve().unwrap(), IntentOutcome::Discarded);
        assert_eq!(fx.set_bytes(), set);
        assert_eq!(fx.head_bytes(), head);
        assert!(!fx.location().intent.exists());
        assert_eq!(fx.verify().unwrap().head().counter, 2);
    }

    #[test]
    fn termination_intent_without_line_is_discarded() {
        let fx = fixture("intent-no-line");
        fx.with_two();
        let head = fx.head_bytes();
        let set = fx.set_bytes();
        write_intent(
            &fx.location(),
            WS,
            &entry(3, KIND_REVOKED).encode().unwrap(),
        )
        .unwrap();
        assert!(matches!(
            fx.verify(),
            Err(TerminationError::PendingIntent(_))
        ));
        assert_eq!(fx.resolve().unwrap(), IntentOutcome::Discarded);
        assert!(!fx.location().intent.exists());
        assert_eq!(fx.head_bytes(), head);
        assert_eq!(fx.set_bytes(), set);
        assert_eq!(fx.verify().unwrap().head().counter, 2);
    }

    #[test]
    fn termination_intent_after_head_write_is_discarded() {
        // Crash after the head write, before the intent removal: the head
        // already covers the intended line.
        let fx = fixture("intent-after-head");
        fx.with_two();
        let head = fx.head_bytes();
        write_intent(
            &fx.location(),
            WS,
            &entry(2, KIND_SUPERSEDED).encode().unwrap(),
        )
        .unwrap();
        assert_eq!(fx.resolve().unwrap(), IntentOutcome::Discarded);
        assert_eq!(fx.head_bytes(), head);
        assert_eq!(fx.verify().unwrap().head().counter, 2);
    }

    #[test]
    fn termination_duplicate_append_is_noop() {
        let fx = fixture("duplicate");
        fx.with_two();
        let head = fx.head_bytes();
        let set = fx.set_bytes();
        let again = TerminationEntry {
            at: "2026-12-06T09:30:00Z".into(),
            ..entry(1, KIND_REVOKED)
        };
        let outcome = append(
            &fx.store,
            &fx.runtime,
            WS,
            &fx.workspace_root,
            &again,
            later(),
        );
        assert_eq!(outcome.unwrap(), AppendOutcome::Duplicate);
        assert_eq!(fx.head_bytes(), head);
        assert_eq!(fx.set_bytes(), set);
        assert!(!fx.location().intent.exists());
    }

    #[test]
    fn termination_head_path_follows_runtime_realpath() {
        let fx = fixture("runtime-path");
        let other_runtime = fx.root.join("other-runtime");
        std::fs::create_dir_all(&other_runtime).unwrap();
        let link = fx.root.join("linked-runtime");
        std::os::unix::fs::symlink(&fx.runtime, &link).unwrap();
        let key_dir = fx.store.dir();
        let base = head_path(key_dir, &fx.runtime, WS).unwrap();
        assert_ne!(base, head_path(key_dir, &other_runtime, WS).unwrap());
        assert_eq!(base, head_path(key_dir, &link, WS).unwrap());
        assert_ne!(base, head_path(key_dir, &fx.runtime, "other").unwrap());
        assert!(head_path(key_dir, &fx.root.join("missing"), WS).is_err());
        assert!(head_path(key_dir, &fx.runtime, "../x").is_err());
        assert_eq!(
            intent_path(key_dir, &link, WS).unwrap(),
            base.with_file_name("research.pending")
        );

        // The head written through the real path verifies through the link.
        fx.create().unwrap();
        verify(&fx.store, &link, WS, &fx.workspace_root).unwrap();
        assert_eq!(
            verify(&fx.store, &other_runtime, WS, &fx.workspace_root).unwrap_err(),
            TerminationError::NoHead
        );
    }

    #[test]
    fn termination_create_empty_head_rules() {
        let fx = fixture("create");
        assert_eq!(fx.create().unwrap(), CreateOutcome::Created);
        assert_eq!(fx.create().unwrap(), CreateOutcome::Existing);
        fx.append(&entry(1, KIND_REVOKED)).unwrap();
        assert!(matches!(fx.create(), Err(TerminationError::Invalid(_))));

        let fresh = fixture("create-over-set");
        ensure_set_dir(&set_path(&fresh.workspace_root)).unwrap();
        fresh.write_set(&entry(1, KIND_REVOKED).encode().unwrap());
        match fresh.create() {
            Err(TerminationError::Invalid(message)) => assert!(message.contains("has no head")),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(fresh.verify().unwrap_err(), TerminationError::NoHead);
    }

    #[test]
    fn termination_seed_rules() {
        let fx = fixture("seed");
        let seed_with = |entries: &[TerminationEntry]| {
            seed(
                &fx.store,
                &fx.runtime,
                WS,
                &fx.workspace_root,
                entries,
                now(),
            )
        };
        // Unsigned lines already on disk are replaced, not folded in.
        ensure_set_dir(&set_path(&fx.workspace_root)).unwrap();
        fx.write_set(&entry(9, KIND_REVOKED).encode().unwrap());
        let entries = [
            entry(1, KIND_REVOKED),
            entry(2, KIND_SUPERSEDED),
            entry(1, KIND_REVOKED),
        ];
        assert_eq!(seed_with(&entries).unwrap(), SeedOutcome::Seeded);
        let set = fx.verify().unwrap();
        assert_eq!(set.entries(), &entries[..2]);
        assert_eq!(
            seed_with(&[entry(3, KIND_REVOKED)]).unwrap(),
            SeedOutcome::AlreadySeeded
        );
        assert_eq!(fx.verify().unwrap().head().counter, 2);
        fx.write_set(b"");
        assert!(matches!(
            seed_with(&[entry(3, KIND_REVOKED)]),
            Err(TerminationError::HeadMismatch(_))
        ));
    }

    #[test]
    fn termination_read_set_is_strict() {
        let line = entry(1, KIND_REVOKED).encode().unwrap();
        assert_eq!(parse_set(&line, WS).unwrap().len(), 1);
        assert!(parse_set(&line[..line.len() - 1], WS).is_err());
        assert!(parse_set(&line, "other").is_err());
        assert!(parse_set(&[line.clone(), line.clone()].concat(), WS).is_err());
        let text = String::from_utf8(line.clone()).unwrap();
        for bad in [
            text.replace("\"by\":\"owner\"}", "\"by\":\"owner\",\"x\":1}"),
            text.replace("{\"workspace\"", "{ \"workspace\""),
            text.replace("\"kind\":\"revoked\"", "\"kind\":\"approved\""),
            text.replace("2026-12-06T09:00:00Z", "yesterday"),
        ] {
            assert!(parse_set(bad.as_bytes(), WS).is_err(), "{bad}");
        }
        let swapped = format!(
            r#"{{"id":"{}","workspace":"research","digest":"{}","kind":"revoked","at":"2026-12-06T09:00:00Z","by":"owner"}}"#,
            entry(1, KIND_REVOKED).id,
            entry(1, KIND_REVOKED).digest
        ) + "\n";
        assert!(parse_set(swapped.as_bytes(), WS).is_err());
    }
}
