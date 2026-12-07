use crate::store::{now, Access, Store};
use crate::{authorize, sha256, valid_sha, Action, Check, Error, Gate, Principal, Result};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    io::{self, Read, Seek, SeekFrom, Write},
    sync::Arc,
};
use uuid::Uuid;
use zip::{write::FileOptions, ZipWriter};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "CreditRecord")]
pub enum Credit {
    Named {
        name: String,
        platform: String,
        profile_url: Option<String>,
    },
    OptedOut,
}
#[derive(Deserialize)]
struct CreditRecord {
    name: Option<String>,
    platform: Option<String>,
    #[serde(default)]
    profile_url: Option<String>,
    #[serde(default)]
    opt_out: bool,
}
impl TryFrom<CreditRecord> for Credit {
    type Error = &'static str;
    fn try_from(r: CreditRecord) -> std::result::Result<Self, Self::Error> {
        let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
        if r.opt_out {
            if !blank(&r.name) || !blank(&r.platform) || r.profile_url.is_some() {
                return Err("opted-out credit carries a name");
            }
            return Ok(Self::OptedOut);
        }
        Ok(Self::Named {
            name: r.name.ok_or("credit name missing")?,
            platform: r.platform.ok_or("credit platform missing")?,
            profile_url: r.profile_url,
        })
    }
}
const NO_CREDIT: &str = "Keine Namensnennung gewünscht";
fn credit_row(number: usize, credit: &Credit, clip: Uuid) -> String {
    match credit {
        Credit::Named {
            name,
            platform,
            profile_url,
        } => format!(
            "{},{},{},{},{}\r\n",
            number,
            csv(name),
            csv(platform),
            csv(profile_url.as_deref().unwrap_or("")),
            clip
        ),
        Credit::OptedOut => format!("{},{},\"\",\"\",{}\r\n", number, csv(NO_CREDIT), clip),
    }
}
fn description_line(number: usize, credit: &Credit) -> String {
    match credit {
        Credit::Named {
            name,
            platform,
            profile_url,
        } => format!(
            "{:03} – {} ({}) {}\n",
            number,
            name,
            platform,
            profile_url.as_deref().unwrap_or("")
        ),
        Credit::OptedOut => format!("{number:03} – Ohne Namensnennung\n"),
    }
}
#[derive(Clone, Debug, Deserialize)]
pub struct Item {
    pub item_id: Uuid,
    pub clip_id: Uuid,
    pub position: u32,
    pub note: String,
    pub grant_id: Uuid,
    pub grant_revision: u64,
    pub license_version: String,
    pub credit: Credit,
    pub asset_ref: Uuid,
    pub checksum: String,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub guild_id: String,
    pub project_id: Uuid,
    pub revision: u64,
    pub items: Vec<Item>,
}
pub struct ExportSnapshot {
    pub export_id: Uuid,
    pub manifest_hash: String,
    pub canonical_json: String,
    pub expires_at: u64,
}
impl ExportSnapshot {
    pub fn validate(&self, p: &Principal) -> Result<Manifest> {
        if self.export_id.is_nil()
            || self.expires_at <= now()
            || !valid_sha(&self.manifest_hash)
            || sha256(self.canonical_json.as_bytes()) != self.manifest_hash
            || self.canonical_json.len() > 2 * 1024 * 1024
        {
            return Err(Error::Forbidden);
        }
        let m: Manifest = serde_json::from_str(&self.canonical_json).map_err(|_| Error::Invalid)?;
        if m.guild_id != p.guild_id
            || m.project_id.is_nil()
            || m.items.is_empty()
            || m.items.len() > 500
        {
            return Err(Error::Forbidden);
        }
        let mut ids = std::collections::HashSet::new();
        let mut last = 0;
        for i in &m.items {
            if i.position <= last
                || !ids.insert(i.item_id)
                || i.clip_id.is_nil()
                || i.asset_ref.is_nil()
                || i.grant_id.is_nil()
                || !valid_sha(&i.checksum)
                || i.license_version.is_empty()
            {
                return Err(Error::Invalid);
            }
            last = i.position;
        }
        Ok(m)
    }
}
#[derive(Clone, Default)]
pub struct Branding {
    pub community_pitch: String,
    pub invite_url: String,
    pub hashtags: String,
    pub logo_png: Option<Vec<u8>>,
}
fn csv(s: &str) -> String {
    let dangerous =
        s.starts_with(['\t', '\r', '\n']) || s.trim_start().starts_with(['=', '+', '-', '@']);
    let clean = s.replace(['\r', '\n', '\t'], " ");
    format!(
        "\"{}{}\"",
        if dangerous { "'" } else { "" },
        clean.replace('"', "\"\"")
    )
}
fn text_file<W: Write + Seek>(zip: &mut ZipWriter<W>, name: &str, contents: &str) -> Result<()> {
    zip.start_file(
        name,
        FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored),
    )?;
    zip.write_all(contents.as_bytes())?;
    Ok(())
}
fn check<'a>(p: &'a Principal, export_id: Uuid, revision: u64, asset: Option<Uuid>) -> Check<'a> {
    Check {
        principal: p,
        action: Action::Export,
        resource: export_id,
        revision: Some(revision),
        asset,
        lease: None,
    }
}
pub fn build_zip(
    store: &Store,
    gate: Arc<dyn Gate>,
    p: &Principal,
    snapshot: &ExportSnapshot,
    brand: &Branding,
    max_zip_bytes: u64,
) -> Result<ExportReader> {
    let slot = store.slot()?;
    let m = snapshot.validate(p)?;
    authorize(
        gate.as_ref(),
        &check(p, snapshot.export_id, m.revision, None),
    )?;
    if brand.community_pitch.len() > 8192
        || brand.invite_url.len() > 1024
        || brand.hashtags.len() > 1024
        || brand.logo_png.as_ref().is_some_and(|b| {
            b.len() > 2 * 1024 * 1024 || !b.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10])
        })
    {
        return Err(Error::Invalid);
    }
    let temp = store.quarantine()?;
    let mut z = ZipWriter::new(temp.reopen()?);
    text_file(&mut z, "manifest.json", &snapshot.canonical_json)?;
    text_file(
        &mut z,
        "manifest.sha256",
        &format!("{}  manifest.json\n", snapshot.manifest_hash),
    )?;
    let mut credits = String::from("number,creator,platform,profile_url,clip_id\r\n");
    let mut notes = String::new();
    let mut description = format!(
        "[Eigene Einleitung]\n\n{}\n{}\n\nClips:\n",
        brand.community_pitch, brand.invite_url
    );
    let mut total = snapshot.canonical_json.len() as u64;
    for (n, i) in m.items.iter().enumerate() {
        if now() >= snapshot.expires_at {
            return Err(Error::Forbidden);
        }
        let expiry = snapshot.expires_at.min(now() + 300);
        let mut r = store.open(
            gate.clone(),
            Access {
                principal: p.clone(),
                action: Action::Export,
                resource: snapshot.export_id,
                revision: Some(m.revision),
                asset: i.asset_ref,
                lease: None,
            },
            expiry,
        )?;
        if r.metadata.checksum != i.checksum || r.metadata.native.mime.starts_with("image/") {
            return Err(Error::Invalid);
        }
        total = total
            .checked_add(r.metadata.size_bytes)
            .ok_or(Error::Limit)?;
        if total > max_zip_bytes {
            return Err(Error::Limit);
        }
        let filename = format!("clips/{:03}.{}", n + 1, r.metadata.native.extension());
        z.start_file(
            filename,
            FileOptions::<()>::default()
                .compression_method(zip::CompressionMethod::Stored)
                .large_file(true),
        )?;
        io::copy(&mut r, &mut z)?;
        credits.push_str(&credit_row(n + 1, &i.credit, i.clip_id));
        notes.push_str(&format!("{:03}: {}\n", n + 1, i.note));
        description.push_str(&description_line(n + 1, &i.credit));
    }
    description.push_str(&format!(
        "\nWelcher Clip war dein Favorit?\n{}",
        brand.hashtags
    ));
    text_file(&mut z, "credits.csv", &credits)?;
    text_file(&mut z, "schnittnotizen.txt", &notes)?;
    text_file(&mut z, "beschreibungsvorlage.txt", &description)?;
    text_file(
        &mut z,
        "branding/pitch.txt",
        &format!("{}\n{}\n", brand.community_pitch, brand.invite_url),
    )?;
    text_file(&mut z,"checkliste.txt","[ ] Originale / native Auflösung geprüft\n[ ] Musik- und Drittrechte geprüft\n[ ] Credits im Video enthalten\n[ ] Community-Pitch enthalten\n[ ] Inhalt und Reihenfolge bestätigt\n[ ] Rechte vor Upload und Veröffentlichung erneut prüfen\n")?;
    if let Some(logo) = &brand.logo_png {
        z.start_file(
            "branding/logo.png",
            FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored),
        )?;
        z.write_all(logo)?;
    }
    let mut file = z.finish()?;
    if file.metadata()?.len() > max_zip_bytes {
        return Err(Error::Limit);
    }
    file.seek(SeekFrom::Start(0))?;
    authorize(
        gate.as_ref(),
        &check(p, snapshot.export_id, m.revision, None),
    )?;
    if now() >= snapshot.expires_at {
        return Err(Error::Forbidden);
    }
    Ok(ExportReader {
        _slot: slot,
        _temp: temp,
        file,
        gate,
        p: p.clone(),
        export_id: snapshot.export_id,
        revision: m.revision,
        expires: snapshot.expires_at.min(now() + 300),
        checked_at: None,
    })
}
pub struct ExportReader {
    _slot: std::fs::File,
    _temp: tempfile::NamedTempFile,
    file: std::fs::File,
    gate: Arc<dyn Gate>,
    p: Principal,
    export_id: Uuid,
    revision: u64,
    expires: u64,
    checked_at: Option<std::time::Instant>,
}
const EXPORT_RECHECK: std::time::Duration = std::time::Duration::from_secs(5);
impl ExportReader {
    fn ensure_authorized(&mut self) -> io::Result<()> {
        let fresh = self
            .checked_at
            .is_some_and(|at| at.elapsed() < EXPORT_RECHECK);
        if now() < self.expires
            && (fresh
                || authorize(
                    self.gate.as_ref(),
                    &check(&self.p, self.export_id, self.revision, None),
                )
                .is_ok())
        {
            if !fresh {
                self.checked_at = Some(std::time::Instant::now());
            }
            return Ok(());
        }
        self.checked_at = None;
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "export expired or revoked",
        ))
    }
}
impl Read for ExportReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ensure_authorized()?;
        let n = buf.len().min(65536);
        self.file.read(&mut buf[..n])
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadKind {
    Preview,
    Export,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claim {
    pub principal: Principal,
    pub kind: DownloadKind,
    pub resource: Uuid,
    pub asset: Option<Uuid>,
    pub revision: Option<u64>,
    pub expires: u64,
}
pub struct Signer {
    key: Vec<u8>,
}
impl Signer {
    pub fn new(key: Vec<u8>) -> Result<Self> {
        if key.len() < 32 {
            return Err(Error::Invalid);
        }
        Ok(Self { key })
    }
    fn gate(claim: &Claim, gate: &dyn Gate) -> Result<()> {
        if claim.expires <= now()
            || claim.expires > now() + 300
            || (claim.kind == DownloadKind::Preview && claim.asset.is_none())
            || (claim.kind == DownloadKind::Export && claim.asset.is_some())
        {
            return Err(Error::Forbidden);
        }
        authorize(
            gate,
            &Check {
                principal: &claim.principal,
                action: match claim.kind {
                    DownloadKind::Preview => Action::Preview,
                    DownloadKind::Export => Action::Export,
                },
                resource: claim.resource,
                revision: claim.revision,
                asset: claim.asset,
                lease: None,
            },
        )
    }
    pub fn issue(&self, claim: &Claim, gate: &dyn Gate) -> Result<String> {
        Self::gate(claim, gate)?;
        let payload = hex::encode(serde_json::to_vec(claim)?);
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).map_err(|_| Error::Invalid)?;
        mac.update(b"ccs-media-v1.");
        mac.update(payload.as_bytes());
        Ok(format!(
            "{}.{}",
            payload,
            hex::encode(mac.finalize().into_bytes())
        ))
    }
    pub fn redeem(&self, token: &str, p: &Principal, gate: &dyn Gate) -> Result<Claim> {
        if token.len() > 4096 {
            return Err(Error::Forbidden);
        }
        let (payload, sig) = token.split_once('.').ok_or(Error::Forbidden)?;
        let sig = hex::decode(sig).map_err(|_| Error::Forbidden)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).map_err(|_| Error::Invalid)?;
        mac.update(b"ccs-media-v1.");
        mac.update(payload.as_bytes());
        mac.verify_slice(&sig).map_err(|_| Error::Forbidden)?;
        let claim: Claim =
            serde_json::from_slice(&hex::decode(payload).map_err(|_| Error::Forbidden)?)
                .map_err(|_| Error::Forbidden)?;
        if &claim.principal != p {
            return Err(Error::Forbidden);
        }
        Self::gate(&claim, gate)?;
        Ok(claim)
    }
}
#[cfg(test)]
mod credit_tests {
    use super::*;
    #[test]
    fn opted_out_credit_renders_no_name() -> std::result::Result<(), serde_json::Error> {
        let clip = Uuid::nil();
        let out: Credit = serde_json::from_value(serde_json::json!({"opt_out": true}))?;
        assert_eq!(out, Credit::OptedOut);
        assert_eq!(
            credit_row(2, &out, clip),
            format!("2,\"Keine Namensnennung gewünscht\",\"\",\"\",{clip}\r\n")
        );
        assert_eq!(description_line(2, &out), "002 – Ohne Namensnennung\n");
        let named: Credit = serde_json::from_value(
            serde_json::json!({"name": "Nani", "platform": "twitch", "profile_url": null}),
        )?;
        assert!(description_line(1, &named).contains("Nani (twitch)"));
        assert!(serde_json::from_value::<Credit>(
            serde_json::json!({"name": "Nani", "platform": "twitch", "opt_out": true})
        )
        .is_err());
        assert!(serde_json::from_value::<Credit>(serde_json::json!({})).is_err());
        Ok(())
    }
}
