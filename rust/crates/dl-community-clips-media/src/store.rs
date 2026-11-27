//! Durable local private backend. One lock per storage root, atomic state snapshots,
//! fsync before offset acknowledgement, and content-addressed immutable files.
//! Opaque logical references are tenant-specific; physical checksums never grant access.
use crate::probe::{Native, Sandbox};
use crate::{
    authorize, digest, safe_filename, valid_sha, Action, Check, Error, Gate, Kind, Principal,
    Result,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const CHUNK_BYTES: u64 = 4 * 1024 * 1024;
pub const RETENTION_SECONDS: u64 = 14 * 86400;
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asset {
    pub asset_ref: Uuid,
    pub checksum: String,
    pub size_bytes: u64,
    pub native: Native,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateUpload {
    pub project_id: Uuid,
    pub project_revision: u64,
    pub kind: Kind,
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub operation_key: Uuid,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UploadStatus {
    pub upload_id: Uuid,
    pub offset: u64,
    pub chunk_bytes: u64,
    pub completed: Option<Asset>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Upload {
    principal: Principal,
    request: CreateUpload,
    offset: u64,
    completed: Option<Asset>,
    created: u64,
}
#[derive(Clone, Serialize, Deserialize)]
struct Ref {
    guild: String,
    resource: Uuid,
    kind: Kind,
    asset: Asset,
    due: Option<u64>,
    #[serde(default)]
    created: u64,
}
#[derive(Clone, Serialize, Deserialize)]
struct Import {
    principal: Principal,
    operation: Uuid,
    identity: String,
    asset: Asset,
    #[serde(default)]
    scan_policy: Option<crate::scan::ScanPolicy>,
    #[serde(default)]
    source_created_at: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Lease {
    asset: Uuid,
    expires: u64,
}
#[derive(Clone, Serialize, Deserialize)]
struct SpoolReservation {
    guild: String,
    operation_hash: String,
    bytes: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct PendingDeletion {
    guild: String,
    checksum: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletionReceipt {
    pub asset: Uuid,
    pub guild: String,
    pub completed_at: u64,
    // False means the logical reference was removed but another reference
    // still owns the same content-addressed physical bytes.
    pub physical_removed: bool,
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    uploads: BTreeMap<Uuid, Upload>,
    refs: BTreeMap<Uuid, Ref>,
    imports: BTreeMap<Uuid, Import>,
    leases: BTreeMap<Uuid, Lease>,
    #[serde(default)]
    retired_operations: BTreeSet<String>,
    #[serde(default)]
    scanned: BTreeSet<String>,
    #[serde(default)]
    quarantined: BTreeSet<String>,
    // Interrupted imports are reclaimed only with every worker slot held.
    #[serde(default)]
    spools: BTreeMap<Uuid, SpoolReservation>,
    #[serde(default)]
    pending_deletions: BTreeMap<Uuid, PendingDeletion>,
    #[serde(default)]
    deletion_receipts: BTreeMap<Uuid, DeletionReceipt>,
}
#[derive(Default)]
pub(crate) struct ReconcileCandidates {
    pub(crate) guilds: BTreeSet<String>,
    pub(crate) ids: Vec<String>,
    pub(crate) digests: Vec<String>,
}
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    max_upload: u64,
    guild_quota: u64,
    global_quota: u64,
    slots: u32,
    disk_reserve: u64,
    new_admission: bool,
    scanner: Arc<dyn crate::scan::Scanner>,
}
impl Store {
    pub fn new(root: impl AsRef<Path>, max_upload: u64, guild_quota: u64) -> Result<Self> {
        if max_upload == 0 || guild_quota < max_upload {
            return Err(Error::Invalid);
        }
        let root = root.as_ref();
        fs::create_dir_all(root)?;
        if fs::symlink_metadata(root)?.file_type().is_symlink() {
            return Err(Error::Invalid);
        }
        fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
        let root = root.canonicalize()?;
        for d in ["chunks", "blobs"] {
            fs::create_dir_all(root.join(d))?;
            if fs::symlink_metadata(root.join(d))?.file_type().is_symlink() {
                return Err(Error::Invalid);
            }
            fs::set_permissions(root.join(d), fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            root,
            max_upload,
            guild_quota,
            global_quota: u64::MAX,
            slots: 8,
            disk_reserve: 0,
            new_admission: true,
            scanner: Arc::new(crate::scan::ClamScan),
        })
    }
    /// Dependency injection for trusted local simulators. Runtime always uses ClamScan.
    pub fn with_scanner(mut self, scanner: Arc<dyn crate::scan::Scanner>) -> Self {
        self.scanner = scanner;
        self
    }
    fn clean(s: &State, sha: &str) -> Result<()> {
        if s.scanned.contains(sha) && !s.quarantined.contains(sha) {
            Ok(())
        } else {
            Err(Error::Forbidden)
        }
    }
    fn scan_file(
        &self,
        path: &Path,
        sha: &str,
        size: u64,
        policy: crate::scan::ScanPolicy,
    ) -> Result<()> {
        {
            let _lock = self.lock()?;
            let s = self.state()?;
            if s.quarantined.contains(sha) {
                return Err(Error::Forbidden);
            }
        }
        let verdict = self.scanner.scan_policy(path, size, policy);
        if digest(File::open(path)?)? != (sha.to_owned(), size) {
            return Err(Error::Storage);
        }
        let _lock = self.lock()?;
        let mut s = self.state()?;
        match verdict {
            crate::scan::Verdict::Clean => {
                if s.quarantined.contains(sha) {
                    return Err(Error::Forbidden);
                }
                s.scanned.insert(sha.to_owned());
                self.save(&s)
            }
            crate::scan::Verdict::Quarantined => {
                s.scanned.remove(sha);
                s.quarantined.insert(sha.to_owned());
                self.save(&s)?;
                Err(Error::Forbidden)
            }
            crate::scan::Verdict::Unavailable => Err(Error::Provider),
        }
    }
    pub fn storage_health(&self, guild: &str) -> Result<serde_json::Value> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let mut global = 0u64;
        let mut local = 0u64;
        for (g, n) in s
            .uploads
            .values()
            .filter(|u| u.completed.is_none())
            .map(|u| (&u.principal.guild_id, u.request.size_bytes))
            .chain(s.refs.values().map(|r| (&r.guild, r.asset.size_bytes)))
            .chain(s.spools.values().map(|r| (&r.guild, r.bytes)))
        {
            global = global.checked_add(n).ok_or(Error::Limit)?;
            if g == guild {
                local = local.checked_add(n).ok_or(Error::Limit)?;
            }
        }
        let mut physical = 0u64;
        for dir in ["chunks", "blobs"] {
            for entry in fs::read_dir(self.root.join(dir))? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    return Err(Error::Storage);
                }
                physical = physical
                    .checked_add(entry.metadata()?.len())
                    .ok_or(Error::Limit)?;
            }
        }
        Ok(
            serde_json::json!({"guild_reserved_bytes":local.to_string(),"guild_budget_bytes":self.guild_quota.to_string(),
            "global_reserved_bytes":global.to_string(),"global_budget_bytes":self.global_quota.to_string(),
            "physical_bytes":physical.to_string(),"filesystem_available_bytes":fs2::available_space(&self.root)?.to_string(),
            "filesystem_reserve_bytes":self.disk_reserve.to_string(),"import_spool_count":s.spools.len(),
            "scanner_available":self.scanner.available(),"quarantined_content_count":s.quarantined.len(),
            "unscanned_refs":s.refs.values().filter(|r|r.guild==guild&&Self::clean(&s,&r.asset.checksum).is_err()).count()}),
        )
    }
    /// Conservative aggregate logical quota, including reserved upload sizes.
    /// The configured budget must additionally reserve temporary spool capacity.
    pub fn with_limits(mut self, global_quota: u64, slots: u32) -> Result<Self> {
        if global_quota < self.guild_quota || slots == 0 || slots > 64 {
            return Err(Error::Invalid);
        }
        self.global_quota = global_quota;
        self.slots = slots;
        Ok(self)
    }
    /// Trusted host configuration. The reserve is never taken from the
    /// request and must be consistent across all processes sharing this root.
    pub fn with_disk_reserve(mut self, reserve: u64) -> Result<Self> {
        if reserve == 0 || reserve >= fs2::total_space(&self.root)? {
            return Err(Error::Invalid);
        }
        self.disk_reserve = reserve;
        Ok(self)
    }
    /// Leave existing reads, privacy retirement and reconciliation available.
    pub fn without_new_admission(mut self) -> Self {
        self.new_admission = false;
        self
    }
    pub fn admits_new(&self) -> bool {
        self.new_admission
    }
    fn require_disk(&self, additional: u64) -> Result<()> {
        if !self.new_admission {
            return Err(Error::Storage);
        }
        if self.disk_reserve != 0
            && fs2::available_space(&self.root)?
                < self
                    .disk_reserve
                    .checked_add(additional)
                    .ok_or(Error::Limit)?
        {
            return Err(Error::Limit);
        }
        Ok(())
    }
    fn require_disk_admission(&self, s: &State, bytes: u64) -> Result<()> {
        if !self.new_admission {
            return Err(Error::Storage);
        }
        if self.disk_reserve == 0 {
            return Ok(());
        }
        // Conservative projected space: unfinished uploads may require their
        // remaining chunk bytes plus an install copy. Spools may require both
        // complete copies. Overcount partial spools rather than overcommit.
        let mut projected = bytes.checked_mul(2).ok_or(Error::Limit)?;
        for upload in s.uploads.values().filter(|u| u.completed.is_none()) {
            let remaining = upload
                .request
                .size_bytes
                .checked_sub(upload.offset)
                .ok_or(Error::Storage)?;
            projected = projected
                .checked_add(remaining)
                .and_then(|v| v.checked_add(upload.request.size_bytes))
                .ok_or(Error::Limit)?;
        }
        for spool in s.spools.values() {
            projected = projected
                .checked_add(spool.bytes.checked_mul(2).ok_or(Error::Limit)?)
                .ok_or(Error::Limit)?;
        }
        self.require_disk(projected)
    }
    /// Cross-process bounded work on a single private storage root. Kernel
    /// releases the slot on process death; no persisted lease can get stuck.
    pub fn slot(&self) -> Result<File> {
        // Temporary contention is not an oversized payload. Bound the wait;
        // each attempt still acquires the same kernel-enforced worker slot.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match self.try_slot() {
                Err(Error::Busy) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                result => return result,
            }
        }
    }
    fn try_slot(&self) -> Result<File> {
        for i in 0..self.slots {
            let f = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(self.root.join(format!("slot-{i}")))?;
            match FileExt::try_lock_exclusive(&f) {
                Ok(()) => return Ok(f),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => return Err(Error::Storage),
            }
        }
        Err(Error::Busy)
    }
    fn op_hash(p: &Principal, op: Uuid) -> String {
        crate::sha256(format!("ccs-retired:{}:{}:{op}", p.guild_id, p.actor_id).as_bytes())
    }
    pub fn max_upload(&self) -> u64 {
        self.max_upload
    }
    fn lock(&self) -> Result<File> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join("lock"))?;
        f.lock_exclusive()?;
        Ok(f)
    }
    fn state(&self) -> Result<State> {
        match File::open(self.root.join("state.json")) {
            Ok(f) => Ok(serde_json::from_reader(f)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(_) => Err(Error::Storage),
        }
    }
    fn save(&self, state: &State) -> Result<()> {
        let mut t = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(t.as_file_mut(), state)?;
        t.as_file().sync_all()?;
        t.persist(self.root.join("state.json"))
            .map_err(|_| Error::Storage)?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
    fn part(&self, id: Uuid) -> PathBuf {
        self.root.join("chunks").join(id.to_string())
    }
    fn blob(&self, sha: &str) -> Result<PathBuf> {
        if !valid_sha(sha) {
            return Err(Error::Invalid);
        }
        Ok(self.root.join("blobs").join(sha))
    }
    fn reserve(&self, s: &State, guild: &str, additional: u64) -> Result<()> {
        let mut n = additional;
        for u in s
            .uploads
            .values()
            .filter(|u| u.principal.guild_id == guild && u.completed.is_none())
        {
            n = n.checked_add(u.request.size_bytes).ok_or(Error::Limit)?;
        }
        for r in s.refs.values().filter(|r| r.guild == guild) {
            n = n.checked_add(r.asset.size_bytes).ok_or(Error::Limit)?;
        }
        let mut total = additional;
        for u in s.uploads.values().filter(|u| u.completed.is_none()) {
            total = total
                .checked_add(u.request.size_bytes)
                .ok_or(Error::Limit)?;
        }
        for r in s.refs.values() {
            total = total.checked_add(r.asset.size_bytes).ok_or(Error::Limit)?;
        }
        for spool in s.spools.values() {
            total = total.checked_add(spool.bytes).ok_or(Error::Limit)?;
            if spool.guild == guild {
                n = n.checked_add(spool.bytes).ok_or(Error::Limit)?;
            }
        }
        if n > self.guild_quota || total > self.global_quota {
            Err(Error::Limit)
        } else {
            Ok(())
        }
    }
    fn check_upload<'a>(u: &'a Upload, p: &'a Principal) -> Result<Check<'a>> {
        if &u.principal != p {
            return Err(Error::NotFound);
        }
        Ok(Check {
            principal: p,
            action: if u.request.kind == Kind::Original {
                Action::Import
            } else {
                Action::Upload
            },
            resource: u.request.project_id,
            revision: Some(u.request.project_revision),
            asset: None,
            lease: None,
        })
    }
    fn status(id: Uuid, u: &Upload) -> UploadStatus {
        UploadStatus {
            upload_id: id,
            offset: u.offset,
            chunk_bytes: CHUNK_BYTES,
            completed: u.completed.clone(),
        }
    }
    pub fn create(&self, p: &Principal, r: CreateUpload, gate: &dyn Gate) -> Result<UploadStatus> {
        if r.kind == Kind::Original {
            return Err(Error::Invalid);
        }
        self.create_inner(p, r, gate)
    }
    /// Separate from project upload authority. The resource and operation
    /// key are the same server-issued submission intent.
    pub(crate) fn create_original(
        &self,
        p: &Principal,
        r: CreateUpload,
        gate: &dyn Gate,
    ) -> Result<UploadStatus> {
        if r.kind != Kind::Original || r.project_id != r.operation_key || r.project_revision == 0 {
            return Err(Error::Invalid);
        }
        self.create_inner(p, r, gate)
    }
    fn create_inner(
        &self,
        p: &Principal,
        r: CreateUpload,
        gate: &dyn Gate,
    ) -> Result<UploadStatus> {
        if r.size_bytes > self.max_upload
            || (r.kind == Kind::Thumbnail && r.size_bytes > 2 * 1024 * 1024)
        {
            return Err(Error::Limit);
        }
        if !safe_filename(&r.filename)
            || r.operation_key.is_nil()
            || r.size_bytes == 0
            || r.sha256.as_deref().is_some_and(|s| !valid_sha(s))
        {
            return Err(Error::Invalid);
        }
        let check = Check {
            principal: p,
            action: if r.kind == Kind::Original {
                Action::Import
            } else {
                Action::Upload
            },
            resource: r.project_id,
            revision: Some(r.project_revision),
            asset: None,
            lease: None,
        };
        authorize(gate, &check)?;
        let _lock = self.lock()?;
        let mut s = self.state()?;
        if s.retired_operations
            .contains(&Self::op_hash(p, r.operation_key))
        {
            return Err(Error::Forbidden);
        }
        if let Some((id, u)) = s
            .uploads
            .iter()
            .find(|(_, u)| u.principal == *p && u.request.operation_key == r.operation_key)
        {
            return if u.request == r {
                Ok(Self::status(*id, u))
            } else {
                Err(Error::Conflict)
            };
        }
        if r.kind == Kind::Original
            && (s
                .imports
                .values()
                .any(|i| i.principal == *p && i.operation == r.operation_key)
                || s.spools
                    .values()
                    .any(|spool| spool.operation_hash == Self::op_hash(p, r.operation_key)))
        {
            return Err(Error::Conflict);
        }
        self.reserve(&s, &p.guild_id, r.size_bytes)?;
        self.require_disk_admission(&s, r.size_bytes)?;
        let id = Uuid::new_v4();
        let f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.part(id))?;
        f.sync_all()?;
        File::open(self.root.join("chunks"))?.sync_all()?;
        let u = Upload {
            principal: p.clone(),
            request: r,
            offset: 0,
            completed: None,
            created: now(),
        };
        let status = Self::status(id, &u);
        s.uploads.insert(id, u);
        self.save(&s)?;
        Ok(status)
    }
    pub fn verify_upload_binding(
        &self,
        p: &Principal,
        project: Uuid,
        revision: u64,
        id: Uuid,
        kind: Kind,
        gate: &dyn Gate,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let u = s.uploads.get(&id).ok_or(Error::NotFound)?;
        if u.request.project_id != project
            || u.request.project_revision != revision
            || u.request.kind != kind
        {
            return Err(Error::Conflict);
        }
        authorize(gate, &Self::check_upload(u, p)?)
    }
    pub fn upload_binding(
        &self,
        p: &Principal,
        project: Uuid,
        id: Uuid,
        gate: &dyn Gate,
    ) -> Result<(u64, Kind)> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let u = s.uploads.get(&id).ok_or(Error::NotFound)?;
        if u.request.project_id != project {
            return Err(Error::NotFound);
        }
        authorize(gate, &Self::check_upload(u, p)?)?;
        Ok((u.request.project_revision, u.request.kind))
    }
    /// Read-only resume lookup: operation is bound to the authenticated
    /// principal, current intent revision and original-media purpose.
    pub(crate) fn original_status(
        &self,
        p: &Principal,
        op: Uuid,
        revision: u64,
        gate: &dyn Gate,
    ) -> Result<UploadStatus> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let mut candidates = s
            .uploads
            .iter()
            .filter(|(_, u)| u.principal == *p && u.request.operation_key == op);
        let (id, u) = candidates.next().ok_or(Error::NotFound)?;
        if candidates.next().is_some()
            || u.request.project_id != op
            || u.request.project_revision != revision
            || u.request.kind != Kind::Original
        {
            return Err(Error::Conflict);
        }
        authorize(gate, &Self::check_upload(u, p)?)?;
        Ok(Self::status(*id, u))
    }
    pub fn offset(
        &self,
        p: &Principal,
        project: Uuid,
        id: Uuid,
        gate: &dyn Gate,
    ) -> Result<UploadStatus> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let u = s.uploads.get(&id).ok_or(Error::NotFound)?;
        if u.request.project_id != project {
            return Err(Error::NotFound);
        }
        authorize(gate, &Self::check_upload(u, p)?)?;
        Ok(Self::status(id, u))
    }
    pub fn append(
        &self,
        p: &Principal,
        project: Uuid,
        id: Uuid,
        offset: u64,
        bytes: &[u8],
        gate: &dyn Gate,
    ) -> Result<UploadStatus> {
        if bytes.is_empty() || bytes.len() as u64 > CHUNK_BYTES {
            return Err(Error::Limit);
        }
        let _lock = self.lock()?;
        let mut s = self.state()?;
        let u = s.uploads.get_mut(&id).ok_or(Error::NotFound)?;
        if u.request.project_id != project {
            return Err(Error::NotFound);
        }
        authorize(gate, &Self::check_upload(u, p)?)?;
        if u.completed.is_some() || offset != u.offset {
            return Err(Error::Conflict);
        }
        let next = offset.checked_add(bytes.len() as u64).ok_or(Error::Limit)?;
        if next > u.request.size_bytes {
            return Err(Error::Limit);
        }
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.part(id))?;
        if f.metadata()?.len() < u.offset {
            return Err(Error::Storage);
        }
        // A crash after data fsync but before state commit leaves only unacknowledged tail.
        f.set_len(u.offset)?;
        f.seek(SeekFrom::Start(u.offset))?;
        self.require_disk(bytes.len() as u64)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        u.offset = next;
        u.created = now();
        let status = Self::status(id, u);
        self.save(&s)?;
        Ok(status)
    }
    fn install(&self, path: &Path, asset: &Asset) -> Result<()> {
        let target = self.blob(&asset.checksum)?;
        if target.exists() {
            let (sha, n) = digest(File::open(&target)?)?;
            if sha != asset.checksum || n != asset.size_bytes {
                return Err(Error::Storage);
            }
        } else {
            self.require_disk(asset.size_bytes)?;
            let mut t = tempfile::NamedTempFile::new_in(self.root.join("blobs"))?;
            let (mut input, mut out) = (File::open(path)?, t.as_file_mut());
            io::copy(&mut input, &mut out)?;
            t.as_file().sync_all()?;
            let (sha, n) = digest(File::open(t.path())?)?;
            if sha != asset.checksum || n != asset.size_bytes {
                return Err(Error::Storage);
            }
            t.persist_noclobber(target).map_err(|_| Error::Storage)?;
            File::open(self.root.join("blobs"))?.sync_all()?;
        }
        Ok(())
    }
    pub fn complete(
        &self,
        p: &Principal,
        project: Uuid,
        id: Uuid,
        probe: &Sandbox,
        gate: &dyn Gate,
    ) -> Result<Asset> {
        let _slot = self.slot()?;
        let request = {
            let _lock = self.lock()?;
            let s = self.state()?;
            let u = s.uploads.get(&id).ok_or(Error::NotFound)?;
            if u.request.project_id != project {
                return Err(Error::NotFound);
            }
            authorize(gate, &Self::check_upload(u, p)?)?;
            if let Some(a) = &u.completed {
                Self::clean(&s, &a.checksum)?;
                if u.request.kind == Kind::Original
                    && !s.imports.get(&a.asset_ref).is_some_and(|i| {
                        i.scan_policy == Some(crate::scan::ScanPolicy::ReputationRequired)
                    })
                {
                    return Err(Error::Provider);
                }
                return Ok(a.clone());
            }
            if u.offset != u.request.size_bytes {
                return Err(Error::Conflict);
            }
            let f = OpenOptions::new().write(true).open(self.part(id))?;
            if f.metadata()?.len() < u.offset {
                return Err(Error::Storage);
            }
            f.set_len(u.offset)?;
            u.request.clone()
        };
        // No long state lock across probing. Once the committed offset is full, append cannot change the bytes.
        let part = self.part(id);
        let (sha, size) = digest(File::open(&part)?)?;
        if size != request.size_bytes || request.sha256.as_ref().is_some_and(|v| *v != sha) {
            return Err(Error::Invalid);
        }
        self.scan_file(
            &part,
            &sha,
            size,
            if request.kind == Kind::Original {
                crate::scan::ScanPolicy::ReputationRequired
            } else {
                crate::scan::ScanPolicy::Legacy
            },
        )?;
        let native = probe.verify(&part, request.kind)?;
        let _lock = self.lock()?;
        let mut s = self.state()?;
        Self::clean(&s, &sha)?;
        let u = s.uploads.get_mut(&id).ok_or(Error::NotFound)?;
        authorize(gate, &Self::check_upload(u, p)?)?;
        if let Some(a) = &u.completed {
            return Ok(a.clone());
        }
        let asset = Asset {
            asset_ref: Uuid::new_v4(),
            checksum: sha,
            size_bytes: size,
            native,
        };
        self.install(&part, &asset)?;
        u.completed = Some(asset.clone());
        if request.kind == Kind::Original {
            let identity = crate::sha256(
                format!(
                    "ccs-web-original:{}:{}",
                    request.operation_key, asset.checksum
                )
                .as_bytes(),
            );
            s.imports.insert(
                asset.asset_ref,
                Import {
                    principal: p.clone(),
                    operation: request.operation_key,
                    identity,
                    asset: asset.clone(),
                    scan_policy: Some(crate::scan::ScanPolicy::ReputationRequired),
                    source_created_at: None,
                },
            );
        }
        s.refs.insert(
            asset.asset_ref,
            Ref {
                guild: p.guild_id.clone(),
                resource: project,
                kind: request.kind,
                asset: asset.clone(),
                due: None,
                created: now(),
            },
        );
        self.save(&s)?;
        // Metadata and immutable blob are durable; an interrupted unlink is reclaimable.
        let _ = fs::remove_file(part);
        Ok(asset)
    }
    pub fn import_receipt(
        &self,
        p: &Principal,
        operation: Uuid,
        identity: &str,
        revision: Option<u64>,
        gate: &dyn Gate,
        lease: Option<&str>,
    ) -> Result<Option<Asset>> {
        authorize(
            gate,
            &Check {
                principal: p,
                action: Action::Import,
                resource: operation,
                revision,
                asset: None,
                lease,
            },
        )?;
        let _lock = self.lock()?;
        let s = self.state()?;
        if s.retired_operations.contains(&Self::op_hash(p, operation)) {
            return Err(Error::Forbidden);
        }
        match s
            .imports
            .values()
            .find(|v| v.principal == *p && v.operation == operation)
        {
            Some(v) if v.identity == identity => {
                Self::clean(&s, &v.asset.checksum)?;
                Ok(Some(v.asset.clone()))
            }
            Some(_) => Err(Error::Conflict),
            None => Ok(None),
        }
    }
    /// Only web imports with a durable non-legacy scan-policy proof qualify.
    pub(crate) fn web_import_receipt(
        &self,
        p: &Principal,
        op: Uuid,
        identity: &str,
        revision: u64,
        gate: &dyn Gate,
    ) -> Result<Option<Asset>> {
        let result = self.import_receipt(p, op, identity, Some(revision), gate, None)?;
        if let Some(ref asset) = result {
            self.web_scan_proof(p, op, asset.asset_ref)?;
        }
        Ok(result)
    }
    pub fn web_scan_proof(
        &self,
        p: &Principal,
        op: Uuid,
        asset: Uuid,
    ) -> Result<crate::scan::ScanPolicy> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let i = s.imports.get(&asset).ok_or(Error::NotFound)?;
        if i.principal != *p || i.operation != op {
            return Err(Error::NotFound);
        }
        Self::clean(&s, &i.asset.checksum)?;
        i.scan_policy
            .filter(|policy| *policy != crate::scan::ScanPolicy::Legacy)
            .ok_or(Error::Provider)
    }
    pub(crate) fn web_source_created_at(
        &self,
        p: &Principal,
        op: Uuid,
        asset: Uuid,
    ) -> Result<Option<String>> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let i = s.imports.get(&asset).ok_or(Error::NotFound)?;
        if i.principal != *p || i.operation != op {
            return Err(Error::NotFound);
        }
        Self::clean(&s, &i.asset.checksum)?;
        Ok(i.source_created_at.clone())
    }
    /// Actor- and operation-bound C receipt, never a raw path.
    pub fn submission_receipt(
        &self,
        p: &Principal,
        operation: Option<Uuid>,
        id: Uuid,
        gate: &dyn Gate,
    ) -> Result<Asset> {
        let _lock = self.lock()?;
        let s = self.state()?;
        let i = s.imports.get(&id).ok_or(Error::NotFound)?;
        if i.principal != *p || operation.is_some_and(|o| o != i.operation) {
            return Err(Error::NotFound);
        }
        authorize(
            gate,
            &Check {
                principal: p,
                action: Action::Import,
                resource: i.operation,
                revision: None,
                asset: Some(id),
                lease: None,
            },
        )?;
        Self::clean(&s, &i.asset.checksum)?;
        Ok(i.asset.clone())
    }
    /// A metadata row for an accepted C upload must refer to its exact receipt.
    pub fn accepted_original(
        &self,
        p: &Principal,
        clip: Uuid,
        revision: u64,
        id: Uuid,
        lease: &str,
        gate: &dyn Gate,
    ) -> Result<Asset> {
        authorize(
            gate,
            &Check {
                principal: p,
                action: Action::Import,
                resource: clip,
                revision: Some(revision),
                asset: Some(id),
                lease: Some(lease),
            },
        )?;
        let _lock = self.lock()?;
        let s = self.state()?;
        let r = s.refs.get(&id).ok_or(Error::NotFound)?;
        if r.guild != p.guild_id || r.kind != Kind::Original || !s.imports.contains_key(&id) {
            return Err(Error::NotFound);
        }
        Self::clean(&s, &r.asset.checksum)?;
        Ok(r.asset.clone())
    }
    pub fn quarantine(&self) -> Result<tempfile::NamedTempFile> {
        Ok(tempfile::NamedTempFile::new_in(self.root.join("chunks"))?)
    }
    /// Called only by a worker holding a slot for the entire lifetime of the
    /// returned spool. Admission and reservation are atomic across processes.
    pub(crate) fn reserve_import(
        &self,
        p: &Principal,
        operation: Uuid,
        bytes: u64,
        check: &Check<'_>,
        gate: &dyn Gate,
    ) -> Result<ReservedSpool> {
        if bytes == 0 || bytes > self.max_upload {
            return Err(Error::Limit);
        }
        if check.principal != p || check.resource != operation || check.action != Action::Import {
            return Err(Error::Forbidden);
        }
        authorize(gate, check)?;
        let _lock = self.lock()?;
        let mut s = self.state()?;
        let operation_hash = Self::op_hash(p, operation);
        if s.retired_operations.contains(&operation_hash) {
            return Err(Error::Forbidden);
        }
        if s.spools
            .values()
            .any(|r| r.operation_hash == operation_hash)
            || s.imports
                .values()
                .any(|r| r.principal == *p && r.operation == operation)
            || s.uploads
                .values()
                .any(|r| r.principal == *p && r.request.operation_key == operation)
        {
            return Err(Error::Busy);
        }
        self.reserve(&s, &p.guild_id, bytes)?;
        // There can be both a spool and an immutable install copy.
        // Logical quota is reserved here; physical reserve is checked again
        // before the copy. Other unrelated writers may still fill the FS.
        self.require_disk_admission(&s, bytes)?;
        let file = self.quarantine()?;
        let id = Uuid::new_v4();
        s.spools.insert(
            id,
            SpoolReservation {
                guild: p.guild_id.clone(),
                operation_hash,
                bytes,
            },
        );
        self.save(&s)?;
        Ok(ReservedSpool {
            store: self.clone(),
            file: Some(file),
            id,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_import(
        &self,
        p: &Principal,
        operation: Uuid,
        identity: &str,
        path: &Path,
        probe: &Sandbox,
        revision: Option<u64>,
        gate: &dyn Gate,
        lease: Option<&str>,
    ) -> Result<Asset> {
        self.finish_import_inner(
            p,
            operation,
            identity,
            path,
            probe,
            revision,
            gate,
            lease,
            None,
            crate::scan::ScanPolicy::Legacy,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish_reserved_discord_import(
        &self,
        p: &Principal,
        operation: Uuid,
        identity: &str,
        spool: &ReservedSpool,
        probe: &Sandbox,
        revision: Option<u64>,
        gate: &dyn Gate,
        lease: Option<&str>,
    ) -> Result<Asset> {
        if spool.store.root != self.root {
            return Err(Error::Forbidden);
        }
        self.finish_import_inner(
            p,
            operation,
            identity,
            spool.path(),
            probe,
            revision,
            gate,
            lease,
            Some(spool.id),
            crate::scan::ScanPolicy::ReputationRequired,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish_reserved_provider_import(
        &self,
        p: &Principal,
        operation: Uuid,
        identity: &str,
        spool: &ReservedSpool,
        probe: &Sandbox,
        revision: u64,
        gate: &dyn Gate,
        lease: &str,
        policy: crate::scan::ScanPolicy,
    ) -> Result<Asset> {
        if spool.store.root != self.root
            || policy == crate::scan::ScanPolicy::Legacy
            || lease.is_empty()
        {
            return Err(Error::Forbidden);
        }
        self.finish_import_inner(
            p,
            operation,
            identity,
            spool.path(),
            probe,
            Some(revision),
            gate,
            Some(lease),
            Some(spool.id),
            policy,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish_reserved_web_import(
        &self,
        p: &Principal,
        operation: Uuid,
        identity: &str,
        spool: &ReservedSpool,
        probe: &Sandbox,
        revision: u64,
        gate: &dyn Gate,
        policy: crate::scan::ScanPolicy,
        source_created_at: String,
    ) -> Result<Asset> {
        if spool.store.root != self.root || policy == crate::scan::ScanPolicy::Legacy {
            return Err(Error::Forbidden);
        }
        self.finish_import_inner(
            p,
            operation,
            identity,
            spool.path(),
            probe,
            Some(revision),
            gate,
            None,
            Some(spool.id),
            policy,
            Some(source_created_at),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn finish_import_inner(
        &self,
        p: &Principal,
        operation: Uuid,
        identity: &str,
        path: &Path,
        probe: &Sandbox,
        revision: Option<u64>,
        gate: &dyn Gate,
        lease: Option<&str>,
        reservation: Option<Uuid>,
        scan_policy: crate::scan::ScanPolicy,
        source_created_at: Option<String>,
    ) -> Result<Asset> {
        let check = Check {
            principal: p,
            action: Action::Import,
            resource: operation,
            revision,
            asset: None,
            lease,
        };
        authorize(gate, &check)?;
        if !valid_sha(identity)
            || !path.canonicalize()?.starts_with(self.root.join("chunks"))
            || fs::symlink_metadata(path)?.file_type().is_symlink()
        {
            return Err(Error::Invalid);
        }
        let (sha, size) = digest(File::open(path)?)?;
        if size == 0 || size > self.max_upload {
            return Err(Error::Limit);
        }
        self.scan_file(path, &sha, size, scan_policy)?;
        let native = probe.verify(path, Kind::Original)?;
        let _lock = self.lock()?;
        let mut s = self.state()?;
        Self::clean(&s, &sha)?;
        authorize(gate, &check)?;
        if s.retired_operations.contains(&Self::op_hash(p, operation)) {
            return Err(Error::Forbidden);
        }
        if let Some(v) = s
            .imports
            .values()
            .find(|v| v.principal == *p && v.operation == operation)
        {
            return if v.identity == identity
                && v.asset.checksum == sha
                && (scan_policy == crate::scan::ScanPolicy::Legacy
                    || v.scan_policy == Some(scan_policy))
                && v.source_created_at == source_created_at
            {
                Ok(v.asset.clone())
            } else {
                Err(Error::Conflict)
            };
        }
        if let Some(id) = reservation {
            let reserved = s.spools.remove(&id).ok_or(Error::Conflict)?;
            if reserved.guild != p.guild_id
                || reserved.operation_hash != Self::op_hash(p, operation)
                || reserved.bytes != size
            {
                return Err(Error::Conflict);
            }
        }
        self.reserve(&s, &p.guild_id, size)?;
        let a = Asset {
            asset_ref: Uuid::new_v4(),
            checksum: sha,
            size_bytes: size,
            native,
        };
        self.install(path, &a)?;
        s.refs.insert(
            a.asset_ref,
            Ref {
                guild: p.guild_id.clone(),
                resource: operation,
                kind: Kind::Original,
                asset: a.clone(),
                due: None,
                created: now(),
            },
        );
        s.imports.insert(
            a.asset_ref,
            Import {
                principal: p.clone(),
                operation,
                identity: identity.into(),
                asset: a.clone(),
                scan_policy: Some(scan_policy),
                source_created_at,
            },
        );
        self.save(&s)?;
        Ok(a)
    }
    /// Internal only. The gate must authorize the actual resource-to-asset relation.
    /// No caller gets a raw filesystem path.
    pub fn open(&self, gate: Arc<dyn Gate>, access: Access, expires: u64) -> Result<GuardedReader> {
        if expires <= now() || expires > now() + 300 {
            return Err(Error::Forbidden);
        }
        authorize(gate.as_ref(), &access.check())?;
        let slot = if access.action == Action::Export {
            None
        } else {
            Some(self.slot()?)
        };
        let _lock = self.lock()?;
        let mut s = self.state()?;
        authorize(gate.as_ref(), &access.check())?;
        let r = s.refs.get(&access.asset).ok_or(Error::NotFound)?;
        if r.guild != access.principal.guild_id {
            return Err(Error::NotFound);
        }
        Self::clean(&s, &r.asset.checksum)?;
        let metadata = r.asset.clone();
        let file = File::open(self.blob(&metadata.checksum)?)?;
        if file.metadata()?.len() != metadata.size_bytes {
            return Err(Error::Storage);
        }
        let id = Uuid::new_v4();
        s.leases.insert(
            id,
            Lease {
                asset: access.asset,
                expires,
            },
        );
        self.save(&s)?;
        Ok(GuardedReader {
            store: self.clone(),
            _slot: slot,
            gate,
            access,
            expires,
            id,
            file,
            metadata,
        })
    }
    /// Only trusted confirmed-public ledger may set the timestamp; routine opt-out is not public deletion.
    pub fn schedule_public_retention(
        &self,
        p: &Principal,
        asset: Uuid,
        confirmed_public_at: u64,
        gate: &dyn Gate,
    ) -> Result<u64> {
        if confirmed_public_at == 0 || confirmed_public_at > now() {
            return Err(Error::Invalid);
        }
        let due = confirmed_public_at
            .checked_add(RETENTION_SECONDS)
            .ok_or(Error::Invalid)?;
        self.schedule(p, asset, due, gate)
    }
    /// Trusted policy supplies review/revocation deadline; gate checks open project references.
    pub fn schedule(&self, p: &Principal, asset: Uuid, due: u64, gate: &dyn Gate) -> Result<u64> {
        authorize(
            gate,
            &Check {
                principal: p,
                action: Action::Retention,
                resource: asset,
                revision: None,
                asset: Some(asset),
                lease: None,
            },
        )?;
        let _lock = self.lock()?;
        let mut s = self.state()?;
        let r = s.refs.get_mut(&asset).ok_or(Error::NotFound)?;
        if r.guild != p.guild_id {
            return Err(Error::NotFound);
        }
        // Repeated publication of the same source extends, never shortens, retention.
        r.due = Some(r.due.map_or(due, |old| old.max(due)));
        let actual = r.due.ok_or(Error::Storage)?;
        self.save(&s)?;
        Ok(actual)
    }
    /// A has committed the irreversible current retention decision. Unlike a
    /// provisional publication TTL, this may shorten a prior local deadline.
    pub fn retire_now(&self, p: &Principal, asset: Uuid, gate: &dyn Gate) -> Result<u64> {
        if p.actor_id != "service:retention" {
            return Err(Error::Forbidden);
        }
        let check = Check {
            principal: p,
            action: Action::Retention,
            resource: asset,
            revision: None,
            asset: Some(asset),
            lease: None,
        };
        authorize(gate, &check)?;
        let _lock = self.lock()?;
        let mut s = self.state()?;
        let r = s.refs.get_mut(&asset).ok_or(Error::NotFound)?;
        if r.guild != p.guild_id {
            return Err(Error::NotFound);
        }
        authorize(gate, &check)?;
        let due = now();
        r.due = Some(due);
        self.save(&s)?;
        Ok(due)
    }
    pub fn collect(&self, p: &Principal, asset: Uuid, at: u64, gate: &dyn Gate) -> Result<bool> {
        if at > now() {
            return Err(Error::Invalid);
        }
        let check = Check {
            principal: p,
            action: Action::Retention,
            resource: asset,
            revision: None,
            asset: Some(asset),
            lease: None,
        };
        authorize(gate, &check)?;
        let _lock = self.lock()?;
        let mut s = self.state()?;
        if let Some(receipt) = s.deletion_receipts.get(&asset) {
            return if receipt.guild == p.guild_id {
                Ok(false)
            } else {
                Err(Error::NotFound)
            };
        }
        if let Some(pending) = s.pending_deletions.get(&asset) {
            if pending.guild != p.guild_id {
                return Err(Error::NotFound);
            }
            gate.retention_effect(&check, &mut || self.finish_deletion(&mut s, asset))?;
            return Ok(true);
        }
        let Some(r) = s.refs.get(&asset) else {
            return Ok(false);
        };
        if r.guild != p.guild_id {
            return Err(Error::NotFound);
        }
        if r.due.is_none_or(|due| due > at)
            || s.leases
                .values()
                .any(|l| l.asset == asset && l.expires > at)
        {
            return Ok(false);
        }
        let sha = r.asset.checksum.clone();
        gate.retention_effect(&check, &mut || {
            s.refs.remove(&asset);
            if let Some(i) = s.imports.remove(&asset) {
                s.retired_operations
                    .insert(Self::op_hash(&i.principal, i.operation));
            }
            let keys: Vec<_> = s
                .uploads
                .iter()
                .filter(|(_, u)| u.completed.as_ref().is_some_and(|a| a.asset_ref == asset))
                .map(|(id, u)| (*id, Self::op_hash(&u.principal, u.request.operation_key)))
                .collect();
            for (id, key) in keys {
                s.uploads.remove(&id);
                s.retired_operations.insert(key);
            }
            s.leases.retain(|_, l| l.asset != asset && l.expires > at);
            s.pending_deletions.insert(
                asset,
                PendingDeletion {
                    guild: p.guild_id.clone(),
                    checksum: sha.clone(),
                },
            );
            // Commit the logical retirement and durable unlink intent before
            // touching physical bytes. A crash cannot lose the deletion task.
            self.save(&s)?;
            self.finish_deletion(&mut s, asset)
        })?;
        Ok(true)
    }
    fn finish_deletion(&self, s: &mut State, asset: Uuid) -> Result<()> {
        let pending = s
            .pending_deletions
            .get(&asset)
            .cloned()
            .ok_or(Error::Storage)?;
        if s.refs.contains_key(&asset) || s.deletion_receipts.contains_key(&asset) {
            return Err(Error::Storage);
        }
        // An unfinished unlink for another logical ref still pins its
        // shared bytes, including when that ref's policy was suspended
        // after logical retirement. Only the last authorized ref unlinks.
        let last = !s
            .refs
            .values()
            .any(|r| r.asset.checksum == pending.checksum)
            && !s
                .pending_deletions
                .iter()
                .any(|(id, d)| *id != asset && d.checksum == pending.checksum);
        if last {
            match fs::remove_file(self.blob(&pending.checksum)?) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err(Error::Storage),
            }
            // Even absence after a crash must be made durable before ACK.
            File::open(self.root.join("blobs"))?.sync_all()?;
        }
        s.pending_deletions.remove(&asset);
        s.deletion_receipts.insert(
            asset,
            DeletionReceipt {
                asset,
                guild: pending.guild,
                completed_at: now(),
                physical_removed: last,
            },
        );
        self.save(s)
    }
    /// Restart-safe retry. The authoritative retirement gate is checked again
    /// for each pending asset; no local deadline or receipt grants authority.
    pub fn retry_deletions(&self, p: &Principal, gate: &dyn Gate) -> Result<usize> {
        let ids = {
            let _lock = self.lock()?;
            self.state()?
                .pending_deletions
                .iter()
                .filter(|(_, d)| d.guild == p.guild_id)
                .map(|(id, _)| *id)
                .collect::<Vec<_>>()
        };
        let mut completed = 0;
        for id in ids {
            match self.collect(p, id, now(), gate) {
                Ok(true) => completed += 1,
                Ok(false) | Err(Error::Forbidden) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(completed)
    }
    pub fn deletion_receipts(&self, guild: &str) -> Result<Vec<DeletionReceipt>> {
        let _lock = self.lock()?;
        Ok(self
            .state()?
            .deletion_receipts
            .values()
            .filter(|r| r.guild == guild)
            .cloned()
            .collect())
    }
    /// Call only after the identical authoritative central receipt commits.
    pub fn acknowledge_deletion(&self, receipt: &DeletionReceipt) -> Result<()> {
        self.acknowledge_deletion_fenced(receipt, |effect| effect())
    }
    pub(crate) fn acknowledge_deletion_fenced(
        &self,
        receipt: &DeletionReceipt,
        fenced: impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut s = self.state()?;
        match s.deletion_receipts.get(&receipt.asset) {
            Some(saved) if saved == receipt => {}
            Some(_) => return Err(Error::Conflict),
            None => return Ok(()),
        }
        fenced(&mut || {
            s.deletion_receipts.remove(&receipt.asset);
            self.save(&s)
        })
    }
    /// The caller must hold the canonical privacy fence across the actual
    /// local effect. Collect candidates while holding the store lock first,
    /// matching the existing retention-effect lock order (store -> DB).
    pub(crate) fn purge_erased_uploads(
        &self,
        guild: &str,
        fenced: impl FnOnce(
            &[(Uuid, String, Uuid, Uuid)],
            &mut dyn FnMut(&[Uuid]) -> Result<usize>,
        ) -> Result<usize>,
    ) -> Result<usize> {
        let _lock = self.lock()?;
        let mut s = self.state()?;
        let candidates = s
            .uploads
            .iter()
            .filter(|(_, u)| u.principal.guild_id == guild && u.completed.is_none())
            .map(|(id, u)| {
                (
                    *id,
                    u.principal.actor_id.clone(),
                    u.request.project_id,
                    u.request.operation_key,
                )
            })
            .collect::<Vec<_>>();
        fenced(&candidates, &mut |ids| {
            let mut keys = Vec::new();
            for id in ids {
                let u = s.uploads.get(id).ok_or(Error::Conflict)?;
                if u.principal.guild_id != guild || u.completed.is_some() {
                    return Err(Error::Forbidden);
                }
                keys.push((*id, Self::op_hash(&u.principal, u.request.operation_key)));
            }
            for (id, key) in &keys {
                s.uploads.remove(id);
                s.retired_operations.insert(key.clone());
            }
            self.save(&s)?;
            for (id, _) in &keys {
                match fs::remove_file(self.part(*id)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => return Err(Error::Storage),
                }
            }
            File::open(self.root.join("chunks"))?.sync_all()?;
            Ok(keys.len())
        })
    }
    /// Local inventory for a scoped trusted lifecycle worker; never browser data.
    pub fn inventory(&self, guild: &str) -> Result<Vec<LocalRef>> {
        let _lock = self.lock()?;
        let s = self.state()?;
        Ok(s.refs
            .values()
            .filter(|r| r.guild == guild)
            .map(|r| {
                let imported = s.imports.get(&r.asset.asset_ref);
                let uploaded = s.uploads.values().find(|u| {
                    u.completed
                        .as_ref()
                        .is_some_and(|a| a.asset_ref == r.asset.asset_ref)
                });
                LocalRef {
                    asset: r.asset.asset_ref,
                    resource: r.resource,
                    kind: r.kind,
                    created: r.created,
                    actor: imported
                        .map(|i| i.principal.actor_id.clone())
                        .or_else(|| uploaded.map(|u| u.principal.actor_id.clone())),
                }
            })
            .collect())
    }
    /// Remove abandoned unverified chunks and reconcile crash tails/orphan
    /// blobs. Acquire all worker slots first: no concurrent E spool/probe.
    pub fn reconcile(&self, at: u64, upload_ttl: u64) -> Result<Recovery> {
        self.reconcile_fenced(at, upload_ttl, |_, effect| effect())
    }
    pub(crate) fn reconcile_fenced(
        &self,
        at: u64,
        upload_ttl: u64,
        fenced: impl FnOnce(
            &ReconcileCandidates,
            &mut dyn FnMut() -> Result<Recovery>,
        ) -> Result<Recovery>,
    ) -> Result<Recovery> {
        if at > now() || upload_ttl == 0 {
            return Err(Error::Invalid);
        }
        let mut slots = Vec::new();
        for _ in 0..self.slots {
            // Never wait while holding a partial set: abandon this sweep
            // promptly and let the regular lifecycle tick retry.
            slots.push(self.try_slot()?);
        }
        let _lock = self.lock()?;
        let candidates = self.reconcile_candidates(at, upload_ttl)?;
        fenced(&candidates, &mut || self.reconcile_locked(at, upload_ttl))
    }
    // Snapshot potential effects under the very same filesystem lock and
    // all worker slots. The canonical authority may veto the entire sweep
    // if local crash metadata and the central ledger disagree.
    fn reconcile_candidates(&self, at: u64, upload_ttl: u64) -> Result<ReconcileCandidates> {
        let s = self.state()?;
        let mut result = ReconcileCandidates::default();
        result
            .guilds
            .extend(s.uploads.values().map(|u| u.principal.guild_id.clone()));
        result
            .guilds
            .extend(s.refs.values().map(|r| r.guild.clone()));
        result
            .guilds
            .extend(s.imports.values().map(|i| i.principal.guild_id.clone()));
        result
            .guilds
            .extend(s.spools.values().map(|r| r.guild.clone()));
        result
            .guilds
            .extend(s.pending_deletions.values().map(|r| r.guild.clone()));
        result
            .guilds
            .extend(s.deletion_receipts.values().map(|r| r.guild.clone()));
        let mut expired = BTreeSet::new();
        for (id, u) in &s.uploads {
            if u.completed.is_none() && u.created.saturating_add(upload_ttl) <= at {
                expired.insert(*id);
                result.ids.push(id.to_string());
                result.ids.push(u.request.operation_key.to_string());
            }
        }
        for entry in fs::read_dir(self.root.join("chunks"))? {
            let e = entry?;
            if !e.file_type()?.is_file() {
                return Err(Error::Storage);
            }
            let name = e.file_name().into_string().map_err(|_| Error::Storage)?;
            if let Ok(id) = Uuid::parse_str(&name) {
                if expired.contains(&id)
                    || !s.uploads.get(&id).is_some_and(|u| u.completed.is_none())
                {
                    result.ids.push(id.to_string());
                }
            }
        }
        for entry in fs::read_dir(self.root.join("blobs"))? {
            let e = entry?;
            if !e.file_type()?.is_file() {
                return Err(Error::Storage);
            }
            let name = e.file_name().into_string().map_err(|_| Error::Storage)?;
            if !valid_sha(&name) {
                return Err(Error::Storage);
            }
            if !s.refs.values().any(|r| r.asset.checksum == name)
                && !s.pending_deletions.values().any(|d| d.checksum == name)
            {
                result.digests.push(name);
            }
        }
        result.ids.sort_unstable();
        result.ids.dedup();
        Ok(result)
    }
    fn reconcile_locked(&self, at: u64, upload_ttl: u64) -> Result<Recovery> {
        let mut s = self.state()?;
        let mut result = Recovery::default();
        // No live spool can coexist with ownership of all worker slots.
        s.spools.clear();
        let expired: Vec<_> = s
            .uploads
            .iter()
            .filter(|(_, u)| u.completed.is_none() && u.created.saturating_add(upload_ttl) <= at)
            .map(|(id, u)| (*id, Self::op_hash(&u.principal, u.request.operation_key)))
            .collect();
        for (id, key) in expired {
            s.uploads.remove(&id);
            s.retired_operations.insert(key);
            result.expired_uploads += 1;
        }
        s.leases.retain(|_, l| l.expires > at);
        self.save(&s)?;
        for entry in fs::read_dir(self.root.join("chunks"))? {
            let e = entry?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !e.file_type()?.is_file() {
                return Err(Error::Storage);
            }
            let u = Uuid::parse_str(&name)
                .ok()
                .and_then(|id| s.uploads.get(&id));
            match u {
                Some(u) if u.completed.is_none() => {
                    let f = OpenOptions::new().write(true).open(e.path())?;
                    let len = f.metadata()?.len();
                    if len < u.offset {
                        return Err(Error::Storage);
                    }
                    if len > u.offset {
                        f.set_len(u.offset)?;
                        f.sync_all()?;
                        result.truncated_tails += 1;
                    }
                }
                _ => {
                    fs::remove_file(e.path())?;
                    result.orphan_chunks += 1;
                }
            }
        }
        for entry in fs::read_dir(self.root.join("blobs"))? {
            let e = entry?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !e.file_type()?.is_file() {
                return Err(Error::Storage);
            }
            if !s.refs.values().any(|r| r.asset.checksum == name)
                && !s.pending_deletions.values().any(|d| d.checksum == name)
            {
                fs::remove_file(e.path())?;
                result.orphan_blobs += 1;
            }
        }
        for r in s.refs.values() {
            if fs::metadata(self.blob(&r.asset.checksum)?)?.len() != r.asset.size_bytes {
                return Err(Error::Storage);
            }
        }
        File::open(self.root.join("chunks"))?.sync_all()?;
        File::open(self.root.join("blobs"))?.sync_all()?;
        Ok(result)
    }
    pub fn refcount(&self, checksum: &str) -> Result<usize> {
        let _lock = self.lock()?;
        Ok(self
            .state()?
            .refs
            .values()
            .filter(|r| r.asset.checksum == checksum)
            .count())
    }
}

/// Private RAII reservation. Drop removes bytes before releasing logical
/// capacity. If cleanup cannot commit, reconciliation reclaims it later.
pub(crate) struct ReservedSpool {
    store: Store,
    file: Option<tempfile::NamedTempFile>,
    id: Uuid,
}
impl ReservedSpool {
    pub(crate) fn as_file_mut(&mut self) -> &mut File {
        self.file
            .as_mut()
            .expect("live reserved spool")
            .as_file_mut()
    }
    pub(crate) fn as_file(&self) -> &File {
        self.file.as_ref().expect("live reserved spool").as_file()
    }
    fn path(&self) -> &Path {
        self.file.as_ref().expect("live reserved spool").path()
    }
}
impl Drop for ReservedSpool {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            if file.close().is_err() {
                // Preserve the reservation if the orphan could not be removed.
                return;
            }
        }
        let _ = (|| -> Result<()> {
            let _lock = self.store.lock()?;
            let mut s = self.store.state()?;
            if s.spools.remove(&self.id).is_some() {
                self.store.save(&s)?;
            }
            Ok(())
        })();
    }
}

#[derive(Clone, Debug)]
pub struct LocalRef {
    pub asset: Uuid,
    pub resource: Uuid,
    pub kind: Kind,
    pub created: u64,
    pub actor: Option<String>,
}
#[derive(Default, Debug)]
pub struct Recovery {
    pub expired_uploads: usize,
    pub truncated_tails: usize,
    pub orphan_chunks: usize,
    pub orphan_blobs: usize,
}
#[derive(Clone)]
pub struct Access {
    pub principal: Principal,
    pub action: Action,
    pub resource: Uuid,
    pub revision: Option<u64>,
    pub asset: Uuid,
    pub lease: Option<String>,
}
impl Access {
    fn check(&self) -> Check<'_> {
        Check {
            principal: &self.principal,
            action: self.action,
            resource: self.resource,
            revision: self.revision,
            asset: Some(self.asset),
            lease: self.lease.as_deref(),
        }
    }
}
pub struct GuardedReader {
    _slot: Option<File>,
    store: Store,
    gate: Arc<dyn Gate>,
    access: Access,
    expires: u64,
    id: Uuid,
    file: File,
    pub metadata: Asset,
}
impl GuardedReader {
    fn scan_still_clean(&self) -> bool {
        (|| -> Result<()> {
            let _lock = self.store.lock()?;
            let s = self.store.state()?;
            Store::clean(&s, &self.metadata.checksum)
        })()
        .is_ok()
    }
}
impl Read for GuardedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if now() >= self.expires
            || !self.scan_still_clean()
            || authorize(self.gate.as_ref(), &self.access.check()).is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "media access expired",
            ));
        }
        // Restrict the amount read between gate checks.
        let n = buf.len().min(65536);
        self.file.read(&mut buf[..n])
    }
}
impl Seek for GuardedReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if now() >= self.expires
            || !self.scan_still_clean()
            || authorize(self.gate.as_ref(), &self.access.check()).is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "media access expired",
            ));
        }
        self.file.seek(pos)
    }
}
impl Drop for GuardedReader {
    fn drop(&mut self) {
        let _ = (|| -> Result<()> {
            let _lock = self.store.lock()?;
            let mut s = self.store.state()?;
            s.leases.remove(&self.id);
            self.store.save(&s)
        })();
    }
}

