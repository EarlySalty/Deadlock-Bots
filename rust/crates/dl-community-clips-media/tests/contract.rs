use dl_community_clips_media as e;
use e::export::{build_zip, Branding, Claim, DownloadKind, ExportSnapshot, Signer};
use e::ingress::{discord_original, pin_addresses, provider_link, public_ip, Fetch};
use e::probe::Sandbox;
use e::store::{now, Access, CreateUpload, Store, RETENTION_SECONDS};
use e::worker::{Central, MediaWorker, NativeAttestation, Source, UploadAttestation};
use e::{sha256, Action, Check, Error, Gate, Kind, Principal, Result};
use serde_json::json;
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
};
use uuid::Uuid;

struct Fixture {
    _dir: tempfile::TempDir,
    landscape: PathBuf,
    portrait: PathBuf,
    low: PathBuf,
    thumbnail: PathBuf,
}
fn fixtures() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        fn video(root: &Path, name: &str, size: &str) -> PathBuf {
            let p = root.join(name);
            assert!(Command::new("/usr/bin/ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color=size={size}:rate=10:color=blue"),
                    "-t",
                    "0.3",
                    "-c:v",
                    "libx264",
                    "-threads",
                    "1",
                    "-pix_fmt",
                    "yuv420p",
                    "-y"
                ])
                .arg(&p)
                .status()
                .unwrap()
                .success());
            p
        }
        let landscape = video(dir.path(), "landscape.mp4", "1280x720");
        let portrait = video(dir.path(), "portrait.mp4", "720x1280");
        let low = video(dir.path(), "low.mp4", "854x480");
        let thumbnail = dir.path().join("thumbnail.png");
        assert!(Command::new("/usr/bin/ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=1280x720:color=red",
                "-frames:v",
                "1",
                "-threads",
                "1",
                "-y"
            ])
            .arg(&thumbnail)
            .status()
            .unwrap()
            .success());
        Fixture {
            _dir: dir,
            landscape,
            portrait,
            low,
            thumbnail,
        }
    })
}
fn sandbox() -> Sandbox {
    Sandbox {
        timeout_seconds: 30,
    }
}
fn principal(guild: &str) -> Principal {
    Principal {
        guild_id: guild.into(),
        actor_id: "discord:123".into(),
    }
}
struct Authority {
    open: AtomicBool,
    retention: AtomicBool,
}
impl Authority {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: AtomicBool::new(true),
            retention: AtomicBool::new(true),
        })
    }
}
impl Gate for Authority {
    fn allowed(&self, c: &Check<'_>) -> Result<()> {
        if !self.open.load(Ordering::SeqCst)
            || !matches!(c.principal.guild_id.as_str(), "100" | "200")
            || (c.action == Action::Retention && !self.retention.load(Ordering::SeqCst))
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}
fn request(project: Uuid, bytes: &[u8], kind: Kind) -> CreateUpload {
    CreateUpload {
        project_id: project,
        project_revision: 3,
        kind,
        filename: "clip.mp4".into(),
        size_bytes: bytes.len() as u64,
        sha256: Some(sha256(bytes)),
        operation_key: Uuid::new_v4(),
    }
}
fn store(dir: &tempfile::TempDir) -> Store {
    Store::new(dir.path(), 10_000_000, 50_000_000)
        .unwrap()
        .with_scanner(std::sync::Arc::new(e::scan::HashCheckedScanner::new(
            std::sync::Arc::new(FixtureScanner),
            std::sync::Arc::new(FixtureHash),
        )))
}
fn upload(
    s: &Store,
    p: &Principal,
    g: &dyn Gate,
    project: Uuid,
    bytes: &[u8],
    kind: Kind,
) -> e::store::Asset {
    let u = s.create(p, request(project, bytes, kind), g).unwrap();
    s.append(p, project, u.upload_id, 0, bytes, g).unwrap();
    s.complete(p, project, u.upload_id, &sandbox(), g).unwrap()
}
fn original(s: &Store, p: &Principal, g: &dyn Gate, bytes: &[u8]) -> e::store::Asset {
    let mut q = s.quarantine().unwrap();
    q.write_all(bytes).unwrap();
    s.finish_import(
        p,
        Uuid::new_v4(),
        &sha256(bytes),
        q.path(),
        &sandbox(),
        None,
        g,
        None,
    )
    .unwrap()
}
#[test]
fn ssrf_rejects_local_and_mixed_dns() {
    for raw in [
        "http://clips.twitch.tv/x",
        "https://clips.twitch.tv.evil.test/x",
        "https://clips.twitch.tv@evil.test/x",
        "https://127.0.0.1/x",
        "https://[::1]/x",
        "https://2130706433/x",
        "https://clips.twitch.tv:444/x",
        "https://clips.twitch.tv/x#fragment",
        "https://clips.twitch.tv\\evil.test/x",
    ] {
        assert!(provider_link(raw).is_err(), "{raw}");
    }
    assert!(provider_link("https://clips.twitch.tv/Example").is_ok());
    for ip in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "198.18.0.1",
        "::1",
        "::ffff:127.0.0.1",
        "fc00::1",
        "fe80::1",
        "2001:db8::1",
        "192.0.2.1",
    ] {
        assert!(!public_ip(ip.parse().unwrap()), "{ip}");
    }
    assert!(public_ip("8.8.8.8".parse().unwrap()));
    assert!(pin_addresses(&[
        "8.8.8.8:443".parse().unwrap(),
        "127.0.0.1:443".parse().unwrap()
    ])
    .is_err());
    assert!(discord_original(
        "https://cdn.discordapp.com/attachments/11/22/a.mp4?ex=ffffffff",
        "22"
    )
    .is_ok());
    assert!(
        discord_original("https://media.discordapp.net/attachments/11/22/a.mp4", "22").is_err()
    );
    assert!(discord_original("https://cdn.discordapp.com/attachments/11/23/a.mp4", "22").is_err());
}
#[test]
fn native_720_portrait_landscape_and_thumbnail() {
    let f = fixtures();
    let n = sandbox().verify(&f.landscape, Kind::Original).unwrap();
    assert_eq!((n.width, n.height), (1280, 720));
    let n = sandbox().verify(&f.portrait, Kind::Original).unwrap();
    assert_eq!((n.width, n.height), (720, 1280));
    assert!(sandbox().verify(&f.low, Kind::Original).is_err());
    assert_eq!(
        sandbox()
            .verify(&f.thumbnail, Kind::Thumbnail)
            .unwrap()
            .mime,
        "image/png"
    );
}
#[test]
fn mime_spoof_and_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("evil.mp4");
    fs::write(&path, b"<html>not a video</html>").unwrap();
    assert!(sandbox().verify(&path, Kind::Original).is_err());
    let mut bytes = fs::read(&fixtures().landscape).unwrap();
    bytes.truncate(bytes.len() / 2);
    fs::write(&path, bytes).unwrap();
    assert!(sandbox().verify(&path, Kind::Original).is_err());
    assert!(sandbox()
        .verify(&fixtures().thumbnail, Kind::Original)
        .is_err());
}
#[test]
fn path_traversal_reject() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let p = principal("100");
    let g = Authority::new();
    let bytes = b"fake";
    for name in ["../../outside", "/etc/passwd", "..", "a\\b", "a:b", "x\n"] {
        let mut r = request(Uuid::new_v4(), bytes, Kind::FinalVideo);
        r.filename = name.into();
        assert!(s.create(&p, r, g.as_ref()).is_err());
    }
}
#[test]
fn resume_checksum_and_durable_idempotency() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let g = Authority::new();
    let p = principal("100");
    let pr = Uuid::new_v4();
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let req = request(pr, &bytes, Kind::FinalVideo);
    let u = s.create(&p, req.clone(), g.as_ref()).unwrap();
    let half = bytes.len() / 2;
    s.append(&p, pr, u.upload_id, 0, &bytes[..half], g.as_ref())
        .unwrap();
    // Simulate fsync of uncommitted tail before process death.
    let part = dir.path().join("chunks").join(u.upload_id.to_string());
    std::fs::OpenOptions::new()
        .append(true)
        .open(part)
        .unwrap()
        .write_all(b"uncommitted")
        .unwrap();
    drop(s);
    let s = store(&dir);
    assert_eq!(
        s.create(&p, req, g.as_ref()).unwrap().upload_id,
        u.upload_id
    );
    assert_eq!(
        s.offset(&p, pr, u.upload_id, g.as_ref()).unwrap().offset,
        half as u64
    );
    assert!(matches!(
        s.append(&p, pr, u.upload_id, 0, &bytes[..half], g.as_ref()),
        Err(Error::Conflict)
    ));
    assert!(s
        .offset(&principal("200"), pr, u.upload_id, g.as_ref())
        .is_err());
    s.append(&p, pr, u.upload_id, half as u64, &bytes[half..], g.as_ref())
        .unwrap();
    let a = s
        .complete(&p, pr, u.upload_id, &sandbox(), g.as_ref())
        .unwrap();
    assert_eq!(a.checksum, sha256(&bytes));
    assert_eq!(
        s.complete(&p, pr, u.upload_id, &sandbox(), g.as_ref())
            .unwrap()
            .asset_ref,
        a.asset_ref
    );
    let mut bad = request(pr, &bytes, Kind::FinalVideo);
    bad.sha256 = Some("0".repeat(64));
    let u = s.create(&p, bad, g.as_ref()).unwrap();
    s.append(&p, pr, u.upload_id, 0, &bytes, g.as_ref())
        .unwrap();
    assert!(matches!(
        s.complete(&p, pr, u.upload_id, &sandbox(), g.as_ref()),
        Err(Error::Invalid)
    ));
}
#[test]
fn export_order_hash_csv_and_revoke() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let p = principal("100");
    let g = Authority::new();
    let a = original(
        &s,
        &p,
        g.as_ref(),
        &fs::read(&fixtures().landscape).unwrap(),
    );
    let b = original(&s, &p, g.as_ref(), &fs::read(&fixtures().portrait).unwrap());
    let item = |a: &e::store::Asset, position, name| json!({"item_id":Uuid::new_v4(),"clip_id":Uuid::new_v4(),"position":position,"note":"../../not-a-path","grant_id":Uuid::new_v4(),"grant_revision":1,"license_version":"ddc-v1","credit":{"name":name,"platform":"twitch","profile_url":null},"asset_ref":a.asset_ref,"checksum":a.checksum});
    let manifest = json!({"guild_id":"100","project_id":Uuid::new_v4(),"revision":3,"items":[item(&a,1,"=HYPERLINK(x)"),item(&b,2,"Creator")]});
    let raw = manifest.to_string();
    let snapshot = ExportSnapshot {
        export_id: Uuid::new_v4(),
        manifest_hash: sha256(raw.as_bytes()),
        canonical_json: raw.clone(),
        expires_at: now() + 100,
    };
    let mut out = build_zip(
        &s,
        g.clone(),
        &p,
        &snapshot,
        &Branding::default(),
        10_000_000,
    )
    .unwrap();
    let mut bytes = Vec::new();
    out.read_to_end(&mut bytes).unwrap();
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    z.by_name("manifest.json")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, raw);
    text.clear();
    z.by_name("credits.csv")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert!(text.contains("'=HYPERLINK"));
    for (name, asset) in [("clips/001.mp4", &a), ("clips/002.mp4", &b)] {
        let mut buf = Vec::new();
        z.by_name(name).unwrap().read_to_end(&mut buf).unwrap();
        assert_eq!(sha256(&buf), asset.checksum);
    }
    assert!(z.by_name("checkliste.txt").is_ok());
    assert!(build_zip(
        &s,
        g.clone(),
        &principal("200"),
        &snapshot,
        &Branding::default(),
        10_000_000
    )
    .is_err());
    let mut r = build_zip(
        &s,
        g.clone(),
        &p,
        &snapshot,
        &Branding::default(),
        10_000_000,
    )
    .unwrap();
    g.open.store(false, Ordering::SeqCst);
    assert!(r.read(&mut [0; 32]).is_err());
    assert!(build_zip(
        &s,
        g.clone(),
        &p,
        &snapshot,
        &Branding::default(),
        10_000_000
    )
    .is_err());
}
#[test]
fn signed_download_is_tenant_actor_and_revocation_bound() {
    let g = Authority::new();
    let p = principal("100");
    let signer = Signer::new(vec![7; 32]).unwrap();
    let c = Claim {
        principal: p.clone(),
        kind: DownloadKind::Preview,
        resource: Uuid::new_v4(),
        asset: Some(Uuid::new_v4()),
        revision: Some(1),
        expires: now() + 100,
    };
    let token = signer.issue(&c, g.as_ref()).unwrap();
    assert!(signer.redeem(&token, &p, g.as_ref()).is_ok());
    assert!(signer
        .redeem(&token, &principal("200"), g.as_ref())
        .is_err());
    assert!(signer
        .redeem(
            &token,
            &Principal {
                guild_id: "100".into(),
                actor_id: "discord:456".into()
            },
            g.as_ref()
        )
        .is_err());
    assert!(signer
        .redeem(&(token.clone() + "0"), &p, g.as_ref())
        .is_err());
    let mut expired = c.clone();
    expired.expires = now();
    assert!(signer.issue(&expired, g.as_ref()).is_err());
    g.open.store(false, Ordering::SeqCst);
    assert!(signer.redeem(&token, &p, g.as_ref()).is_err());
}
#[test]
fn retention_14d_shared_blob_and_lease() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let p = principal("100");
    let q = principal("200");
    let g = Authority::new();
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let a = original(&s, &p, g.as_ref(), &bytes);
    let b = original(&s, &q, g.as_ref(), &bytes);
    assert_ne!(a.asset_ref, b.asset_ref);
    assert_eq!(a.checksum, b.checksum);
    assert_eq!(s.refcount(&a.checksum).unwrap(), 2);
    let public_at = now() - RETENTION_SECONDS;
    assert_eq!(
        s.schedule_public_retention(&p, a.asset_ref, public_at, g.as_ref())
            .unwrap(),
        public_at + RETENTION_SECONDS
    );
    assert!(!s
        .collect(
            &p,
            a.asset_ref,
            public_at + RETENTION_SECONDS - 1,
            g.as_ref()
        )
        .unwrap());
    let r = s
        .open(
            g.clone(),
            Access {
                principal: p.clone(),
                action: Action::Preview,
                resource: Uuid::new_v4(),
                revision: None,
                asset: a.asset_ref,
                lease: None,
            },
            now() + 100,
        )
        .unwrap();
    assert!(!s.collect(&p, a.asset_ref, now(), g.as_ref()).unwrap());
    drop(r);
    g.retention.store(false, Ordering::SeqCst);
    assert!(s.collect(&p, a.asset_ref, now(), g.as_ref()).is_err());
    g.retention.store(true, Ordering::SeqCst);
    assert!(s.collect(&p, a.asset_ref, now(), g.as_ref()).unwrap());
    assert_eq!(s.refcount(&a.checksum).unwrap(), 1);
    assert!(dir.path().join("blobs").join(&a.checksum).exists());
    s.schedule_public_retention(&q, b.asset_ref, public_at, g.as_ref())
        .unwrap();
    assert!(s.collect(&q, b.asset_ref, now(), g.as_ref()).unwrap());
    assert!(!dir.path().join("blobs").join(&a.checksum).exists());
}
struct FakeFetch(Vec<u8>);
impl Fetch for FakeFetch {
    fn fetch(
        &self,
        _: &url::Url,
        expected: u64,
        max: u64,
        out: &mut dyn Write,
        g: &dyn Gate,
        c: &Check<'_>,
    ) -> Result<()> {
        g.allowed(c)?;
        if self.0.len() as u64 != expected || expected > max {
            return Err(Error::Invalid);
        }
        out.write_all(&self.0)?;
        Ok(())
    }
}
struct Ledger {
    count: std::sync::Mutex<Vec<serde_json::Value>>,
    fail: AtomicBool,
}
impl Central for Ledger {
    fn sources(&self, _: &str) -> Result<Vec<Source>> {
        Ok(vec![])
    }
    fn native(&self, _: &str, a: &NativeAttestation) -> Result<()> {
        self.count
            .lock()
            .unwrap()
            .push(serde_json::to_value(a).unwrap());
        Ok(())
    }
    fn upload(&self, _: &str, a: &UploadAttestation) -> Result<()> {
        self.count
            .lock()
            .unwrap()
            .push(serde_json::to_value(a).unwrap());
        if self.fail.swap(false, Ordering::SeqCst) {
            Err(Error::Provider)
        } else {
            Ok(())
        }
    }
}
#[test]
fn native_original_requires_reputation_before_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let p = principal("100");
    let g = Authority::new();
    let key = "discord:submission:113";
    let url = "https://cdn.discordapp.com/attachments/11/22/a.mp4?ex=ffffffff";
    let w = MediaWorker {
        store: Store::new(dir.path(), 10_000_000, 50_000_000)
            .unwrap()
            .with_scanner(Arc::new(FixtureScanner)),
        probe: sandbox(),
    };
    // A positive local AV alone must never authorize a manual original.
    assert!(w
        .import_discord(
            &p,
            key,
            "22",
            url,
            bytes.len() as u64,
            &FakeFetch(bytes.clone()),
            g.as_ref()
        )
        .is_err());
    drop(w);
    let w = MediaWorker {
        store: store(&dir),
        probe: sandbox(),
    };
    let a = w
        .import_discord(
            &p,
            key,
            "22",
            url,
            bytes.len() as u64,
            &FakeFetch(bytes),
            g.as_ref(),
        )
        .unwrap();
    let operation = MediaWorker::discord_operation(key).unwrap();
    assert_eq!(
        w.store.web_scan_proof(&p, operation, a.asset_ref).unwrap(),
        e::scan::ScanPolicy::ReputationRequired
    );
    assert!(w
        .store
        .web_scan_proof(&principal("999"), operation, a.asset_ref)
        .is_err());
}

