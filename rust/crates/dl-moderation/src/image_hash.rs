use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};

pub const CURRENT_HASH_VERSION: i16 = 1;
pub const PHASH_MAX_HAMMING: u32 = 8;
pub const DHASH_MAX_HAMMING: u32 = 14;
const MIN_PERCEPTUAL_LUMA_SPAN: u8 = 16;

const MAX_DECODE_DIMENSION: u32 = 16_384;
const MAX_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
const PHASH_SIZE: usize = 8;
const PHASH_SAMPLE_SIZE: usize = 32;
const DHASH_SIZE: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFingerprint {
    pub hash_version: i16,
    pub sha256: String,
    pub phash: u64,
    pub dhash: u64,
    pub perceptual_usable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScamImageHashRecord {
    pub id: i64,
    pub hash_version: i16,
    pub sha256: String,
    pub phash: u64,
    pub dhash: u64,
    pub case_id: String,
    pub category: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashMatchKind {
    ExactSha256,
    Perceptual {
        phash_distance: u32,
        dhash_distance: u32,
    },
}

impl HashMatchKind {
    pub fn label(self) -> String {
        match self {
            Self::ExactSha256 => "SHA-256".to_string(),
            Self::Perceptual {
                phash_distance,
                dhash_distance,
            } => format!("pHash {phash_distance}/64 · dHash {dhash_distance}/64"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashMatch {
    pub record: ScamImageHashRecord,
    pub kind: HashMatchKind,
}

pub fn hamming_distance(left: u64, right: u64) -> u32 {
    (left ^ right).count_ones()
}

pub async fn compute_image_fingerprint_async(
    bytes: Vec<u8>,
) -> (Vec<u8>, Option<ImageFingerprint>) {
    let shared = Arc::new(bytes);
    let input = Arc::clone(&shared);
    let fingerprint = tokio::task::spawn_blocking(move || compute_image_fingerprint(&input))
        .await
        .ok()
        .flatten();
    (Arc::unwrap_or_clone(shared), fingerprint)
}

pub async fn compute_fingerprint_and_data_uri(
    bytes: Vec<u8>,
) -> Option<(ImageFingerprint, String)> {
    tokio::task::spawn_blocking(move || {
        let fp = compute_image_fingerprint(&bytes)?;
        let mime = match image::guess_format(&bytes) {
            Ok(ImageFormat::Png) => "image/png",
            Ok(ImageFormat::Jpeg) => "image/jpeg",
            Ok(ImageFormat::Gif) => "image/gif",
            Ok(ImageFormat::WebP) => "image/webp",
            _ => "image/png",
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Some((fp, format!("data:{mime};base64,{encoded}")))
    })
    .await
    .ok()
    .flatten()
}

pub fn compute_image_fingerprint(bytes: &[u8]) -> Option<ImageFingerprint> {
    if bytes.is_empty() {
        return None;
    }
    let sha256 = sha256_hex(bytes);
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let decoded = reader.decode().ok()?;
    let gray = decoded.to_luma8();

    let (phash, perceptual_usable) = compute_phash(&gray);
    let dhash = compute_dhash(&gray);

    Some(ImageFingerprint {
        hash_version: CURRENT_HASH_VERSION,
        sha256,
        phash,
        dhash,
        perceptual_usable,
    })
}

#[derive(Debug, Default)]
pub struct ScamHashIndex {
    records: Vec<ScamImageHashRecord>,
    first_by_sha256: HashMap<(i16, String), usize>,
}

impl ScamHashIndex {
    pub fn new(records: Vec<ScamImageHashRecord>) -> Self {
        let mut first_by_sha256 = HashMap::with_capacity(records.len());
        for (position, record) in records.iter().enumerate() {
            first_by_sha256
                .entry((record.hash_version, record.sha256.clone()))
                .or_insert(position);
        }
        Self {
            records,
            first_by_sha256,
        }
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    fn exact_match(&self, fingerprint: &ImageFingerprint) -> Option<&ScamImageHashRecord> {
        let key = (fingerprint.hash_version, fingerprint.sha256.clone());
        self.records.get(*self.first_by_sha256.get(&key)?)
    }
}

pub fn find_best_match(fingerprint: &ImageFingerprint, known: &ScamHashIndex) -> Option<HashMatch> {
    if let Some(exact) = known.exact_match(fingerprint) {
        return Some(HashMatch {
            record: exact.clone(),
            kind: HashMatchKind::ExactSha256,
        });
    }

    if !fingerprint.perceptual_usable {
        return None;
    }

    let mut best: Option<(u32, u32, &ScamImageHashRecord)> = None;
    for record in &known.records {
        if record.hash_version != fingerprint.hash_version {
            continue;
        }
        let phash_distance = hamming_distance(fingerprint.phash, record.phash);
        if phash_distance > PHASH_MAX_HAMMING {
            continue;
        }
        let dhash_distance = hamming_distance(fingerprint.dhash, record.dhash);
        if dhash_distance > DHASH_MAX_HAMMING {
            continue;
        }
        let candidate = (phash_distance, dhash_distance, record);
        if best
            .is_none_or(|(best_p, best_d, _)| (phash_distance, dhash_distance) < (best_p, best_d))
        {
            best = Some(candidate);
        }
    }

    best.map(|(phash_distance, dhash_distance, record)| HashMatch {
        record: record.clone(),
        kind: HashMatchKind::Perceptual {
            phash_distance,
            dhash_distance,
        },
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn compute_dhash(gray: &image::GrayImage) -> u64 {
    let resized = image::imageops::resize(
        gray,
        (DHASH_SIZE + 1) as u32,
        DHASH_SIZE as u32,
        FilterType::Lanczos3,
    );
    let raw = resized.as_raw();
    let stride = DHASH_SIZE + 1;
    let mut bits = 0u64;
    for row in 0..DHASH_SIZE {
        for col in 0..DHASH_SIZE {
            let left = raw[row * stride + col];
            let right = raw[row * stride + col + 1];
            bits = (bits << 1) | u64::from(left > right);
        }
    }
    bits
}

type CosTable = [[f64; PHASH_SAMPLE_SIZE]; PHASH_SIZE];

fn cos_table() -> &'static CosTable {
    static TABLE: OnceLock<CosTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [[0.0_f64; PHASH_SAMPLE_SIZE]; PHASH_SIZE];
        for (u, row) in table.iter_mut().enumerate() {
            for (x, cell) in row.iter_mut().enumerate() {
                *cell = (std::f64::consts::PI * (2.0 * x as f64 + 1.0) * u as f64
                    / (2.0 * PHASH_SAMPLE_SIZE as f64))
                    .cos();
            }
        }
        table
    })
}

fn compute_phash(gray: &image::GrayImage) -> (u64, bool) {
    let resized = image::imageops::resize(
        gray,
        PHASH_SAMPLE_SIZE as u32,
        PHASH_SAMPLE_SIZE as u32,
        FilterType::Lanczos3,
    );
    let raw = resized.as_raw();
    let min_luma = raw.iter().copied().min().unwrap_or(0);
    let max_luma = raw.iter().copied().max().unwrap_or(0);
    let perceptual_usable = max_luma.saturating_sub(min_luma) >= MIN_PERCEPTUAL_LUMA_SPAN;

    let cos_table = cos_table();

    let mut row_dct = [[0.0_f64; PHASH_SIZE]; PHASH_SAMPLE_SIZE];
    for (y, out_row) in row_dct.iter_mut().enumerate() {
        let row_offset = y * PHASH_SAMPLE_SIZE;
        for u in 0..PHASH_SIZE {
            let mut sum = 0.0_f64;
            for x in 0..PHASH_SAMPLE_SIZE {
                sum += f64::from(raw[row_offset + x]) * cos_table[u][x];
            }
            out_row[u] = sum;
        }
    }

    let mut dct = [0.0_f64; PHASH_SIZE * PHASH_SIZE];
    for v in 0..PHASH_SIZE {
        for u in 0..PHASH_SIZE {
            let mut sum = 0.0_f64;
            for y in 0..PHASH_SAMPLE_SIZE {
                sum += row_dct[y][u] * cos_table[v][y];
            }
            dct[v * PHASH_SIZE + u] = sum;
        }
    }

    let mut ac = dct[1..].to_vec();
    ac.sort_by(|a, b| a.total_cmp(b));
    let median = ac[ac.len() / 2];

    let mut bits = 0u64;
    for value in dct {
        bits = (bits << 1) | u64::from(value > median);
    }
    (bits, perceptual_usable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage};

    fn encode_image(img: &RgbImage, format: ImageFormat) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, format).expect("encode image");
        buf.into_inner()
    }

    fn synthetic_scam_template(banner_shift: u8) -> RgbImage {
        let mut img = RgbImage::new(256, 256);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let value = if y < 40 {
                Rgb([20, 20, 28])
            } else if (48..104).contains(&y) && (24..80).contains(&x) {
                Rgb([40, 140, 230])
            } else if (120..210).contains(&y) && (20..236).contains(&x) {
                let stripe = if (160..170).contains(&y) && (60..190).contains(&x) {
                    banner_shift
                } else if y % 12 < 5 {
                    220
                } else {
                    15
                };
                Rgb([stripe, stripe, stripe])
            } else {
                Rgb([8, 8, 12])
            };
            *pixel = value;
        }
        img
    }

    fn unrelated_image() -> RgbImage {
        let mut img = RgbImage::new(256, 256);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let r = ((x.wrapping_mul(3) ^ y.wrapping_mul(7)) % 256) as u8;
            let g = ((x + y * 2) % 256) as u8;
            let b = ((255_u32.saturating_sub(x)) % 256) as u8;
            *pixel = Rgb([r, g, b]);
        }
        img
    }

    #[test]
    fn exact_and_perceptual_matching_catches_reencoded_and_domain_swapped_template() {
        let original_bytes = encode_image(&synthetic_scam_template(210), ImageFormat::Png);
        let original_fp = compute_image_fingerprint(&original_bytes).expect("original fp");
        assert!(original_fp.perceptual_usable);

        let record = ScamImageHashRecord {
            id: 1,
            hash_version: original_fp.hash_version,
            sha256: original_fp.sha256.clone(),
            phash: original_fp.phash,
            dhash: original_fp.dhash,
            case_id: "case-orig".to_string(),
            category: "scam".to_string(),
        };
        let index = ScamHashIndex::new(vec![record]);

        let exact = find_best_match(&original_fp, &index).expect("exact match");
        assert_eq!(exact.kind, HashMatchKind::ExactSha256);

        let variant_bytes = encode_image(&synthetic_scam_template(140), ImageFormat::Jpeg);
        let variant_fp = compute_image_fingerprint(&variant_bytes).expect("variant fp");
        assert_ne!(variant_fp.sha256, original_fp.sha256);
        let perceptual = find_best_match(&variant_fp, &index).expect("perceptual match");
        assert!(matches!(perceptual.kind, HashMatchKind::Perceptual { .. }));

        let other_bytes = encode_image(&unrelated_image(), ImageFormat::Png);
        let other_fp = compute_image_fingerprint(&other_bytes).expect("other fp");
        assert!(find_best_match(&other_fp, &index).is_none());
    }

    #[test]
    fn hash_version_mismatch_is_never_matched() {
        let bytes = encode_image(&synthetic_scam_template(210), ImageFormat::Png);
        let fp = compute_image_fingerprint(&bytes).expect("fp");
        let old_version = ScamImageHashRecord {
            id: 1,
            hash_version: CURRENT_HASH_VERSION + 1,
            sha256: fp.sha256.clone(),
            phash: fp.phash,
            dhash: fp.dhash,
            case_id: "case-v2".to_string(),
            category: "scam".to_string(),
        };
        assert!(find_best_match(&fp, &ScamHashIndex::new(vec![old_version])).is_none());
    }

    #[test]
    fn uniform_blank_image_cannot_match_perceptually() {
        let mut blank_a = RgbImage::new(64, 64);
        for p in blank_a.pixels_mut() {
            *p = Rgb([10, 10, 10]);
        }
        let mut blank_b = RgbImage::new(64, 64);
        for p in blank_b.pixels_mut() {
            *p = Rgb([12, 12, 12]);
        }
        let fp_a = compute_image_fingerprint(&encode_image(&blank_a, ImageFormat::Png))
            .expect("blank_a fp");
        let fp_b = compute_image_fingerprint(&encode_image(&blank_b, ImageFormat::Png))
            .expect("blank_b fp");
        assert!(!fp_a.perceptual_usable);
        let record = ScamImageHashRecord {
            id: 1,
            hash_version: fp_a.hash_version,
            sha256: fp_a.sha256.clone(),
            phash: fp_a.phash,
            dhash: fp_a.dhash,
            case_id: "case-blank".to_string(),
            category: "scam".to_string(),
        };
        assert!(find_best_match(&fp_b, &ScamHashIndex::new(vec![record])).is_none());
    }

    #[test]
    fn exact_match_returns_the_first_record_of_the_matching_version() {
        let record = |id: i64, hash_version: i16| ScamImageHashRecord {
            id,
            hash_version,
            sha256: "aa".to_string(),
            phash: 0,
            dhash: 0,
            case_id: format!("case-{id}"),
            category: "scam".to_string(),
        };
        let index = ScamHashIndex::new(vec![
            record(1, CURRENT_HASH_VERSION + 1),
            record(2, CURRENT_HASH_VERSION),
            record(3, CURRENT_HASH_VERSION),
        ]);
        let fingerprint = ImageFingerprint {
            hash_version: CURRENT_HASH_VERSION,
            sha256: "aa".to_string(),
            phash: u64::MAX,
            dhash: u64::MAX,
            perceptual_usable: false,
        };
        let matched = find_best_match(&fingerprint, &index).expect("exact match");
        assert_eq!(matched.record.id, 2);
        assert_eq!(matched.kind, HashMatchKind::ExactSha256);
    }

    #[tokio::test]
    async fn async_fingerprint_returns_the_input_bytes() {
        let png = encode_image(&unrelated_image(), ImageFormat::Png);
        let (bytes, fingerprint) = compute_image_fingerprint_async(png.clone()).await;
        assert_eq!(bytes, png);
        assert_eq!(fingerprint, compute_image_fingerprint(&png));

        let broken = vec![1, 2, 3];
        let (bytes, fingerprint) = compute_image_fingerprint_async(broken.clone()).await;
        assert_eq!(bytes, broken);
        assert!(fingerprint.is_none());
    }
}
