//! Mandatory, fail-closed malware scan before an asset may enter the readable store.
//! A scanner is a trusted in-process dependency, never selected by a web request.
use std::{
    path::Path,
    process::{Command, Stdio},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Quarantined,
    Unavailable,
}
pub trait Scanner: Send + Sync {
    fn scan(&self, path: &Path, bytes: u64) -> Verdict;
    fn available(&self) -> bool;
}
pub struct ClamScan;
impl Scanner for ClamScan {
    fn available(&self) -> bool {
        Path::new("/usr/bin/clamscan").is_file() && Path::new("/var/lib/clamav").is_dir()
    }
    fn scan(&self, path: &Path, bytes: u64) -> Verdict {
        // Unsupported size, missing signatures or scanner failure is never clean.
        if !self.available() || bytes == 0 || bytes > 2_000_000_000 {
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
        match result.ok().and_then(|s| s.code()) {
            Some(0) => Verdict::Clean,
            Some(1) => Verdict::Quarantined,
            _ => Verdict::Unavailable,
        }
    }
}