#[test]
fn c_receipt_and_a_attestation_retry() {
    let dir = tempfile::tempdir().unwrap();
    let w = MediaWorker {
        store: store(&dir),
        probe: sandbox(),
    };
    let p = principal("100");
    let g = Authority::new();
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let f = FakeFetch(bytes.clone());
    let key = "discord:submission:111";
    let a = w
        .import_discord(
            &p,
            key,
            "22",
            "https://cdn.discordapp.com/attachments/11/22/a.mp4?ex=ffffffff",
            bytes.len() as u64,
            &f,
            g.as_ref(),
        )
        .unwrap();
    let b = w
        .import_discord(
            &p,
            key,
            "22",
            "https://cdn.discordapp.com/attachments/11/22/a.mp4?ex=1",
            bytes.len() as u64,
            &FakeFetch(vec![]),
            g.as_ref(),
        )
        .unwrap();
    assert_eq!(a.asset_ref, b.asset_ref);
    let pr = Uuid::new_v4();
    let u = w
        .store
        .create(&p, request(pr, &bytes, Kind::FinalVideo), g.as_ref())
        .unwrap();
    w.store
        .append(&p, pr, u.upload_id, 0, &bytes, g.as_ref())
        .unwrap();
    let l = Ledger {
        count: std::sync::Mutex::new(vec![]),
        fail: AtomicBool::new(true),
    };
    assert!(w
        .complete_upload(&p, pr, 3, u.upload_id, Kind::FinalVideo, g.as_ref(), &l)
        .is_err());
    assert!(w
        .complete_upload(&p, pr, 3, u.upload_id, Kind::FinalVideo, g.as_ref(), &l)
        .is_ok());
    let v = l.count.lock().unwrap();
    assert_eq!(v[0], v[1]);
    assert_eq!(v[0]["size_bytes"], bytes.len().to_string());
    assert_eq!(v[0]["kind"], "final_video");
    assert!(w
        .complete_upload(&p, pr, 4, u.upload_id, Kind::FinalVideo, g.as_ref(), &l)
        .is_err());
}
#[test]
fn upload_gate_closes_midstream() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let g = Authority::new();
    let p = principal("100");
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let pr = Uuid::new_v4();
    let a = upload(&s, &p, g.as_ref(), pr, &bytes, Kind::FinalVideo);
    let mut reader = s
        .open(
            g.clone(),
            Access {
                principal: p,
                action: Action::PublishRead,
                resource: Uuid::new_v4(),
                revision: Some(3),
                asset: a.asset_ref,
                lease: Some("fixture-lease".into()),
            },
            now() + 100,
        )
        .unwrap();
    let mut b = [0; 16];
    reader.read_exact(&mut b).unwrap();
    g.open.store(false, Ordering::SeqCst);
    assert!(reader.read(&mut b).is_err());
}

