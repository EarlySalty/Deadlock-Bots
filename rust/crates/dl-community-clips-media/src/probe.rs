use crate::{Error, Kind, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::File,
    io::Read,
    path::Path,
    process::{Command, Output, Stdio},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Native {
    pub width: u32,
    pub height: u32,
    pub duration_ms: Option<u64>,
    pub mime: String,
}
impl Native {
    pub fn extension(&self) -> &'static str {
        match self.mime.as_str() {
            "video/mp4" => "mp4",
            "video/webm" => "webm",
            "image/jpeg" => "jpg",
            "image/png" => "png",
            _ => "bin",
        }
    }
}
pub fn sniff(path: &Path, kind: Kind) -> Result<&'static str> {
    let mut bytes = [0u8; 16];
    File::open(path)?
        .read_exact(&mut bytes)
        .map_err(|_| Error::Invalid)?;
    match kind {
        Kind::Original | Kind::FinalVideo if &bytes[4..8] == b"ftyp" => Ok("video/mp4"),
        Kind::Original if bytes[..4] == [0x1a, 0x45, 0xdf, 0xa3] => Ok("video/webm"),
        Kind::Thumbnail if bytes[..8] == [137, 80, 78, 71, 13, 10, 26, 10] => Ok("image/png"),
        Kind::Thumbnail if bytes[..3] == [255, 216, 255] => Ok("image/jpeg"),
        _ => Err(Error::Invalid),
    }
}
const POSTER_MAX_BYTES: usize = 512 * 1024;
#[derive(Clone)]
pub struct Sandbox {
    pub timeout_seconds: u32,
}
impl Sandbox {
    fn run(&self, path: &Path, program: &str, args: &[&str]) -> Result<Output> {
        if self.timeout_seconds == 0 || self.timeout_seconds > 600 || !path.is_file() {
            return Err(Error::Invalid);
        }
        let secs = format!("{}s", self.timeout_seconds);
        let output = Command::new("/usr/bin/timeout")
            .args([
                "--kill-after=2s",
                &secs,
                "/usr/bin/prlimit",
                "--as=2147483648",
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
                "/etc/alternatives",
                "/etc/alternatives",
                "--ro-bind",
                "/etc/ld.so.cache",
                "/etc/ld.so.cache",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--ro-bind",
            ])
            .arg(path)
            .args(["/input", "--", program])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|_| Error::Storage)?;
        if !output.status.success() {
            return Err(Error::Invalid);
        }
        Ok(output)
    }
    pub fn poster(&self, path: &Path, mime: &str) -> Result<Vec<u8>> {
        let format = match mime {
            "video/mp4" => "mov",
            "video/webm" => "matroska",
            _ => return Err(Error::Invalid),
        };
        for at in ["1", "0"] {
            let out = self.run(
                path,
                "/usr/bin/ffmpeg",
                &[
                    "-nostdin",
                    "-v",
                    "error",
                    "-threads",
                    "2",
                    "-protocol_whitelist",
                    "file",
                    "-f",
                    format,
                    "-ss",
                    at,
                    "-i",
                    "/input",
                    "-map",
                    "0:v:0",
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=480:-2",
                    "-q:v",
                    "5",
                    "-threads",
                    "2",
                    "-f",
                    "image2pipe",
                    "-c:v",
                    "mjpeg",
                    "-",
                ],
            );
            let out = match out {
                Ok(out) => out,
                Err(Error::Invalid) if at == "1" => continue,
                Err(err) => return Err(err),
            };
            if out.stdout.len() > POSTER_MAX_BYTES {
                return Err(Error::Limit);
            }
            if out.stdout.starts_with(&[255, 216, 255]) {
                return Ok(out.stdout);
            }
        }
        Err(Error::Invalid)
    }
    pub fn verify(&self, path: &Path, kind: Kind) -> Result<Native> {
        let mime = sniff(path, kind)?;
        let format = match mime {
            "video/mp4" => "mov",
            "video/webm" => "matroska",
            "image/png" => "png_pipe",
            "image/jpeg" => "jpeg_pipe",
            _ => return Err(Error::Invalid),
        };
        let out=self.run(path,"/usr/bin/ffprobe",&["-v","error","-protocol_whitelist","file","-f",format,
            "-probesize","16777216","-analyzeduration","10000000","-show_entries",
            "stream=codec_type,width,height:stream_disposition=attached_pic:format=duration,format_name",
            "-of","json","/input"])?;
        if out.stdout.len() > 128 * 1024 {
            return Err(Error::Limit);
        }
        let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| Error::Invalid)?;
        let streams = v["streams"].as_array().ok_or(Error::Invalid)?;
        let videos: Vec<_> = streams
            .iter()
            .filter(|s| s["codec_type"] == "video")
            .collect();
        if videos.len() != 1
            || videos[0]["disposition"]["attached_pic"]
                .as_i64()
                .unwrap_or(0)
                != 0
            || streams
                .iter()
                .any(|s| s["codec_type"] != "video" && s["codec_type"] != "audio")
        {
            return Err(Error::Invalid);
        }
        let dimension = |k: &str| {
            videos[0][k]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0 && *n <= 8192)
                .ok_or(Error::Invalid)
        };
        let (width, height) = (dimension("width")?, dimension("height")?);
        if kind != Kind::Thumbnail && (width.min(height) < 720 || width.max(height) < 1280) {
            return Err(Error::Invalid);
        }
        let duration_ms = if kind == Kind::Thumbnail {
            None
        } else {
            let d = v["format"]["duration"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|d| d.is_finite() && *d > 0. && *d <= 14400.)
                .ok_or(Error::Invalid)?;
            Some((d * 1000.).round() as u64)
        };
        self.run(
            path,
            "/usr/bin/ffmpeg",
            &[
                "-nostdin",
                "-v",
                "error",
                "-xerror",
                "-err_detect",
                "explode",
                "-threads",
                "2",
                "-protocol_whitelist",
                "file",
                "-f",
                format,
                "-i",
                "/input",
                "-map",
                "0:v:0",
                "-map",
                "0:a?",
                "-threads",
                "2",
                "-f",
                "null",
                "-",
            ],
        )?;
        Ok(Native {
            width,
            height,
            duration_ms,
            mime: mime.into(),
        })
    }
}