#[cfg(test)]
mod delta_media_reservation_tests {
    use super::*;
    struct Allow;
    impl Gate for Allow {
        fn allowed(&self, _: &Check<'_>) -> Result<()> {
            Ok(())
        }
    }
    fn principal(guild: &str) -> Principal {
        Principal {
            guild_id: guild.into(),
            actor_id: "discord:123".into(),
        }
    }
    fn check(p: &Principal, op: Uuid) -> Check<'_> {
        Check {
            principal: p,
            resource: op,
            action: Action::Import,
            revision: None,
            asset: None,
            lease: None,
        }
    }
    #[test]
    fn pending_imports_charge_logical_quota_and_release_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 100, 100)
            .unwrap()
            .with_limits(150, 2)
            .unwrap();
        let p = principal("123");
        let other = principal("456");
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let slot = store.slot().unwrap();
        let spool = store
            .reserve_import(&p, a, 80, &check(&p, a), &Allow)
            .unwrap();
        assert!(matches!(
            store.reserve_import(&p, a, 80, &check(&p, a), &Allow),
            Err(Error::Busy)
        ));
        assert!(matches!(
            store.reserve_import(&p, b, 30, &check(&p, b), &Allow),
            Err(Error::Limit)
        ));
        assert!(matches!(
            store.reserve_import(&other, c, 80, &check(&other, c), &Allow),
            Err(Error::Limit)
        ));
        assert_eq!(
            store.storage_health("123").unwrap()["guild_reserved_bytes"],
            "80"
        );
        assert!(matches!(store.reconcile(now(), 60), Err(Error::Busy)));
        drop(spool);
        assert_eq!(
            store.storage_health("123").unwrap()["guild_reserved_bytes"],
            "0"
        );
        drop(slot);
        assert!(store.reconcile(now(), 60).is_ok());
    }
    #[test]
    fn crashed_reservation_is_reclaimed_only_after_slots_are_free() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 100, 100).unwrap();
        let p = principal("123");
        let op = Uuid::new_v4();
        let slot = store.slot().unwrap();
        let mut spool = store
            .reserve_import(&p, op, 100, &check(&p, op), &Allow)
            .unwrap();
        spool.as_file_mut().write_all(b"partial").unwrap();
        // Model persisted crash state without leaking an open descriptor.
        let file = spool.file.take().unwrap();
        let (_, path) = file.keep().unwrap();
        std::mem::forget(spool);
        assert!(matches!(store.reconcile(now(), 60), Err(Error::Busy)));
        drop(slot);
        let recovered = store.reconcile(now(), 60).unwrap();
        assert_eq!(recovered.orphan_chunks, 1);
        assert!(!path.exists());
        assert_eq!(
            store.storage_health("123").unwrap()["import_spool_count"],
            0
        );
    }
}

