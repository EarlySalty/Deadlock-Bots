use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

const SIGNATURE_MAX_AGE_SECS: u64 = 7 * 86_400;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Quarantined,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ScanPolicy {
    Legacy,
    ReputationRequired,
    VerifiedDirect,
}
pub trait Scanner: Send + Sync {
    fn scan(&self, path: &Path, bytes: u64) -> Verdict;
    fn available(&self) -> bool;
    fn scan_policy(&self, path: &Path, bytes: u64, policy: ScanPolicy) -> Verdict {
        match policy {
            ScanPolicy::Legacy | ScanPolicy::VerifiedDirect => self.scan(path, bytes),
            ScanPolicy::ReputationRequired => Verdict::Unavailable,
        }
    }
}
#[derive(Default)]
pub struct ClamScan {
    failing: AtomicBool,
}
fn clam_signatures_present(dir: &Path) -> bool {
    ["main", "daily"].iter().all(|db| {
        ["cvd", "cld"].iter().any(|ext| {
            std::fs::metadata(dir.join(format!("{db}.{ext}")))
                .is_ok_and(|m| m.is_file() && m.len() > 0)
        })
    })
}
fn cvd_signed_at(header: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(header.split(|b| *b == 0).next()?).ok()?;
    let fields: Vec<&str> = text.split(':').collect();
    if fields.first() != Some(&"ClamAV-VDB") {
        return None;
    }
    fields.get(8)?.trim().parse().ok()
}
fn clam_daily_signed_at(dir: &Path) -> Option<u64> {
    ["cvd", "cld"].iter().find_map(|ext| {
        let mut header = [0u8; 512];
        std::fs::File::open(dir.join(format!("daily.{ext}")))
            .and_then(|mut f| f.read_exact(&mut header))
            .ok()?;
        cvd_signed_at(&header)
    })
}
fn signatures_fresh(signed_at: Option<u64>, now: u64) -> bool {
    signed_at.is_some_and(|t| {
        t <= now.saturating_add(86_400) && now.saturating_sub(t) <= SIGNATURE_MAX_AGE_SECS
    })
}
impl ClamScan {
    fn ready(&self) -> bool {
        let db = Path::new("/var/lib/clamav");
        Path::new("/usr/bin/clamscan").is_file()
            && Path::new("/etc/clamav/certs").is_dir()
            && clam_signatures_present(db)
            && signatures_fresh(clam_daily_signed_at(db), crate::store::now())
    }
}
impl Scanner for ClamScan {
    fn available(&self) -> bool {
        self.ready() && !self.failing.load(Ordering::SeqCst)
    }
    fn scan(&self, path: &Path, bytes: u64) -> Verdict {
        if bytes == 0 || bytes > 2_000_000_000 {
            return Verdict::Unavailable;
        }
        if !self.ready() {
            self.failing.store(true, Ordering::SeqCst);
            return Verdict::Unavailable;
        }
        let result = Command::new("/usr/bin/timeout")
            .args([
                "--kill-after=2s",
                "600s",
                "/usr/bin/prlimit",
                "--as=4294967296",
                "--cpu=600",
                "--nofile=64",
                "--",
                "/usr/bin/bwrap",
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
                "--clearenv",
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib64",
                "/lib64",
                "--ro-bind",
                "/etc/ld.so.cache",
                "/etc/ld.so.cache",
                "--ro-bind",
                "/var/lib/clamav",
                "/database",
                "--ro-bind",
                "/etc/clamav/certs",
                "/certs",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--ro-bind",
            ])
            .arg(path)
            .args([
                "/input",
                "--",
                "/usr/bin/clamscan",
                "--database=/database",
                "--cvdcertsdir=/certs",
                "--no-summary",
                "--infected",
                "--fail-if-cvd-older-than=7",
                "--max-filesize=2000000000",
                "--max-scansize=2000000000",
                "--alert-exceeds-max=yes",
                "/input",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let verdict = match result.ok().and_then(|s| s.code()) {
            Some(0) => Verdict::Clean,
            Some(1) => Verdict::Quarantined,
            _ => Verdict::Unavailable,
        };
        self.failing
            .store(verdict == Verdict::Unavailable, Ordering::SeqCst);
        verdict
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reputation {
    Harmless,
    Detected,
    Unknown,
    Quota,
    Unavailable,
}
pub trait HashReputation: Send + Sync {
    fn lookup(&self, sha256: &str) -> Reputation;
    fn available(&self) -> bool {
        true
    }
}

pub struct UnavailableHash;
impl HashReputation for UnavailableHash {
    fn lookup(&self, _: &str) -> Reputation {
        Reputation::Unavailable
    }
    fn available(&self) -> bool {
        false
    }
}

pub struct VirusTotalHash {
    client: reqwest::blocking::Client,
    base: url::Url,
    api_key: String,
    max_age_secs: u64,
    failing: AtomicBool,
}
impl VirusTotalHash {
    pub fn new(api_key: String, max_age_secs: u64) -> crate::Result<Self> {
        Self::at(
            url::Url::parse("https://www.virustotal.com/api/v3/files/")
                .map_err(|_| crate::Error::Invalid)?,
            api_key,
            max_age_secs,
        )
    }

    fn at(base: url::Url, api_key: String, max_age_secs: u64) -> crate::Result<Self> {
        if api_key.is_empty()
            || reqwest::header::HeaderValue::from_str(&api_key).is_err()
            || max_age_secs == 0
        {
            return Err(crate::Error::Invalid);
        }
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(crate::limits::ms(crate::limits::current().scan_connect_ms))
            .timeout(crate::limits::ms(crate::limits::current().scan_request_ms))
            .build()
            .map_err(|_| crate::Error::Provider)?;
        Ok(Self {
            client,
            base,
            api_key,
            max_age_secs,
            failing: AtomicBool::new(false),
        })
    }
}
impl HashReputation for VirusTotalHash {
    fn available(&self) -> bool {
        !self.failing.load(Ordering::SeqCst)
    }
    fn lookup(&self, sha256: &str) -> Reputation {
        let r = self.query(sha256);
        self.failing.store(
            matches!(r, Reputation::Quota | Reputation::Unavailable),
            Ordering::SeqCst,
        );
        r
    }
}
impl VirusTotalHash {
    fn query(&self, sha256: &str) -> Reputation {
        if !crate::valid_sha(sha256) {
            return Reputation::Unavailable;
        }
        let Ok(url) = self.base.join(sha256) else {
            return Reputation::Unavailable;
        };
        let Ok(response) = self
            .client
            .get(url)
            .header("x-apikey", &self.api_key)
            .header("Accept", "application/json")
            .send()
        else {
            return Reputation::Unavailable;
        };
        match response.status().as_u16() {
            404 => return Reputation::Unknown,
            429 => return Reputation::Quota,
            200 => {}
            _ => return Reputation::Unavailable,
        }
        const CAP: u64 = 1024 * 1024;
        let mut body = Vec::new();
        if response.take(CAP + 1).read_to_end(&mut body).is_err() || body.len() as u64 > CAP {
            return Reputation::Unavailable;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return Reputation::Unavailable;
        };
        reputation_report(&value, sha256, crate::store::now(), self.max_age_secs)
    }
}

fn reputation_report(value: &serde_json::Value, sha: &str, now: u64, max_age: u64) -> Reputation {
    let data = &value["data"];
    let attributes = &data["attributes"];
    if data["type"].as_str() != Some("file")
        || data["id"].as_str() != Some(sha)
        || attributes["sha256"].as_str() != Some(sha)
    {
        return Reputation::Unavailable;
    }
    let stats = &attributes["last_analysis_stats"];
    let (Some(malicious), Some(suspicious), Some(harmless), Some(_undetected)) = (
        stats["malicious"].as_u64(),
        stats["suspicious"].as_u64(),
        stats["harmless"].as_u64(),
        stats["undetected"].as_u64(),
    ) else {
        return Reputation::Unknown;
    };
    if malicious > 0 || suspicious > 0 {
        return Reputation::Detected;
    }
    let Some(at) = attributes["last_analysis_date"].as_u64() else {
        return Reputation::Unknown;
    };
    if at == 0 || at > now || now - at > max_age || harmless == 0 {
        return Reputation::Unknown;
    }
    for field in [
        "timeout",
        "confirmed-timeout",
        "failure",
        "type-unsupported",
    ] {
        if stats.get(field).is_some_and(|n| n.as_u64() != Some(0)) {
            return Reputation::Unknown;
        }
    }
    Reputation::Harmless
}

pub struct HashCheckedScanner {
    local: std::sync::Arc<dyn Scanner>,
    reputation: std::sync::Arc<dyn HashReputation>,
}
impl HashCheckedScanner {
    pub fn new(
        local: std::sync::Arc<dyn Scanner>,
        reputation: std::sync::Arc<dyn HashReputation>,
    ) -> Self {
        Self { local, reputation }
    }
}
impl Scanner for HashCheckedScanner {
    fn available(&self) -> bool {
        self.local.available() && self.reputation.available()
    }
    fn scan_policy(&self, path: &Path, bytes: u64, policy: ScanPolicy) -> Verdict {
        if policy == ScanPolicy::VerifiedDirect {
            self.local.scan(path, bytes)
        } else {
            self.scan(path, bytes)
        }
    }
    fn scan(&self, path: &Path, bytes: u64) -> Verdict {
        let local = self.local.scan(path, bytes);
        if local != Verdict::Clean {
            return local;
        }
        let Ok(file) = std::fs::File::open(path) else {
            return Verdict::Unavailable;
        };
        let Ok((sha, size)) = crate::digest(file) else {
            return Verdict::Unavailable;
        };
        if size != bytes {
            return Verdict::Unavailable;
        }
        match self.reputation.lookup(&sha) {
            Reputation::Harmless => Verdict::Clean,
            Reputation::Detected => Verdict::Quarantined,
            Reputation::Unknown | Reputation::Quota | Reputation::Unavailable => {
                Verdict::Unavailable
            }
        }
    }
}

#[cfg(test)]
mod delta_media_scan_tests {
    use super::*;
    use std::sync::Arc;

    fn report(sha: &str, date: u64, harmless: u64, malicious: u64) -> serde_json::Value {
        serde_json::json!({"data":{"type":"file","id":sha,"attributes":{
            "sha256":sha,"last_analysis_date":date,
            "last_analysis_stats":{"harmless":harmless,"malicious":malicious,
                "suspicious":0,"undetected":10,"timeout":0}
        }}})
    }
    #[test]
    fn hash_report_is_identity_freshness_and_verdict_bound() {
        let sha = crate::sha256(b"fixture");
        assert_eq!(
            reputation_report(&report(&sha, 99, 1, 0), &sha, 100, 5),
            Reputation::Harmless
        );
        assert_eq!(
            reputation_report(&report(&sha, 90, 1, 0), &sha, 100, 5),
            Reputation::Unknown
        );
        assert_eq!(
            reputation_report(&report(&sha, 101, 1, 0), &sha, 100, 5),
            Reputation::Unknown
        );
        assert_eq!(
            reputation_report(&report(&sha, 99, 0, 0), &sha, 100, 5),
            Reputation::Unknown
        );
        assert_eq!(
            reputation_report(&report(&sha, 1, 1, 1), &sha, 100, 5),
            Reputation::Detected
        );
        assert_eq!(
            reputation_report(&report(&sha, 99, 1, 0), &crate::sha256(b"other"), 100, 5),
            Reputation::Unavailable
        );
    }

    #[test]
    fn stale_or_unreadable_daily_signatures_report_unavailable() {
        let mut header = b"ClamAV-VDB:06 Dec 2026 06-28 +0000:28203:355834:90:b170:sig:svc.clamav-publisher:1796538527  ".to_vec();
        header.resize(512, 0);
        let signed = cvd_signed_at(&header);
        assert_eq!(signed, Some(1_796_538_527));
        assert!(signatures_fresh(
            signed,
            1_796_538_527 + SIGNATURE_MAX_AGE_SECS
        ));
        assert!(!signatures_fresh(
            signed,
            1_796_538_528 + SIGNATURE_MAX_AGE_SECS
        ));
        assert!(!signatures_fresh(None, 1_796_538_527));
        assert_eq!(cvd_signed_at(b"garbage:1:2:3:4:5:6:7:8"), None);
    }
    #[test]
    fn missing_hash_reputation_marks_scanner_unavailable() {
        let scanner =
            HashCheckedScanner::new(Arc::new(Local(Verdict::Clean)), Arc::new(UnavailableHash));
        assert!(!scanner.available());
    }

    struct Local(Verdict);
    impl Scanner for Local {
        fn available(&self) -> bool {
            true
        }
        fn scan(&self, _: &Path, _: u64) -> Verdict {
            self.0
        }
    }
    struct Lookup(Reputation);
    impl HashReputation for Lookup {
        fn lookup(&self, _: &str) -> Reputation {
            self.0
        }
    }
    #[test]
    fn local_and_reputation_both_required() {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"fixture").unwrap();
        for (local, reputation, expected) in [
            (Verdict::Clean, Reputation::Harmless, Verdict::Clean),
            (Verdict::Clean, Reputation::Unknown, Verdict::Unavailable),
            (Verdict::Clean, Reputation::Quota, Verdict::Unavailable),
            (
                Verdict::Clean,
                Reputation::Unavailable,
                Verdict::Unavailable,
            ),
            (Verdict::Clean, Reputation::Detected, Verdict::Quarantined),
            (
                Verdict::Quarantined,
                Reputation::Harmless,
                Verdict::Quarantined,
            ),
            (
                Verdict::Unavailable,
                Reputation::Harmless,
                Verdict::Unavailable,
            ),
        ] {
            let scanner =
                HashCheckedScanner::new(Arc::new(Local(local)), Arc::new(Lookup(reputation)));
            assert_eq!(scanner.scan(file.path(), 7), expected);
        }
    }

    #[test]
    fn only_verified_direct_skips_hash_and_never_local_scan() {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"fixture").unwrap();
        let scanner = HashCheckedScanner::new(
            Arc::new(Local(Verdict::Clean)),
            Arc::new(Lookup(Reputation::Unknown)),
        );
        assert_eq!(
            scanner.scan_policy(file.path(), 7, ScanPolicy::VerifiedDirect),
            Verdict::Clean
        );
        assert_eq!(
            scanner.scan_policy(file.path(), 7, ScanPolicy::ReputationRequired),
            Verdict::Unavailable
        );
        let scanner = HashCheckedScanner::new(
            Arc::new(Local(Verdict::Quarantined)),
            Arc::new(Lookup(Reputation::Harmless)),
        );
        assert_eq!(
            scanner.scan_policy(file.path(), 7, ScanPolicy::VerifiedDirect),
            Verdict::Quarantined
        );
        assert_eq!(
            Local(Verdict::Clean).scan_policy(file.path(), 7, ScanPolicy::ReputationRequired),
            Verdict::Unavailable
        );
    }
    #[test]
    fn loopback_hash_only_and_status_mapping() {
        use std::io::{Read, Write};
        let sha = crate::sha256(b"fixture");
        for (status, expected) in [
            ("200 OK", Reputation::Harmless),
            ("404 Not Found", Reputation::Unknown),
            ("429 Too Many Requests", Reputation::Quota),
            ("302 Found", Reputation::Unavailable),
            ("503 Service Unavailable", Reputation::Unavailable),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let requested = sha.clone();
            let body = report(&sha, crate::store::now(), 1, 0).to_string();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0; 1];
                    assert_eq!(stream.read(&mut byte).unwrap(), 1);
                    request.push(byte[0]);
                    assert!(request.len() < 8192);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with(&format!("GET /files/{requested} HTTP/1.1\r\n")));
                assert!(!request.to_ascii_lowercase().contains("content-length:"));
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nLocation: http://127.0.0.1:1/forbidden\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            let vt = VirusTotalHash::at(
                url::Url::parse(&format!("http://{addr}/files/")).unwrap(),
                "synthetic-test-key".into(),
                60,
            )
            .unwrap();
            assert_eq!(vt.lookup(&sha), expected);
            server.join().unwrap();
        }
    }
}