struct ApiFixture {
    gate: Arc<Authority>,
    project: Uuid,
    clip: Uuid,
    asset: Uuid,
}
impl Gate for ApiFixture {
    fn allowed(&self, c: &Check<'_>) -> Result<()> {
        self.gate.allowed(c)?;
        if c.principal.guild_id != "100" {
            return Err(Error::Forbidden);
        }
        match c.action {
            Action::Upload if c.resource == self.project && c.revision == Some(3) => Ok(()),
            Action::Preview
                if c.resource == self.clip
                    && c.revision == Some(1)
                    && c.asset == Some(self.asset) =>
            {
                Ok(())
            }
            _ => Err(Error::Forbidden),
        }
    }
}
impl e::api::Authority for ApiFixture {
    fn project_revision(&self, p: &Principal, project: Uuid) -> Result<u64> {
        self.allowed(&Check {
            principal: p,
            action: Action::Upload,
            resource: project,
            revision: Some(3),
            asset: None,
            lease: None,
        })?;
        Ok(3)
    }
    fn preview(&self, p: &Principal, clip: Uuid) -> Result<(Uuid, u64)> {
        self.allowed(&Check {
            principal: p,
            action: Action::Preview,
            resource: clip,
            revision: Some(1),
            asset: Some(self.asset),
            lease: None,
        })?;
        Ok((self.asset, 1))
    }
    fn export_snapshot(&self, _: &Principal, _: Uuid) -> Result<ExportSnapshot> {
        Err(Error::NotFound)
    }
    fn branding(&self, _: &Principal) -> Result<Branding> {
        Ok(Branding::default())
    }
}
#[tokio::test]
async fn d_http_resume_range_and_acl() {
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        Extension,
    };
    use tower::ServiceExt;
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let p = principal("100");
    let g = Authority::new();
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let original = original(&s, &p, g.as_ref(), &bytes);
    let fixture = Arc::new(ApiFixture {
        gate: g.clone(),
        project: Uuid::new_v4(),
        clip: Uuid::new_v4(),
        asset: original.asset_ref,
    });
    let l = Arc::new(Ledger {
        count: std::sync::Mutex::new(vec![]),
        fail: AtomicBool::new(false),
    });
    let a = e::api::MediaApi {
        worker: Arc::new(MediaWorker {
            store: s,
            probe: sandbox(),
        }),
        gate: fixture.clone(),
        authority: fixture.clone(),
        central: l.clone(),
        signer: Arc::new(Signer::new(vec![1; 32]).unwrap()),
        max_zip_bytes: 10_000_000,
    }
    .router()
    .layer(Extension(e::api::VerifiedMedia(p)));
    let base = format!(
        "/api/community-clips/v1/guilds/100/projects/{}/uploads",
        fixture.project
    );
    let k = Uuid::new_v4().to_string();
    let r=a.clone().oneshot(Request::post(&base).header("content-type","application/json").header("idempotency-key",&k)
      .body(Body::from(json!({"kind":"final_video","filename":"final.mp4","size_bytes":bytes.len().to_string(),"sha256":sha256(&bytes)}).to_string())).unwrap()).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let data: serde_json::Value =
        serde_json::from_slice(&to_bytes(r.into_body(), 65536).await.unwrap()).unwrap();
    let path = format!("{base}/{}", data["data"]["upload_id"].as_str().unwrap());
    let half = bytes.len() / 2;
    for (off, part) in [(0, &bytes[..half]), (half, &bytes[half..])] {
        let r = a
            .clone()
            .oneshot(
                Request::patch(&path)
                    .header("content-type", "application/offset+octet-stream")
                    .header("upload-offset", off.to_string())
                    .header("idempotency-key", Uuid::new_v4().to_string())
                    .body(Body::from(part.to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let r = a
            .clone()
            .oneshot(Request::head(&path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            r.headers()["upload-offset"].to_str().unwrap(),
            (off + part.len()).to_string()
        );
    }
    let r = a
        .clone()
        .oneshot(
            Request::post(format!("{path}/complete"))
                .header("idempotency-key", Uuid::new_v4().to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(l.count.lock().unwrap().len(), 1);
    let pv = format!(
        "/api/community-clips/v1/guilds/100/clips/{}/preview",
        fixture.clip
    );
    let r = a
        .clone()
        .oneshot(
            Request::get(&pv)
                .header("range", "bytes=0-15")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        &to_bytes(r.into_body(), 32).await.unwrap()[..],
        &bytes[..16]
    );
    let r = a
        .clone()
        .oneshot(
            Request::get(pv.replace("/100/", "/200/"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    g.open.store(false, Ordering::SeqCst);
    let r = a
        .oneshot(Request::get(&pv).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

#[test]
fn recovery_truncates_uncommitted_tail_and_reclaims_abandoned_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir).with_limits(50_000_000, 2).unwrap();
    let g = Authority::new();
    let p = principal("100");
    let pr = Uuid::new_v4();
    let bytes = b"0123456789";
    let req = request(pr, bytes, Kind::FinalVideo);
    let u = s.create(&p, req.clone(), g.as_ref()).unwrap();
    s.append(&p, pr, u.upload_id, 0, &bytes[..3], g.as_ref())
        .unwrap();
    let part = dir.path().join("chunks").join(u.upload_id.to_string());
    std::fs::OpenOptions::new()
        .append(true)
        .open(&part)
        .unwrap()
        .write_all(b"lost-tail")
        .unwrap();
    fs::write(dir.path().join("chunks").join("orphan"), b"orphan").unwrap();
    fs::write(dir.path().join("blobs").join("0".repeat(64)), b"orphan").unwrap();
    let slot = s.slot().unwrap();
    assert!(matches!(s.reconcile(now(), 3600), Err(Error::Busy)));
    drop(slot);
    let report = s.reconcile(now(), 3600).unwrap();
    assert_eq!(report.truncated_tails, 1);
    assert_eq!(report.orphan_chunks, 1);
    assert_eq!(report.orphan_blobs, 1);
    assert_eq!(fs::metadata(part).unwrap().len(), 3);
    // Simulate aged state via persisted private ledger, then restart.
    let state = dir.path().join("state.json");
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    v["uploads"][u.upload_id.to_string()]["created"] = json!(now() - 100);
    fs::write(&state, serde_json::to_vec(&v).unwrap()).unwrap();
    let restarted = store(&dir).with_limits(50_000_000, 2).unwrap();
    assert_eq!(restarted.reconcile(now(), 10).unwrap().expired_uploads, 1);
    assert!(restarted.offset(&p, pr, u.upload_id, g.as_ref()).is_err());
    assert!(matches!(
        restarted.create(&p, req, g.as_ref()),
        Err(Error::Forbidden)
    ));
}
#[test]
fn bounded_slots_and_global_reservations() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::new(dir.path(), 10, 20)
        .unwrap()
        .with_limits(20, 2)
        .unwrap();
    let g = Authority::new();
    let p = principal("100");
    let q = principal("200");
    let bytes = b"0123456789";
    s.create(
        &p,
        request(Uuid::new_v4(), bytes, Kind::FinalVideo),
        g.as_ref(),
    )
    .unwrap();
    s.create(
        &q,
        request(Uuid::new_v4(), bytes, Kind::FinalVideo),
        g.as_ref(),
    )
    .unwrap();
    assert!(matches!(
        s.create(
            &q,
            request(Uuid::new_v4(), bytes, Kind::FinalVideo),
            g.as_ref()
        ),
        Err(Error::Limit)
    ));
    let a = s.slot().unwrap();
    let b = s.slot().unwrap();
    assert!(s.slot().is_err());
    drop(a);
    assert!(s.slot().is_ok());
    drop(b);
}
#[test]
fn shared_native_modal_cdn_paths_and_expiry() {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/ccs-native-modal.json")).unwrap();
    let a = &data["resolved"]["attachments"]["432"];
    let raw = a["url"].as_str().unwrap();
    for url in [
        raw.to_owned(),
        raw.replace("ephemeral-attachments", "attachments"),
    ] {
        let parsed = discord_original(&url, "432").unwrap();
        assert!(e::ingress::discord_fresh(&parsed, 1_800_000_000).is_ok());
        assert!(e::ingress::discord_fresh(&parsed, 0xffffffff).is_err());
    }
    for invalid in [
        raw.replace("cdn.discordapp.com", "cdn.discordapp.com.evil.test"),
        raw.replace("cdn.discordapp.com", "cdn.discordapp.com@evil.test"),
        raw.replace("cdn.discordapp.com", "media.discordapp.net"),
        raw.replace("cdn.discordapp.com", "cdn.discordapp.com:443"),
        raw.replace("/1/432/", "/1/../1/432/"),
        raw.replace("/1/432/", "/1/%2e%2e/1/432/"),
        raw.replace("/1/432/", "/1/433/"),
        raw.replace("original.mp4", "foo%2fbar.mp4"),
        raw.replace("original.mp4", "foo%252fbar.mp4"),
        raw.replace("original.mp4", "foo%00bar.mp4"),
        format!("{raw}&ex=ffffffff"),
        raw.replace("ex=ffffffff", "ex=nothex"),
    ] {
        assert!(discord_original(&invalid, "432").is_err(), "{invalid}");
    }
}

#[test]
fn native_modal_original_persisted_before_expiry_and_reopened() {
    let dir = tempfile::tempdir().unwrap();
    let p = principal("100");
    let g = Authority::new();
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/ccs-native-modal.json")).unwrap();
    let raw = data["resolved"]["attachments"]["432"]["url"]
        .as_str()
        .unwrap();
    let expired = raw.replace("ex=ffffffff", "ex=1");
    for (key, url) in [
        ("discord:submission:111", raw.to_owned()),
        (
            "discord:submission:112",
            raw.replace("ephemeral-attachments", "attachments"),
        ),
    ] {
        let w = MediaWorker {
            store: store(&dir),
            probe: sandbox(),
        };
        assert!(w
            .import_discord(
                &p,
                key,
                "432",
                &expired,
                bytes.len() as u64,
                &FakeFetch(bytes.clone()),
                g.as_ref()
            )
            .is_err());
        let a = w
            .import_discord(
                &p,
                key,
                "432",
                &url,
                bytes.len() as u64,
                &FakeFetch(bytes.clone()),
                g.as_ref(),
            )
            .unwrap();
        drop(w);
        let reopened = MediaWorker {
            store: store(&dir),
            probe: sandbox(),
        };
        let b = reopened
            .import_discord(
                &p,
                key,
                "432",
                &expired,
                bytes.len() as u64,
                &FakeFetch(vec![]),
                g.as_ref(),
            )
            .unwrap();
        assert_eq!(a.asset_ref, b.asset_ref);
        assert!(reopened
            .import_discord(
                &principal("999"),
                key,
                "432",
                &expired,
                bytes.len() as u64,
                &FakeFetch(vec![]),
                g.as_ref()
            )
            .is_err());
    }
}

struct FixtureScanner;
impl e::scan::Scanner for FixtureScanner {
    fn scan(&self, _: &std::path::Path, _: u64) -> e::scan::Verdict {
        e::scan::Verdict::Clean
    }
    fn available(&self) -> bool {
        true
    }
}

struct FixedVerdict(e::scan::Verdict);
impl e::scan::Scanner for FixedVerdict {
    fn scan(&self, _: &Path, _: u64) -> e::scan::Verdict {
        self.0
    }
    fn available(&self) -> bool {
        self.0 != e::scan::Verdict::Unavailable
    }
}
#[test]
fn mandatory_scan_quarantine_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let p = principal("100");
    let g = Authority::new();
    let project = Uuid::new_v4();
    let new = |v| {
        Store::new(dir.path(), 10_000_000, 50_000_000)
            .unwrap()
            .with_scanner(Arc::new(FixedVerdict(v)))
    };
    let s = new(e::scan::Verdict::Unavailable);
    let u = s
        .create(&p, request(project, &bytes, Kind::FinalVideo), g.as_ref())
        .unwrap();
    s.append(&p, project, u.upload_id, 0, &bytes, g.as_ref())
        .unwrap();
    assert!(s
        .complete(&p, project, u.upload_id, &sandbox(), g.as_ref())
        .is_err());
    drop(s);
    let s = new(e::scan::Verdict::Quarantined);
    assert!(s
        .complete(&p, project, u.upload_id, &sandbox(), g.as_ref())
        .is_err());
    drop(s);
    let s = new(e::scan::Verdict::Clean);
    assert!(s
        .complete(&p, project, u.upload_id, &sandbox(), g.as_ref())
        .is_err());
    let h = s.storage_health("100").unwrap();
    assert_eq!(h["quarantined_content_count"].as_u64().unwrap(), 1);
    assert!(
        h["guild_reserved_bytes"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            >= bytes.len() as u64
    );
    let good = fs::read(&fixtures().portrait).unwrap();
    let a = upload(&s, &p, g.as_ref(), project, &good, Kind::FinalVideo);
    assert_eq!(a.checksum, sha256(&good));
}

struct ExportFixture {
    gate: Arc<Authority>,
    id: Uuid,
    raw: String,
}
impl Gate for ExportFixture {
    fn allowed(&self, c: &Check<'_>) -> Result<()> {
        self.gate.allowed(c)?;
        if c.action != Action::Export
            || c.resource != self.id
            || c.principal.guild_id != "100"
            || c.revision != Some(3)
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}
impl e::api::Authority for ExportFixture {
    fn project_revision(&self, _: &Principal, _: Uuid) -> Result<u64> {
        Err(Error::NotFound)
    }
    fn preview(&self, _: &Principal, _: Uuid) -> Result<(Uuid, u64)> {
        Err(Error::NotFound)
    }
    fn export_snapshot(&self, p: &Principal, id: Uuid) -> Result<ExportSnapshot> {
        self.allowed(&Check {
            principal: p,
            action: Action::Export,
            resource: id,
            revision: Some(3),
            asset: None,
            lease: None,
        })?;
        Ok(ExportSnapshot {
            export_id: id,
            manifest_hash: sha256(self.raw.as_bytes()),
            canonical_json: self.raw.clone(),
            expires_at: now() + 300,
        })
    }
    fn branding(&self, _: &Principal) -> Result<Branding> {
        Ok(Branding::default())
    }
}
#[tokio::test]
async fn export_slot_contention_http_busy_and_size_limit() {
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        Extension,
    };
    use tower::ServiceExt;
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let p = principal("100");
    let gate = Authority::new();
    let asset = original(
        &s,
        &p,
        gate.as_ref(),
        &fs::read(&fixtures().landscape).unwrap(),
    );
    let raw=json!({"guild_id":"100","project_id":Uuid::new_v4(),"revision":3,"items":[{"item_id":Uuid::new_v4(),"clip_id":Uuid::new_v4(),"position":1,"note":"soak","grant_id":Uuid::new_v4(),"grant_revision":1,"license_version":"ddc-v1","credit":{"name":"Fixture","platform":"twitch","profile_url":null},"asset_ref":asset.asset_ref,"checksum":asset.checksum}]}).to_string();
    let fixture = Arc::new(ExportFixture {
        gate: gate.clone(),
        id: Uuid::new_v4(),
        raw,
    });
    let router = |max_zip_bytes| {
        e::api::MediaApi {
            worker: Arc::new(MediaWorker {
                store: s.clone(),
                probe: sandbox(),
            }),
            gate: fixture.clone(),
            authority: fixture.clone(),
            central: Arc::new(Ledger {
                count: std::sync::Mutex::new(vec![]),
                fail: AtomicBool::new(false),
            }),
            signer: Arc::new(Signer::new(vec![1; 32]).unwrap()),
            max_zip_bytes,
        }
        .router()
        .layer(Extension(e::api::VerifiedMedia(p.clone())))
    };
    let path = format!(
        "/api/community-clips/v1/guilds/100/exports/{}/download",
        fixture.id
    );
    let req = || Request::get(&path).body(Body::empty()).unwrap();
    let a = router(10_000_000);
    let r = a.clone().oneshot(req()).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let zip = to_bytes(r.into_body(), 10_000_000).await.unwrap();
    assert!(zip.starts_with(b"PK"));
    println!(
        "valid ZIP bytes={}, asset={}, manifest={}",
        zip.len(),
        asset.size_bytes,
        fixture.raw.len()
    );
    let slots = (0..8).map(|_| s.slot().unwrap()).collect::<Vec<_>>();
    let started = std::time::Instant::now();
    let r = a.clone().oneshot(req()).await.unwrap();
    let status = r.status();
    assert_eq!(r.headers()["retry-after"], "1");
    assert_eq!(r.headers()["cache-control"], "no-store");
    let body = to_bytes(r.into_body(), 65536).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(v["code"], "media_busy");
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(2)
            && started.elapsed() < std::time::Duration::from_secs(5)
    );
    println!(
        "all eight slots held: {status} {}",
        String::from_utf8_lossy(&body)
    );
    assert!(matches!(s.reconcile(now(), 3600), Err(Error::Busy)));
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        drop(slots);
    });
    let r = a.clone().oneshot(req()).await.unwrap();
    release.join().unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let zip2 = to_bytes(r.into_body(), 10_000_000).await.unwrap();
    let mut z = zip::ZipArchive::new(Cursor::new(zip2)).unwrap();
    let mut native = Vec::new();
    z.by_name("clips/001.mp4")
        .unwrap()
        .read_to_end(&mut native)
        .unwrap();
    assert_eq!(sha256(&native), asset.checksum);
    let r = router(1).oneshot(req()).await.unwrap();
    assert_eq!(r.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let v: serde_json::Value =
        serde_json::from_slice(&to_bytes(r.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(v["code"], "limit");
    gate.open.store(false, Ordering::SeqCst);
    let r = a.oneshot(req()).await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    println!(
        "temporary contention recovered: 200 exact media hash; true ZIP cap=1: 413; revoke: 403"
    );
}
// Synthetic fixture only: never queries an external reputation service.
struct FixtureHash;
impl e::scan::HashReputation for FixtureHash {
    fn lookup(&self, _: &str) -> e::scan::Reputation {
        e::scan::Reputation::Harmless
    }
}

// In-process synthetic I2 authority. It models the exact upload CAS and
// durable reviewed tuple, without a network, production key or positive
// provider action. The separate SQL fixture exercises the database boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
struct VerifiedTuple {
    intent: e::delta_media_submission::Intent,
    asset: Uuid,
    digest: String,
    bytes: u64,
    dimensions: (u32, u32, Option<u64>),
    provenance: String,
    policy: e::scan::ScanPolicy,
    source_created_at: Option<String>,
}
impl VerifiedTuple {
    fn new(
        intent: &e::delta_media_submission::Intent,
        asset: &e::store::Asset,
        provenance: &str,
        policy: e::scan::ScanPolicy,
        created: Option<&str>,
    ) -> Self {
        Self {
            intent: intent.clone(),
            asset: asset.asset_ref,
            digest: asset.checksum.clone(),
            bytes: asset.size_bytes,
            dimensions: (
                asset.native.width,
                asset.native.height,
                asset.native.duration_ms,
            ),
            provenance: provenance.into(),
            policy,
            source_created_at: created.map(str::to_owned),
        }
    }
}
struct IntentFixture {
    principal: Principal,
    intent: std::sync::Mutex<e::delta_media_submission::Intent>,
    recorded: std::sync::Mutex<Option<VerifiedTuple>>,
    deny: AtomicBool,
    reviewed: AtomicBool,
    fail_bind: AtomicBool,
    lose_record_ack: AtomicBool,
}
impl e::delta_media_submission::SubmissionAuthority for IntentFixture {
    fn intent(
        &self,
        principal: &Principal,
        operation: Uuid,
    ) -> Result<e::delta_media_submission::Intent> {
        let intent = self.intent.lock().unwrap();
        if principal != &self.principal
            || operation != intent.operation
            || self.deny.load(Ordering::SeqCst)
        {
            return Err(Error::Forbidden);
        }
        Ok(intent.clone())
    }
    fn bind_upload(&self, principal: &Principal, operation: Uuid, upload: Uuid) -> Result<()> {
        let mut intent = self.intent.lock().unwrap();
        if principal != &self.principal
            || operation != intent.operation
            || self.deny.load(Ordering::SeqCst)
            || upload.is_nil()
            || intent.upload_id.is_some_and(|old| old != upload)
        {
            return Err(Error::Forbidden);
        }
        if self.fail_bind.swap(false, Ordering::SeqCst) {
            return Err(Error::Storage);
        }
        intent.upload_id = Some(upload);
        Ok(())
    }
    fn record_verified(
        &self,
        principal: &Principal,
        intent: &e::delta_media_submission::Intent,
        asset: &e::store::Asset,
        provenance: &str,
        policy: e::scan::ScanPolicy,
        created: Option<&str>,
    ) -> Result<()> {
        if self.intent(principal, intent.operation)? != *intent || intent.upload_id.is_none() {
            return Err(Error::Forbidden);
        }
        let evidence = VerifiedTuple::new(intent, asset, provenance, policy, created);
        let mut record = self.recorded.lock().unwrap();
        match record.as_ref() {
            Some(old) if old != &evidence => return Err(Error::Conflict),
            Some(_) => {}
            None => *record = Some(evidence),
        }
        if self.lose_record_ack.swap(false, Ordering::SeqCst) {
            return Err(Error::Storage);
        }
        Ok(())
    }
    fn reviewed(
        &self,
        principal: &Principal,
        intent: &e::delta_media_submission::Intent,
        asset: &e::store::Asset,
        provenance: &str,
        policy: e::scan::ScanPolicy,
        created: Option<&str>,
    ) -> Result<bool> {
        if self.intent(principal, intent.operation)? != *intent {
            return Err(Error::Forbidden);
        }
        Ok(self.reviewed.load(Ordering::SeqCst)
            && self.recorded.lock().unwrap().as_ref()
                == Some(&VerifiedTuple::new(
                    intent, asset, provenance, policy, created,
                )))
    }
}
#[test]
fn web_original_upload_binding_survives_lost_bind_and_receipt_ack() {
    use e::delta_media_submission::{Intent, ReceiptSigner, Source as IntentSource, SubmissionApi};
    let dir = tempfile::tempdir().unwrap();
    let p = principal("100");
    let bytes = fs::read(&fixtures().landscape).unwrap();
    let op = Uuid::new_v4();
    let authority = Arc::new(IntentFixture {
        principal: p.clone(),
        intent: std::sync::Mutex::new(Intent {
            operation: op,
            revision: 1,
            expires_at: now() + 600,
            actor_binding: "a".repeat(64),
            actor_key_version: 1,
            rights_binding: "b".repeat(64),
            upload_id: None,
            source: IntentSource::Upload {
                bytes: bytes.len() as u64,
                sha256: sha256(&bytes),
            },
        }),
        recorded: std::sync::Mutex::new(None),
        deny: AtomicBool::new(false),
        reviewed: AtomicBool::new(false),
        fail_bind: AtomicBool::new(true),
        lose_record_ack: AtomicBool::new(true),
    });
    let reopen = || SubmissionApi {
        worker: Arc::new(MediaWorker {
            store: store(&dir),
            probe: sandbox(),
        }),
        authority: authority.clone(),
        providers: Arc::new(e::worker::AuthorizedOriginals::new(vec![]).unwrap()),
        fetch: Arc::new(FakeFetch(vec![])),
        signer: Arc::new(ReceiptSigner::new(1, vec![7; 32]).unwrap()),
    };
    let api = reopen();
    assert!(api.begin_file(&p, op).is_err()); // durable local allocation, no central binding
    assert!(api.file_status(&p, op).is_err());
    assert!(api.append_file(&p, op, 0, &bytes).is_err());
    assert_eq!(fs::read_dir(dir.path().join("chunks")).unwrap().count(), 1);
    let bound = api.begin_file(&p, op).unwrap();
    assert_eq!(
        authority.intent.lock().unwrap().upload_id,
        Some(bound.upload_id)
    );
    assert_eq!(api.begin_file(&p, op).unwrap().upload_id, bound.upload_id);
    assert_eq!(fs::read_dir(dir.path().join("chunks")).unwrap().count(), 1);
    let mut wrong_actor = p.clone();
    wrong_actor.actor_id = "discord:999".into();
    assert!(api.file_status(&wrong_actor, op).is_err());
    assert!(api.begin_file(&principal("200"), op).is_err());
    assert!(api.append_file(&p, Uuid::new_v4(), 0, &bytes).is_err());
    authority.intent.lock().unwrap().upload_id = Some(Uuid::new_v4());
    assert!(api.file_status(&p, op).is_err());
    assert!(api.append_file(&p, op, 0, &bytes).is_err());
    authority.intent.lock().unwrap().upload_id = Some(bound.upload_id);
    let split = bytes.len() / 2;
    assert_eq!(
        api.append_file(&p, op, 0, &bytes[..split]).unwrap().offset,
        split as u64
    );
    authority.deny.store(true, Ordering::SeqCst);
    assert!(api
        .append_file(&p, op, split as u64, &bytes[split..])
        .is_err());
    authority.deny.store(false, Ordering::SeqCst);
    assert_eq!(api.file_status(&p, op).unwrap().offset, split as u64);
    assert_eq!(
        api.append_file(&p, op, split as u64, &bytes[split..])
            .unwrap()
            .offset,
        bytes.len() as u64
    );
    assert!(api.complete_file(&p, op).is_err()); // local success + lost durable ledger response
    let first = authority.recorded.lock().unwrap().clone().unwrap();
    assert_ne!(first.asset, bound.upload_id);
    drop(api);
    let api = reopen();
    let asset = api.complete_file(&p, op).unwrap();
    assert_eq!(asset.asset_ref, first.asset);
    assert_eq!(asset.checksum, sha256(&bytes));
    assert_eq!(api.file_status(&p, op).unwrap().upload_id, bound.upload_id);
    assert!(api.reviewed_receipt(&p, op, asset.asset_ref).is_err());
    authority.reviewed.store(true, Ordering::SeqCst);
    let receipt = api.reviewed_receipt(&p, op, asset.asset_ref).unwrap();
    let verified = api
        .verify_reviewed_receipt(&p, op, asset.asset_ref, &receipt)
        .unwrap();
    assert_eq!(verified.receipt().asset, first.asset);
    assert_eq!(verified.receipt().digest, first.digest);
    authority.intent.lock().unwrap().upload_id = Some(Uuid::new_v4());
    assert!(api
        .verify_reviewed_receipt(&p, op, asset.asset_ref, &receipt)
        .is_err());
    authority.intent.lock().unwrap().upload_id = Some(bound.upload_id);
    authority.deny.store(true, Ordering::SeqCst);
    assert!(api
        .verify_reviewed_receipt(&p, op, asset.asset_ref, &receipt)
        .is_err());
}