#[cfg(test)]
mod delta_media_deletion_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct Fenced {
        permit: AtomicBool,
        effects: AtomicUsize,
    }
    impl Gate for Fenced {
        fn allowed(&self, _: &Check<'_>) -> Result<()> {
            Ok(())
        }
        fn retention_effect(
            &self,
            c: &Check<'_>,
            effect: &mut dyn FnMut() -> Result<()>,
        ) -> Result<()> {
            assert_eq!(c.action, Action::Retention);
            if !self.permit.load(Ordering::SeqCst) {
                return Err(Error::Forbidden);
            }
            self.effects.fetch_add(1, Ordering::SeqCst);
            effect()
        }
    }
    fn ref_fixture(store: &Store, guild: &str, id: Uuid, sha: &str) {
        let _lock = store.lock().unwrap();
        let mut state = store.state().unwrap();
        state.refs.insert(
            id,
            Ref {
                guild: guild.into(),
                resource: Uuid::new_v4(),
                kind: Kind::Original,
                asset: Asset {
                    asset_ref: id,
                    checksum: sha.into(),
                    size_bytes: 7,
                    native: Native {
                        width: 1280,
                        height: 720,
                        duration_ms: Some(1000),
                        mime: "video/mp4".into(),
                    },
                },
                due: Some(now()),
                created: now(),
            },
        );
        store.save(&state).unwrap();
    }
    #[test]
    fn deletion_effect_fence_and_shared_bytes_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1024, 4096).unwrap();
        let p = Principal {
            guild_id: "123".into(),
            actor_id: "service:retention".into(),
        };
        let other = Principal {
            guild_id: "456".into(),
            actor_id: "service:retention".into(),
        };
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let sha = crate::sha256(b"fixture");
        std::fs::write(store.blob(&sha).unwrap(), b"fixture").unwrap();
        ref_fixture(&store, &p.guild_id, first, &sha);
        ref_fixture(&store, &other.guild_id, second, &sha);
        let gate = Fenced {
            permit: AtomicBool::new(false),
            effects: AtomicUsize::new(0),
        };
        assert!(matches!(
            store.collect(&p, first, now(), &gate),
            Err(Error::Forbidden)
        ));
        assert_eq!(store.refcount(&sha).unwrap(), 2);
        assert!(store.deletion_receipts(&p.guild_id).unwrap().is_empty());
        gate.permit.store(true, Ordering::SeqCst);
        assert!(store.collect(&p, first, now(), &gate).unwrap());
        let r = store.deletion_receipts(&p.guild_id).unwrap().pop().unwrap();
        assert!(!r.physical_removed);
        assert!(store.blob(&sha).unwrap().exists());
        assert!(!store.collect(&p, first, now(), &gate).unwrap());
        store.acknowledge_deletion(&r).unwrap();
        assert!(store.collect(&other, second, now(), &gate).unwrap());
        let r = store
            .deletion_receipts(&other.guild_id)
            .unwrap()
            .pop()
            .unwrap();
        assert!(r.physical_removed);
        assert!(!store.blob(&sha).unwrap().exists());
        assert_eq!(gate.effects.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn other_pending_ref_pins_shared_blob_until_its_own_authorization() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1024, 4096).unwrap();
        let p = Principal {
            guild_id: "123".into(),
            actor_id: "service:retention".into(),
        };
        let other = Principal {
            guild_id: "456".into(),
            actor_id: "service:retention".into(),
        };
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let sha = crate::sha256(b"fixture");
        std::fs::write(store.blob(&sha).unwrap(), b"fixture").unwrap();
        {
            let _lock = store.lock().unwrap();
            let mut state = store.state().unwrap();
            state.pending_deletions.insert(
                second,
                PendingDeletion {
                    guild: other.guild_id.clone(),
                    checksum: sha.clone(),
                },
            );
            store.save(&state).unwrap();
        }
        ref_fixture(&store, &p.guild_id, first, &sha);
        let gate = Fenced {
            permit: AtomicBool::new(true),
            effects: AtomicUsize::new(0),
        };
        assert!(store.collect(&p, first, now(), &gate).unwrap());
        assert!(store.blob(&sha).unwrap().exists());
        assert!(!store.deletion_receipts(&p.guild_id).unwrap()[0].physical_removed);
        gate.permit.store(false, Ordering::SeqCst);
        assert_eq!(store.retry_deletions(&other, &gate).unwrap(), 0);
        assert!(store.blob(&sha).unwrap().exists());
        gate.permit.store(true, Ordering::SeqCst);
        assert_eq!(store.retry_deletions(&other, &gate).unwrap(), 1);
        assert!(!store.blob(&sha).unwrap().exists());
        assert!(store.deletion_receipts(&other.guild_id).unwrap()[0].physical_removed);
    }
    #[test]
    fn delta_media_restore_fence_preserves_local_recovery_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1024, 4096).unwrap();
        let sha = crate::sha256(b"unreferenced fixture");
        let blob = store.blob(&sha).unwrap();
        std::fs::write(&blob, b"unreferenced fixture").unwrap();
        let chunk = store.root.join("chunks").join(Uuid::new_v4().to_string());
        std::fs::write(&chunk, b"uncommitted fixture").unwrap();
        // An unavailable or blocked canonical authority must not run even
        // orphan reconciliation. Reopen the same store after denial.
        assert!(matches!(
            store.reconcile_fenced(now(), 60, |_, _| Err(Error::Forbidden)),
            Err(Error::Forbidden)
        ));
        assert!(blob.exists() && chunk.exists());
        drop(store);
        let store = Store::new(dir.path(), 1024, 4096).unwrap();
        assert!(blob.exists() && chunk.exists());
        let report = store
            .reconcile_fenced(now(), 60, |candidates, effect| {
                assert_eq!(candidates.digests, vec![sha.clone()]);
                effect()
            })
            .unwrap();
        assert_eq!((report.orphan_blobs, report.orphan_chunks), (1, 1));
        assert!(!blob.exists() && !chunk.exists());
    }
    /// Actual private PostgreSQL roles and the production PgAuthority path.
    /// The owner writes only synthetic fixtures, never a production restore
    /// approval. The existing admitted media-db-runtime driver owns the DB.
    #[tokio::test]
    #[ignore = "requires isolated QA media DB and private socket"]
    async fn delta_media_pg_housekeeping_restore_and_hold_fence() {
        use crate::pg::{Member, Members, PgAuthority};
        use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
        struct NoMembers;
        #[async_trait::async_trait]
        impl Members for NoMembers {
            async fn fresh(&self, _: &str, _: &str) -> Result<Member> {
                Err(Error::Forbidden)
            }
        }
        async fn sweep(authority: &PgAuthority, store: &Store) -> Result<Recovery> {
            let (authority, store) = (authority.clone(), store.clone());
            tokio::task::spawn_blocking(move || authority.reconcile_local(&store, now(), 60))
                .await
                .unwrap()
        }
        assert_eq!(std::env::var("CCS_QA_ISOLATED").as_deref(), Ok("1"));
        let socket = std::env::var("CCS_QA_RESTORE_SOCKET").expect("isolated socket");
        assert!(socket.starts_with("/tmp/ccs-pg-"));
        let opts = PgConnectOptions::new()
            .socket(&socket)
            .port(5432)
            .database("central_fixture");
        let owner = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(opts.clone().username("postgres"))
            .await
            .unwrap();
        let runtime = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(opts.username("deadlock"))
            .await
            .unwrap();
        let isolated: bool = sqlx::query_scalar("SELECT current_user='postgres' AND current_database()='central_fixture' AND inet_server_addr() IS NULL AND current_setting('listen_addresses')=''")
            .fetch_one(&owner).await.unwrap();
        assert!(isolated);
        let unbound_genesis: bool = sqlx::query_scalar("SELECT blocked AND required_through=0 AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_restore_requirements) FROM community_clips.privacy_restore_fence WHERE singleton")
            .fetch_one(&owner).await.unwrap();
        assert!(
            unbound_genesis,
            "physical fixture must precede any bound restore; no restore release"
        );
        let protected: bool = sqlx::query_scalar("SELECT current_user='deadlock' AND session_user=current_user AND NOT has_table_privilege(current_user,'community_clips.privacy_restore_fence','SELECT,UPDATE') AND NOT EXISTS(SELECT 1 FROM pg_roles WHERE rolname=current_user AND rolsuper)")
            .fetch_one(&runtime).await.unwrap();
        assert!(protected);
        let guild = "99051";
        sqlx::query(
            "INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES($1,'99052')",
        )
        .bind(guild)
        .execute(&owner)
        .await
        .unwrap();
        let authority = PgAuthority::new(
            runtime,
            tokio::runtime::Handle::current(),
            Arc::new(NoMembers),
            guild.into(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1024, 4096).unwrap();
        let digest = crate::sha256(b"isolated authoritative original");
        let blob = store.blob(&digest).unwrap();
        let chunk = store.part(Uuid::new_v4());
        std::fs::write(&blob, b"isolated authoritative original").unwrap();
        std::fs::write(&chunk, b"abandoned chunk").unwrap();
        assert!(matches!(
            sweep(&authority, &store).await,
            Err(Error::Forbidden)
        ));
        assert!(blob.exists() && chunk.exists());
        // Direct owner update holds RowExclusive on the protected fence.
        // The normal media path must refuse instead of racing a stale read.
        let mut tx = owner.begin().await.unwrap();
        sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_through=required_through,verified_at=clock_timestamp() WHERE singleton")
            .execute(&mut *tx).await.unwrap();
        assert!(sweep(&authority, &store).await.is_err());
        assert!(blob.exists() && chunk.exists());
        tx.commit().await.unwrap();
        let asset = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,created_at,title,checksum,blob_ref) VALUES($1,'upload',$2,clock_timestamp(),'synthetic original',$3,$2)")
            .bind(guild).bind(&asset).bind(&digest).execute(&owner).await.unwrap();
        assert!(matches!(
            sweep(&authority, &store).await,
            Err(Error::Forbidden)
        ));
        assert!(blob.exists() && chunk.exists());
        sqlx::query("DELETE FROM community_clips.sources WHERE guild_id=$1 AND source_id=$2")
            .bind(guild)
            .bind(&asset)
            .execute(&owner)
            .await
            .unwrap();
        let mut tx = owner.begin().await.unwrap();
        sqlx::query("INSERT INTO community_clips.retention_holds(guild_id,object_kind,object_ref,revision,reason_code,approved_at,review_at,expires_at) VALUES($1,'original',$2,1,'legal_claim',now()-interval '1 day',now()+interval '1 day',now()+interval '2 days')")
            .bind(guild).bind(&asset).execute(&mut *tx).await.unwrap();
        assert!(sweep(&authority, &store).await.is_err());
        assert!(blob.exists() && chunk.exists());
        tx.commit().await.unwrap();
        assert!(matches!(
            sweep(&authority, &store).await,
            Err(Error::Forbidden)
        ));
        sqlx::query("DELETE FROM community_clips.retention_holds WHERE guild_id=$1")
            .bind(guild)
            .execute(&owner)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_clips.erased_subjects(subject_hash) VALUES(community_clips.subject_hash('twitch:99053'))")
            .execute(&owner).await.unwrap();
        sqlx::query("INSERT INTO community_clips.privacy_deliveries(guild_id,consumer,subject_hash,subject_id) VALUES($1,'twitch',community_clips.subject_hash('twitch:99053'),'twitch:99053')")
            .bind(guild).execute(&owner).await.unwrap();
        assert!(matches!(
            sweep(&authority, &store).await,
            Err(Error::Forbidden)
        ));
        assert!(blob.exists() && chunk.exists());
        sqlx::query("DELETE FROM community_clips.privacy_deliveries WHERE guild_id=$1")
            .bind(guild)
            .execute(&owner)
            .await
            .unwrap();
        let reopened = Store::new(dir.path(), 1024, 4096).unwrap();
        let report = sweep(&authority, &reopened).await.unwrap();
        assert_eq!((report.orphan_blobs, report.orphan_chunks), (1, 1));
        assert!(!blob.exists() && !chunk.exists());
        let report = sweep(&authority, &reopened).await.unwrap();
        assert_eq!((report.orphan_blobs, report.orphan_chunks), (0, 0));
        sqlx::query(
            "UPDATE community_clips.privacy_restore_fence SET blocked=true WHERE singleton",
        )
        .execute(&owner)
        .await
        .unwrap();
        std::fs::write(&blob, b"isolated authoritative original").unwrap();
        assert!(matches!(
            sweep(&authority, &reopened).await,
            Err(Error::Forbidden)
        ));
        assert!(blob.exists());
    }
    #[test]
    fn pending_unlink_survives_reconcile_and_denied_retry() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1024, 4096).unwrap();
        let p = Principal {
            guild_id: "123".into(),
            actor_id: "service:retention".into(),
        };
        let id = Uuid::new_v4();
        let sha = crate::sha256(b"fixture");
        std::fs::write(store.blob(&sha).unwrap(), b"fixture").unwrap();
        {
            let _lock = store.lock().unwrap();
            let mut state = store.state().unwrap();
            state.pending_deletions.insert(
                id,
                PendingDeletion {
                    guild: p.guild_id.clone(),
                    checksum: sha.clone(),
                },
            );
            store.save(&state).unwrap();
        }
        assert_eq!(store.reconcile(now(), 60).unwrap().orphan_blobs, 0);
        let gate = Fenced {
            permit: AtomicBool::new(false),
            effects: AtomicUsize::new(0),
        };
        assert_eq!(store.retry_deletions(&p, &gate).unwrap(), 0);
        assert!(store.blob(&sha).unwrap().exists());
        gate.permit.store(true, Ordering::SeqCst);
        assert_eq!(store.retry_deletions(&p, &gate).unwrap(), 1);
        assert_eq!(store.retry_deletions(&p, &gate).unwrap(), 0);
        assert!(!store.blob(&sha).unwrap().exists());
        assert!(store.deletion_receipts(&p.guild_id).unwrap()[0].physical_removed);
    }
}
