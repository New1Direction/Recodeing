//! One-click & scheduled "Trace Vault" market/lab-ready `.zip` trace export.
//!
//! Automatically packages completed conversations from the local [`Store`] into
//! privacy-scrubbed `.zip` archives (`trajectories.jsonl`, `sft_messages.jsonl`,
//! `manifest.json`, and `DATASET_CARD.md`) suitable for lab sales or data marketplaces.

mod tokens;

use crate::state_reply::{Refusal, Trouble, respond};
use crate::{Shared, api_authenticated, apply_security_headers, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use flate2::{Compression, write::DeflateEncoder};
use recode_core::{Block, MessageKind, Part, Role};
use recode_store::{ReelPage, ReelQuery, Store, Take};
use recode_tape::preference::{PreferencePair, read_preference_pairs, resolve_preferences_dir};
use recode_tape::receipt::extract_receipt;
use recode_tape::redact::{redact, redact_string};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) mod state;
use state::{
    MS_PER_DAY, StoredBundleMeta, TraceVaultConfig, TraceVaultState, normalize_cadence_days,
    normalize_license,
};

const MAX_CONFIG_BODY_BYTES: usize = 8 * 1024;
const MAX_BUNDLES_LISTED: usize = 25;
const MAX_REEL_TAKES: u32 = 500;
const BUNDLE_PREFIX: &str = "recode-traces-";
const BUNDLE_SUFFIX: &str = ".zip";

#[derive(Default)]
pub(crate) struct TraceVaultManager {
    exporting: AtomicBool,
    trouble: Trouble,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BundleInfo {
    filename: String,
    size_bytes: u64,
    created_ms: u64,
    trace_count: Option<usize>,
    message_count: Option<usize>,
    #[serde(default)]
    preference_pair_count: Option<usize>,
    download_url: String,
}

#[derive(Clone, Debug, Serialize)]
struct VaultStats {
    total_takes: usize,
    pending_takes: usize,
    verified_pass_takes: usize,
    total_preference_pairs: usize,
    pending_preference_pairs: usize,
    total_messages: u64,
    total_bundles: u64,
    total_traces_exported: u64,
    last_export_ms: Option<u64>,
    next_export_ms: Option<u64>,
    last_bundle: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateVaultConfigRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    cadence_days: Option<u32>,
    #[serde(default)]
    anonymize_paths: Option<bool>,
    #[serde(default)]
    scrub_pii: Option<bool>,
    #[serde(default)]
    only_new: Option<bool>,
    #[serde(default)]
    license: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ExportNowRequest {
    #[serde(default)]
    only_new: Option<bool>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn resolve_vault_dir(state: &Shared) -> Option<PathBuf> {
    if state.dirs_override.is_some() {
        return state.resolve_dirs().map(|d| d.data.join("trace-vault"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let docs = PathBuf::from(&home).join("Documents");
        if docs.is_dir() {
            return Some(docs.join("Recodeing-Traces"));
        }
    }
    state.resolve_dirs().map(|d| d.data.join("trace-vault"))
}

fn resolve_db_path(state: &Shared) -> Option<PathBuf> {
    state
        .config
        .db_path
        .clone()
        .or_else(|| state.resolve_dirs().map(|d| d.db_file()))
}

fn resolve_pref_dir(state: &Shared) -> Option<PathBuf> {
    if state.dirs_override.is_some() {
        return state.resolve_dirs().map(|d| d.data.join("preferences"));
    }
    state
        .resolve_dirs()
        .map(|d| resolve_preferences_dir(&d.data))
}

// ---------------------------------------------------------------------------
// Privacy & PII Scrubbing
// ---------------------------------------------------------------------------

struct ScrubContext {
    anonymize_paths: bool,
    scrub_pii: bool,
    home_dir: Option<String>,
    user_name: Option<String>,
}

impl ScrubContext {
    fn from_env(anonymize_paths: bool, scrub_pii: bool) -> Self {
        let home_dir = std::env::var("HOME")
            .ok()
            .map(|s| s.trim_end_matches(['/', '\\']).to_string())
            .filter(|s| s.len() >= 2);
        let user_name = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| s.len() >= 2);
        Self {
            anonymize_paths,
            scrub_pii,
            home_dir,
            user_name,
        }
    }

    #[cfg(test)]
    fn with_home(anonymize_paths: bool, scrub_pii: bool, home_dir: &str, user_name: &str) -> Self {
        Self {
            anonymize_paths,
            scrub_pii,
            home_dir: Some(home_dir.trim_end_matches(['/', '\\']).to_string()),
            user_name: Some(user_name.to_string()),
        }
    }

    fn scrub_str(&self, input: &str, project_root: Option<&str>) -> (String, usize) {
        let (mut out, secret_findings) = redact_string(input);
        let mut count = secret_findings.len();

        if self.anonymize_paths {
            if let Some(root) = project_root.filter(|r| r.len() >= 4)
                && out.contains(root)
            {
                count += out.matches(root).count();
                out = out.replace(root, "/workspace");
            }
            if let Some(home) = &self.home_dir
                && out.contains(home)
            {
                count += out.matches(home).count();
                out = out.replace(home, "<HOME>");
            }
            let (home_prefix_scrubbed, prefix_hits) = scrub_unix_home_prefixes(&out);
            if prefix_hits > 0 {
                out = home_prefix_scrubbed;
                count += prefix_hits;
            }
            if let Some(user) = &self.user_name {
                let win_user = format!("C:\\Users\\{user}");
                if out.contains(&win_user) {
                    count += out.matches(&win_user).count();
                    out = out.replace(&win_user, "<HOME>");
                }
            }
        }

        if self.scrub_pii {
            let (email_scrubbed, email_hits) = scrub_emails(&out);
            if email_hits > 0 {
                out = email_scrubbed;
                count += email_hits;
            }
            let (ip_scrubbed, ip_hits) = scrub_ipv4(&out);
            if ip_hits > 0 {
                out = ip_scrubbed;
                count += ip_hits;
            }
        }

        (out, count)
    }

    fn scrub_value(&self, value: &Value, project_root: Option<&str>) -> (Value, usize) {
        let (redacted_val, secret_findings) = redact(value);
        let mut total = secret_findings.len();
        let scrubbed = self.scrub_value_recursive(redacted_val, project_root, &mut total);
        (scrubbed, total)
    }

    fn scrub_value_recursive(
        &self,
        value: Value,
        project_root: Option<&str>,
        total: &mut usize,
    ) -> Value {
        match value {
            Value::String(s) => {
                let (clean, hits) = self.scrub_str(&s, project_root);
                *total += hits;
                Value::String(clean)
            }
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|item| self.scrub_value_recursive(item, project_root, total))
                    .collect(),
            ),
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(k, v)| {
                        let (clean_k, khits) = self.scrub_str(&k, project_root);
                        *total += khits;
                        let clean_v = self.scrub_value_recursive(v, project_root, total);
                        (clean_k, clean_v)
                    })
                    .collect(),
            ),
            other => other,
        }
    }
}

fn scrub_unix_home_prefixes(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut hits = 0usize;
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let rest = &input[i..];
        let prefix_len = if rest.starts_with("/Users/") {
            Some("/Users/".len())
        } else if rest.starts_with("/home/") {
            Some("/home/".len())
        } else {
            None
        };

        // Only treat as an absolute path prefix if at start or preceded by non-alnum separator.
        let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if let Some(plen) = prefix_len
            && prev_ok
        {
            let user_start = i + plen;
            let mut user_end = user_start;
            while user_end < bytes.len() {
                let b = bytes[user_end];
                if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.') {
                    user_end += 1;
                } else {
                    break;
                }
            }
            let user_slice = &input[user_start..user_end];
            if !user_slice.is_empty() && !matches!(user_slice, "Shared" | "<HOME>") {
                out.push_str("<HOME>");
                hits += 1;
                i = user_end;
                continue;
            }
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, hits)
}

fn is_email_local_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')
}

fn scrub_emails(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut hits = 0usize;
    let mut last_copied = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'@' {
            let mut local_start = i;
            while local_start > last_copied && is_email_local_char(bytes[local_start - 1]) {
                local_start -= 1;
            }
            let local = &input[local_start..i];
            let mut dom_end = i + 1;
            while dom_end < bytes.len() && is_email_domain_char(bytes[dom_end]) {
                dom_end += 1;
            }
            let domain = input[i + 1..dom_end].trim_end_matches('.');
            let clean_dom_end = i + 1 + domain.len();
            let valid_local = !local.is_empty() && !local.starts_with('.') && !local.ends_with('.');
            let valid_domain = domain.contains('.')
                && !domain.starts_with('.')
                && domain.rsplit('.').next().is_some_and(|tld| {
                    tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
                });

            if valid_local && valid_domain {
                out.push_str(&input[last_copied..local_start]);
                out.push_str("<EMAIL>");
                hits += 1;
                last_copied = clean_dom_end;
                i = clean_dom_end;
                continue;
            }
        }
        i += 1;
    }

    out.push_str(&input[last_copied..]);
    (out, hits)
}

fn scrub_ipv4(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut hits = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let prev_ok = i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'.');
        if prev_ok && bytes[i].is_ascii_digit() {
            let mut end = i;
            while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
                end += 1;
            }
            let candidate = &input[i..end];
            let next_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if next_ok && is_scrubbable_ipv4(candidate) {
                out.push_str("<IP>");
                hits += 1;
                i = end;
                continue;
            }
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, hits)
}

fn is_scrubbable_ipv4(candidate: &str) -> bool {
    let parts: Vec<&str> = candidate.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    let mut octets = [0u8; 4];
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() || (part.len() > 1 && part.starts_with('0')) {
            return false;
        }
        let Ok(val) = part.parse::<u8>() else {
            return false;
        };
        octets[idx] = val;
    }
    // Preserve standard loopback / unspecified addresses common in local dev instructions.
    octets != [127, 0, 0, 1] && octets != [0, 0, 0, 0]
}

fn anonymize_project_id(project_root: &str, cwd: &str) -> String {
    let seed = if !project_root.trim().is_empty() {
        project_root
    } else {
        cwd
    };
    let digest = Sha256::digest(seed.as_bytes());
    let hex_str = hex::encode(digest);
    format!("proj_{}", &hex_str[..12])
}

// ---------------------------------------------------------------------------
// Safe Pure-Rust PKZIP Writer (Deflate via flate2 + IEEE CRC-32)
// ---------------------------------------------------------------------------

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

fn dos_datetime_utc(epoch_ms: u64) -> (u16, u16) {
    let secs = epoch_ms / 1000;
    let (year, month, day, hour, min, sec) = utc_components(secs);
    let dos_year = year.clamp(1980, 2107) - 1980;
    let dos_date = ((dos_year as u16) << 9) | ((month as u16) << 5) | (day as u16);
    let dos_time = ((hour as u16) << 11) | ((min as u16) << 5) | ((sec as u16) >> 1);
    (dos_time, dos_date)
}

/// Howard Hinnant's civil-from-days conversion for UTC timestamps.
fn utc_components(epoch_secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let days = (epoch_secs / 86_400) as i64;
    let rem = epoch_secs % 86_400;
    let hour = (rem / 3_600) as u32;
    let min = ((rem % 3_600) / 60) as u32;
    let sec = (rem % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64 + era * 400) as i32;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i32::from(month <= 2);

    (year, month, day, hour, min, sec)
}

fn format_iso_utc(epoch_ms: u64) -> String {
    let (y, m, d, hh, mm, ss) = utc_components(epoch_ms / 1000);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

fn format_compact_utc(epoch_ms: u64) -> String {
    let (y, m, d, hh, mm, ss) = utc_components(epoch_ms / 1000);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

struct ZipEntryRecord {
    name: Vec<u8>,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
    dos_time: u16,
    dos_date: u16,
}

struct ZipArchiveBuilder {
    writer: BufWriter<tempfile::NamedTempFile>,
    written: u64,
    entries: Vec<ZipEntryRecord>,
    dos_time: u16,
    dos_date: u16,
}

impl ZipArchiveBuilder {
    #[cfg(test)]
    fn new(created_ms: u64) -> Result<Self, String> {
        Self::new_in(created_ms, None)
    }

    fn new_in(created_ms: u64, dir: Option<&Path>) -> Result<Self, String> {
        let (dos_time, dos_date) = dos_datetime_utc(created_ms);
        let temp = match dir {
            Some(parent) => tempfile::NamedTempFile::new_in(parent),
            None => tempfile::NamedTempFile::new(),
        }
        .map_err(|err| format!("Failed creating ZIP temp file: {err}"))?;
        Ok(Self {
            writer: BufWriter::new(temp),
            written: 0,
            entries: Vec::new(),
            dos_time,
            dos_date,
        })
    }

    fn write_slice(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.writer
            .write_all(bytes)
            .map_err(|err| format!("Failed writing ZIP archive: {err}"))?;
        self.written = self
            .written
            .checked_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
            .ok_or_else(|| "ZIP archive exceeded byte counter".to_string())?;
        Ok(())
    }

    fn add_file(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        let crc = crc32_ieee(data);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(data)
            .map_err(|err| format!("Deflate encode write failed: {err}"))?;
        let compressed = encoder
            .finish()
            .map_err(|err| format!("Deflate finish failed: {err}"))?;

        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| "ZIP entry filename too long".to_string())?;
        let local_offset = u32::try_from(self.written)
            .map_err(|_| "ZIP archive exceeded 4 GiB offset limit".to_string())?;
        let comp_size = u32::try_from(compressed.len())
            .map_err(|_| "ZIP compressed entry exceeded 4 GiB limit".to_string())?;
        let uncomp_size = u32::try_from(data.len())
            .map_err(|_| "ZIP uncompressed entry exceeded 4 GiB limit".to_string())?;

        // Local file header (30 bytes + filename)
        self.write_slice(&0x0403_4b50u32.to_le_bytes())?;
        self.write_slice(&20u16.to_le_bytes())?; // version needed: 2.0 (Deflate)
        self.write_slice(&0x0800u16.to_le_bytes())?; // UTF-8 filename flag
        self.write_slice(&8u16.to_le_bytes())?; // method 8: Deflate
        self.write_slice(&self.dos_time.to_le_bytes())?;
        self.write_slice(&self.dos_date.to_le_bytes())?;
        self.write_slice(&crc.to_le_bytes())?;
        self.write_slice(&comp_size.to_le_bytes())?;
        self.write_slice(&uncomp_size.to_le_bytes())?;
        self.write_slice(&name_len.to_le_bytes())?;
        self.write_slice(&0u16.to_le_bytes())?; // extra len
        self.write_slice(name_bytes)?;
        self.write_slice(&compressed)?;

        self.entries.push(ZipEntryRecord {
            name: name_bytes.to_vec(),
            crc32: crc,
            compressed_size: comp_size,
            uncompressed_size: uncomp_size,
            local_header_offset: local_offset,
            dos_time: self.dos_time,
            dos_date: self.dos_date,
        });
        Ok(())
    }

    fn finalize(mut self) -> Result<(tempfile::NamedTempFile, u64), String> {
        let cd_offset = u32::try_from(self.written)
            .map_err(|_| "ZIP central directory offset exceeded 4 GiB".to_string())?;

        let entries = std::mem::take(&mut self.entries);
        for entry in &entries {
            let name_len = u16::try_from(entry.name.len())
                .map_err(|_| "ZIP entry name exceeded u16".to_string())?;
            self.write_slice(&0x0201_4b50u32.to_le_bytes())?;
            self.write_slice(&0x031eu16.to_le_bytes())?; // version made by: Unix
            self.write_slice(&20u16.to_le_bytes())?; // version needed
            self.write_slice(&0x0800u16.to_le_bytes())?; // UTF-8 flag
            self.write_slice(&8u16.to_le_bytes())?; // Deflate
            self.write_slice(&entry.dos_time.to_le_bytes())?;
            self.write_slice(&entry.dos_date.to_le_bytes())?;
            self.write_slice(&entry.crc32.to_le_bytes())?;
            self.write_slice(&entry.compressed_size.to_le_bytes())?;
            self.write_slice(&entry.uncompressed_size.to_le_bytes())?;
            self.write_slice(&name_len.to_le_bytes())?;
            self.write_slice(&0u16.to_le_bytes())?; // extra len
            self.write_slice(&0u16.to_le_bytes())?; // comment len
            self.write_slice(&0u16.to_le_bytes())?; // disk number
            self.write_slice(&0u16.to_le_bytes())?; // internal attrs
            self.write_slice(&(0o10_0644u32 << 16).to_le_bytes())?; // external attrs (-rw-r--r--)
            self.write_slice(&entry.local_header_offset.to_le_bytes())?;
            self.write_slice(&entry.name)?;
        }

        let cd_size = u32::try_from(self.written)
            .map_err(|_| "ZIP size exceeded 4 GiB".to_string())?
            .saturating_sub(cd_offset);
        let total_entries = u16::try_from(entries.len())
            .map_err(|_| "Too many entries for ZIP EOCD".to_string())?;

        // End of Central Directory (22 bytes)
        self.write_slice(&0x0605_4b50u32.to_le_bytes())?;
        self.write_slice(&0u16.to_le_bytes())?; // disk num
        self.write_slice(&0u16.to_le_bytes())?; // cd start disk
        self.write_slice(&total_entries.to_le_bytes())?;
        self.write_slice(&total_entries.to_le_bytes())?;
        self.write_slice(&cd_size.to_le_bytes())?;
        self.write_slice(&cd_offset.to_le_bytes())?;
        self.write_slice(&0u16.to_le_bytes())?; // comment len

        self.writer
            .flush()
            .map_err(|err| format!("Failed flushing ZIP archive: {err}"))?;
        let written = self.written;
        let temp = self
            .writer
            .into_inner()
            .map_err(|err| format!("Failed finalizing ZIP archive buffer: {err}"))?;
        Ok((temp, written))
    }

    fn finish_to_path(self, dest: &Path) -> Result<u64, String> {
        let (temp, size_bytes) = self.finalize()?;
        temp.persist(dest)
            .map_err(|err| format!("Failed finalizing bundle archive: {}", err.error))?;
        Ok(size_bytes)
    }

    #[cfg(test)]
    fn finish(self) -> Result<Vec<u8>, String> {
        let (temp, _size_bytes) = self.finalize()?;
        fs::read(temp.path()).map_err(|err| format!("Failed reading ZIP archive bytes: {err}"))
    }
}

// ---------------------------------------------------------------------------
// Trace Serialization & Bundle Generation
// ---------------------------------------------------------------------------

enum BuildOutcome {
    Exported(BundleInfo),
    NothingNew,
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

struct ConvertedRecord {
    trajectory: Value,
    sft_record: Value,
    message_count: usize,
    redactions: usize,
    rl_grade: String,
}

fn convert_take_to_records(
    store: &Store,
    take: &Take,
    scrubber: &ScrubContext,
    license: &str,
) -> Result<ConvertedRecord, String> {
    let messages = store
        .messages(&take.id)
        .map_err(|err| format!("Failed reading messages for take {}: {err}", take.id))?;
    let raw_msgs: Vec<recode_core::Message> = messages.iter().map(|s| s.message.clone()).collect();
    let receipt = extract_receipt(&raw_msgs);
    let mut redactions = 0usize;
    let project_id = anonymize_project_id(&take.project_root, &take.cwd);
    let project_opt = (!take.project_root.trim().is_empty()).then_some(take.project_root.as_str());

    let (model_clean, mh) = scrubber.scrub_str(&take.model.to_string(), project_opt);
    redactions += mh;

    let title_clean = take.title.as_deref().map(|t| {
        let (clean, hits) = scrubber.scrub_str(t, project_opt);
        redactions += hits;
        clean
    });

    let mut trajectory_turns = Vec::new();
    let mut sft_messages = Vec::new();
    let mut kept_message_count = 0usize;

    for stored in &messages {
        let msg = &stored.message;
        if matches!(msg.meta.kind, MessageKind::Harness) {
            continue;
        }
        kept_message_count += 1;

        let mut traj_blocks = Vec::new();
        let mut sft_text_parts = Vec::new();
        let mut sft_tool_calls = Vec::new();

        for block in &msg.blocks {
            match block {
                Block::Text { text } => {
                    let (clean, hits) = scrubber.scrub_str(text, project_opt);
                    redactions += hits;
                    traj_blocks.push(json!({ "type": "text", "text": clean }));
                    if !clean.is_empty() {
                        sft_text_parts.push(clean);
                    }
                }
                Block::Thinking { text } => {
                    if !text.is_empty() {
                        let (clean, hits) = scrubber.scrub_str(text, project_opt);
                        redactions += hits;
                        traj_blocks.push(json!({ "type": "thinking", "text": clean }));
                    }
                }
                Block::ToolCall { id, name, input } => {
                    let (clean_id, ih) = scrubber.scrub_str(id, project_opt);
                    let (clean_name, nh) = scrubber.scrub_str(name, project_opt);
                    let (clean_input, vh) = scrubber.scrub_value(input, project_opt);
                    redactions += ih + nh + vh;
                    traj_blocks.push(json!({
                        "type": "tool_call",
                        "id": clean_id,
                        "name": clean_name,
                        "input": clean_input,
                    }));
                    sft_tool_calls.push(json!({
                        "id": clean_id,
                        "type": "function",
                        "function": {
                            "name": clean_name,
                            "arguments": clean_input.to_string(),
                        }
                    }));
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } => {
                    let (clean_id, ih) = scrubber.scrub_str(call_id, project_opt);
                    redactions += ih;
                    let mut rendered_parts = Vec::new();
                    let mut text_joined = Vec::new();
                    for part in parts {
                        match part {
                            Part::Text { text } => {
                                let (clean, th) = scrubber.scrub_str(text, project_opt);
                                redactions += th;
                                rendered_parts.push(json!({ "type": "text", "text": clean }));
                                text_joined.push(clean);
                            }
                            Part::Image { .. } => {
                                rendered_parts
                                    .push(json!({ "type": "text", "text": "[image omitted]" }));
                                text_joined.push("[image omitted]".to_string());
                            }
                        }
                    }
                    traj_blocks.push(json!({
                        "type": "tool_result",
                        "call_id": clean_id,
                        "is_error": is_error,
                        "parts": rendered_parts,
                    }));
                    sft_messages.push(json!({
                        "role": "tool",
                        "tool_call_id": clean_id,
                        "is_error": is_error,
                        "content": text_joined.join("\n"),
                    }));
                }
                Block::Image { .. } => {
                    traj_blocks.push(json!({ "type": "image", "omitted": true }));
                }
                Block::Document {
                    media_type, name, ..
                } => {
                    let clean_name = name.as_deref().map(|n| {
                        let (c, h) = scrubber.scrub_str(n, project_opt);
                        redactions += h;
                        c
                    });
                    traj_blocks.push(json!({
                        "type": "document",
                        "media_type": media_type,
                        "name": clean_name,
                        "omitted": true,
                    }));
                }
                Block::Opaque { family, .. } => {
                    traj_blocks.push(json!({ "type": "opaque", "family": family }));
                }
            }
        }

        if traj_blocks.is_empty() {
            continue;
        }

        let role_str = match msg.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::System => "system",
        };
        trajectory_turns.push(json!({
            "seq": stored.seq,
            "role": role_str,
            "kind": msg.meta.kind,
            "created_ms": msg.meta.created_ms,
            "usage": msg.meta.usage,
            "blocks": traj_blocks,
        }));

        if msg.role == Role::User && msg.meta.kind != MessageKind::ToolResults {
            let content = sft_text_parts.join("\n");
            if !content.is_empty() {
                sft_messages.push(json!({
                    "role": "user",
                    "content": content,
                }));
            }
        } else if msg.role == Role::Assistant {
            let content = sft_text_parts.join("\n");
            if !content.is_empty() || !sft_tool_calls.is_empty() {
                let mut item = json!({
                    "role": "assistant",
                    "content": content,
                });
                if !sft_tool_calls.is_empty()
                    && let Some(obj) = item.as_object_mut()
                {
                    obj.insert("tool_calls".into(), json!(sft_tool_calls));
                }
                sft_messages.push(item);
            }
        } else if msg.role == Role::System && msg.meta.kind == MessageKind::BounceSummary {
            let content = sft_text_parts.join("\n");
            if !content.is_empty() {
                sft_messages.push(json!({
                    "role": "system",
                    "content": content,
                }));
            }
        }
    }

    let scrubbed_files: Vec<String> = receipt
        .files_modified
        .iter()
        .map(|p| {
            let (clean, h) = scrubber.scrub_str(p, project_opt);
            redactions += h;
            clean
        })
        .collect();
    let scrubbed_commands: Vec<Value> = receipt
        .commands
        .iter()
        .map(|cmd| {
            let (clean_cmd, h) = scrubber.scrub_str(&cmd.command, project_opt);
            redactions += h;
            json!({
                "command": clean_cmd,
                "exit_code": cmd.exit_code,
                "is_verification": cmd.is_verification,
                "is_error": cmd.is_error,
            })
        })
        .collect();

    let trajectory = json!({
        "schema": "recode.trajectory.v1",
        "id": take.id.to_string(),
        "project_id": project_id,
        "model": model_clean,
        "title": title_clean,
        "license": license,
        "created_ms": take.created_ms,
        "updated_ms": take.updated_ms,
        "message_count": kept_message_count,
        "verification": {
            "rl_grade": receipt.rl_grade,
            "verified_pass": receipt.verified_pass,
            "files_modified": scrubbed_files,
            "checks_passed": receipt.checks_passed,
            "checks_failed": receipt.checks_failed,
            "shell_fallbacks": receipt.shell_fallbacks,
            "commands": scrubbed_commands,
        },
        "tokens": tokens::of(&take.totals.usage),
        "turns": trajectory_turns,
    });

    let total_tokens = tokens::sum(take.totals.usage.input, take.totals.usage.output);
    let sft_record = json!({
        "id": take.id.to_string(),
        "model": model_clean,
        "license": license,
        "messages": sft_messages,
        "metadata": {
            "project_id": project_id,
            "created_ms": take.created_ms,
            "updated_ms": take.updated_ms,
            "message_count": kept_message_count,
            "total_tokens": total_tokens,
            "rl_grade": receipt.rl_grade,
            "verified_pass": receipt.verified_pass,
            "files_modified_count": scrubbed_files.len(),
            "checks_passed": receipt.checks_passed,
            "checks_failed": receipt.checks_failed,
        }
    });

    Ok(ConvertedRecord {
        trajectory,
        sft_record,
        message_count: kept_message_count,
        redactions,
        rl_grade: receipt.rl_grade,
    })
}

fn build_bundle_sync(
    db_path: &Path,
    pref_dir: Option<&Path>,
    vault_dir: &Path,
    only_new_override: Option<bool>,
) -> Result<BuildOutcome, Refusal> {
    let store_and_entries = if db_path.exists() {
        let store =
            Store::open(db_path).map_err(|err| format!("Failed opening trace store: {err}"))?;
        let entries = store
            .reel(&ReelQuery::default(), &ReelPage::first(MAX_REEL_TAKES))
            .map_err(|err| format!("Failed listing traces from store: {err}"))?;
        Some((store, entries))
    } else {
        None
    };

    let vault_state = state::load(vault_dir)?;
    let only_new = only_new_override.unwrap_or(vault_state.config.only_new);
    let scrubber = ScrubContext::from_env(
        vault_state.config.anonymize_paths,
        vault_state.config.scrub_pii,
    );

    let eligible: Vec<Take> = store_and_entries
        .as_ref()
        .map(|(_, entries)| {
            entries
                .iter()
                .map(|e| e.take.clone())
                .filter(|take| take.message_count > 0)
                .filter(|take| {
                    !only_new
                        || vault_state.exported_takes.get(take.id.as_str())
                            != Some(&take.updated_ms)
                })
                .collect()
        })
        .unwrap_or_default();

    let all_pairs: Vec<PreferencePair> = pref_dir
        .and_then(|dir| read_preference_pairs(dir, 2000).ok())
        .unwrap_or_default();
    let eligible_pairs: Vec<PreferencePair> = all_pairs
        .into_iter()
        .filter(|pair| !only_new || !vault_state.exported_pair_ids.contains(&pair.id))
        .collect();

    if eligible.is_empty() && eligible_pairs.is_empty() {
        return Ok(BuildOutcome::NothingNew);
    }
    state::begin_export(vault_dir, now_ms())?;

    let mut trajectories_jsonl = String::new();
    let mut sft_jsonl = String::new();
    let mut preference_jsonl = String::new();
    let mut models_seen = BTreeSet::new();
    let mut total_messages = 0usize;
    let mut total_input_tokens = Some(0);
    let mut total_output_tokens = Some(0);
    let mut total_redactions = 0usize;
    let mut verified_pass_count = 0usize;
    let mut verified_fail_count = 0usize;
    let mut unverified_count = 0usize;
    let mut exported_pairs: Vec<(String, u64)> = Vec::with_capacity(eligible.len());
    let mut exported_pref_ids: Vec<String> = Vec::with_capacity(eligible_pairs.len());

    if let Some((store, _)) = &store_and_entries {
        for take in &eligible {
            let converted =
                convert_take_to_records(store, take, &scrubber, &vault_state.config.license)?;
            let traj_line = serde_json::to_string(&converted.trajectory)
                .map_err(|err| format!("Failed serializing trajectory: {err}"))?;
            let sft_line = serde_json::to_string(&converted.sft_record)
                .map_err(|err| format!("Failed serializing SFT record: {err}"))?;
            trajectories_jsonl.push_str(&traj_line);
            trajectories_jsonl.push('\n');
            sft_jsonl.push_str(&sft_line);
            sft_jsonl.push('\n');

            if let Some(model_name) = converted.trajectory.get("model").and_then(|v| v.as_str()) {
                models_seen.insert(model_name.to_string());
            }
            match converted.rl_grade.as_str() {
                "verified_pass" => verified_pass_count += 1,
                "verified_fail" => verified_fail_count += 1,
                _ => unverified_count += 1,
            }
            total_messages += converted.message_count;
            total_input_tokens = tokens::sum(total_input_tokens, take.totals.usage.input);
            total_output_tokens = tokens::sum(total_output_tokens, take.totals.usage.output);
            total_redactions += converted.redactions;
            exported_pairs.push((take.id.to_string(), take.updated_ms));
        }
    }

    for pair in &eligible_pairs {
        let mut raw_val = serde_json::to_value(pair)
            .map_err(|err| format!("Failed serializing preference pair: {err}"))?;
        if let Some(obj) = raw_val.as_object_mut() {
            obj.insert("license".to_string(), json!(vault_state.config.license));
        }
        let (scrubbed_pair, pair_redactions) = scrubber.scrub_value(&raw_val, None);
        total_redactions += pair_redactions;
        let line = serde_json::to_string(&scrubbed_pair)
            .map_err(|err| format!("Failed encoding preference pair JSONL: {err}"))?;
        preference_jsonl.push_str(&line);
        preference_jsonl.push('\n');
        exported_pref_ids.push(pair.id.clone());
    }

    let created_ms = now_ms();
    let created_iso = format_iso_utc(created_ms);
    let models_vec: Vec<String> = models_seen.into_iter().collect();
    let verified_pass_rate = if exported_pairs.is_empty() {
        0.0
    } else {
        (verified_pass_count as f64) / (exported_pairs.len() as f64)
    };
    let pref_pair_count = exported_pref_ids.len();

    let dataset_card = format!(
        "# Recodeing Coding Agent Trace Bundle\n\n\
        - **Format:** `recode-trace-bundle@v1`\n\
        - **Generated:** `{created_iso}`\n\
        - **License:** `{license}`\n\
        - **Conversations (Traces):** {trace_count}\n\
        - **DPO / GRPO Preference Pairs:** {pref_pair_count}\n\
        - **RL Verification Grades:** {verified_pass_count} verified_pass, {verified_fail_count} verified_fail, {unverified_count} unverified\n\
        - **Total Turns / Messages:** {total_messages}\n\
        - **Input Tokens:** {input_tokens}\n\
        - **Output Tokens:** {output_tokens}\n\
        - **Models:** {models}\n\
        - **Privacy Scrubbing:** paths anonymized = `{anon}`, emails/IPs scrubbed = `{pii}`, secrets/tokens redacted (`{total_redactions}` replacements applied)\n\n\
        ## Included Files\n\n\
        1. `trajectories.jsonl` — Full turn-by-turn coding trajectories (`recode.trajectory.v1`) including verification receipts, tool calls, tool results, and token usage.\n\
        2. `sft_messages.jsonl` — OpenAI/ShareGPT-compatible chat & tool-use JSONL with `rl_grade` metadata ready for SFT/RL pipelines.\n\
        3. `preference_pairs.jsonl` — Reward-verified DPO/GRPO preference pairs (`recode.preference_pair.v1`) with `chosen` vs. `rejected` diffs, test outputs, and human verdicts.\n\
        4. `manifest.json` — Machine-readable bundle metadata, RL pass rate, and per-file SHA-256 checksums.\n",
        license = vault_state.config.license,
        trace_count = exported_pairs.len(),
        input_tokens = tokens::text(total_input_tokens),
        output_tokens = tokens::text(total_output_tokens),
        models = if models_vec.is_empty() {
            "none".to_string()
        } else {
            models_vec.join(", ")
        },
        anon = vault_state.config.anonymize_paths,
        pii = vault_state.config.scrub_pii,
    );

    let traj_bytes = trajectories_jsonl.as_bytes();
    let sft_bytes = sft_jsonl.as_bytes();
    let pref_bytes = preference_jsonl.as_bytes();
    let card_bytes = dataset_card.as_bytes();

    let manifest = json!({
        "format": "recode-trace-bundle@v1",
        "created_at_ms": created_ms,
        "created_at_iso": created_iso,
        "license": vault_state.config.license,
        "anonymize_paths": vault_state.config.anonymize_paths,
        "scrub_pii": vault_state.config.scrub_pii,
        "only_new": only_new,
        "trace_count": exported_pairs.len(),
        "preference_pair_count": pref_pair_count,
        "verified_pass_count": verified_pass_count,
        "verified_fail_count": verified_fail_count,
        "unverified_count": unverified_count,
        "verified_pass_rate": verified_pass_rate,
        "message_count": total_messages,
        "total_input_tokens": total_input_tokens,
        "total_output_tokens": total_output_tokens,
        "redactions_applied": total_redactions,
        "models": models_vec,
        "files": {
            "trajectories.jsonl": {
                "bytes": traj_bytes.len(),
                "sha256": sha256_hex(traj_bytes),
            },
            "sft_messages.jsonl": {
                "bytes": sft_bytes.len(),
                "sha256": sha256_hex(sft_bytes),
            },
            "preference_pairs.jsonl": {
                "bytes": pref_bytes.len(),
                "sha256": sha256_hex(pref_bytes),
            },
            "DATASET_CARD.md": {
                "bytes": card_bytes.len(),
                "sha256": sha256_hex(card_bytes),
            }
        }
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| format!("Failed serializing manifest: {err}"))?;

    let short_hash = &sha256_hex(&manifest_bytes)[..6];
    let filename = format!(
        "{BUNDLE_PREFIX}{}-{short_hash}{BUNDLE_SUFFIX}",
        format_compact_utc(created_ms)
    );

    fs::create_dir_all(vault_dir)
        .map_err(|err| format!("Failed creating vault directory: {err}"))?;
    let dest = vault_dir.join(&filename);
    let mut zip = ZipArchiveBuilder::new_in(created_ms, Some(vault_dir))?;
    zip.add_file("manifest.json", &manifest_bytes)?;
    zip.add_file("DATASET_CARD.md", card_bytes)?;
    zip.add_file("trajectories.jsonl", traj_bytes)?;
    zip.add_file("sft_messages.jsonl", sft_bytes)?;
    zip.add_file("preference_pairs.jsonl", pref_bytes)?;
    let size_bytes = zip.finish_to_path(&dest)?;

    let trace_count = exported_pairs.len();
    // The settings may have changed while the bundle was built, so only the export is noted.
    state::update(vault_dir, |held| {
        held.exported_takes.extend(exported_pairs);
        held.exported_pair_ids.extend(exported_pref_ids);
        held.last_export_ms = Some(created_ms);
        held.last_try_ms = None;
        held.last_bundle = Some(filename.clone());
        held.total_bundles = held.total_bundles.saturating_add(1);
        held.total_traces_exported = held
            .total_traces_exported
            .saturating_add(trace_count as u64);
        held.bundle_meta.insert(
            filename.clone(),
            StoredBundleMeta {
                trace_count,
                message_count: total_messages,
                preference_pair_count: pref_pair_count,
                created_ms,
            },
        );
    })?;

    Ok(BuildOutcome::Exported(BundleInfo {
        download_url: format!("/api/traces/vault/download/{filename}"),
        filename,
        size_bytes,
        created_ms,
        trace_count: Some(trace_count),
        message_count: Some(total_messages),
        preference_pair_count: Some(pref_pair_count),
    }))
}

fn is_valid_bundle_filename(name: &str) -> bool {
    name.starts_with(BUNDLE_PREFIX)
        && name.ends_with(BUNDLE_SUFFIX)
        && name.len() > BUNDLE_PREFIX.len() + BUNDLE_SUFFIX.len()
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn list_bundles(vault_dir: &Path, vault_state: &TraceVaultState) -> Vec<BundleInfo> {
    let Ok(read_dir) = fs::read_dir(vault_dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_valid_bundle_filename(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let stored_meta = vault_state.bundle_meta.get(&name);
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let created_ms = stored_meta.map(|m| m.created_ms).unwrap_or(modified_ms);
        items.push(BundleInfo {
            download_url: format!("/api/traces/vault/download/{name}"),
            filename: name,
            size_bytes: meta.len(),
            created_ms,
            trace_count: stored_meta.map(|m| m.trace_count),
            message_count: stored_meta.map(|m| m.message_count),
            preference_pair_count: stored_meta.map(|m| m.preference_pair_count),
        });
    }
    items.sort_by(|a, b| {
        b.created_ms
            .cmp(&a.created_ms)
            .then_with(|| b.filename.cmp(&a.filename))
    });
    items.truncate(MAX_BUNDLES_LISTED);
    items
}

fn compute_vault_snapshot(state: &Shared) -> Result<Value, Refusal> {
    let vault_dir = resolve_vault_dir(state)
        .ok_or_else(|| "No data directory available for Trace Vault.".to_string())?;
    let vault_state = state::load(&vault_dir)?;
    let bundles = list_bundles(&vault_dir, &vault_state);

    let (total_takes, pending_takes, verified_pass_takes, total_messages) = if let Some(db_path) =
        resolve_db_path(state).filter(|p| p.exists())
    {
        if let Ok(store) = Store::open(&db_path) {
            let entries = store
                .reel(&ReelQuery::default(), &ReelPage::first(MAX_REEL_TAKES))
                .unwrap_or_default();
            let non_empty: Vec<&Take> = entries
                .iter()
                .map(|e| &e.take)
                .filter(|t| t.message_count > 0)
                .collect();
            let pending = non_empty
                .iter()
                .filter(|t| vault_state.exported_takes.get(t.id.as_str()) != Some(&t.updated_ms))
                .count();
            let verified = non_empty
                .iter()
                .filter(|t| crate::project_fs::cached_take_verified_pass(&store, t))
                .count();
            let msgs: u64 = non_empty.iter().map(|t| t.message_count).sum();
            (non_empty.len(), pending, verified, msgs)
        } else {
            (0, 0, 0, 0)
        }
    } else {
        (0, 0, 0, 0)
    };

    let next_export_ms = if vault_state.config.enabled {
        let interval_ms =
            u64::from(normalize_cadence_days(vault_state.config.cadence_days)) * MS_PER_DAY;
        Some(match vault_state.last_export_ms {
            Some(last) => last.saturating_add(interval_ms),
            None => now_ms(),
        })
    } else {
        None
    };

    let (total_preference_pairs, pending_preference_pairs) =
        if let Some(pref_dir) = resolve_pref_dir(state) {
            let pairs = read_preference_pairs(&pref_dir, 2000).unwrap_or_default();
            let pending = pairs
                .iter()
                .filter(|p| !vault_state.exported_pair_ids.contains(&p.id))
                .count();
            (pairs.len(), pending)
        } else {
            (0, 0)
        };

    let stats = VaultStats {
        total_takes,
        pending_takes,
        verified_pass_takes,
        total_preference_pairs,
        pending_preference_pairs,
        total_messages,
        total_bundles: vault_state.total_bundles,
        total_traces_exported: vault_state.total_traces_exported,
        last_export_ms: vault_state.last_export_ms,
        next_export_ms,
        last_bundle: vault_state.last_bundle.clone(),
    };

    Ok(json!({
        "ok": true,
        "config": vault_state.config,
        "vault_dir": vault_dir.to_string_lossy(),
        "exporting": state.trace_vault.exporting.load(Ordering::Acquire),
        "stats": stats,
        "bundles": bundles,
    }))
}

/// Exports what is new, unless an export is running. Nobody waits for the answer, so an error is
/// logged.
async fn export_in_background(state: Arc<Shared>) {
    let (Some(db_path), Some(vault_dir)) = (resolve_db_path(&state), resolve_vault_dir(&state))
    else {
        return;
    };
    let pref_dir = resolve_pref_dir(&state);
    if state.trace_vault.exporting.swap(true, Ordering::AcqRel) {
        return;
    }
    let built = tokio::task::spawn_blocking(move || {
        build_bundle_sync(&db_path, pref_dir.as_deref(), &vault_dir, Some(true))
    })
    .await;
    state.trace_vault.exporting.store(false, Ordering::Release);
    let result = built
        .unwrap_or_else(|error| Err(Refusal::from(format!("Export task failed: {error}"))))
        .map(|_| ());
    state.trace_vault.trouble.note("trace vault", &result);
}

// ---------------------------------------------------------------------------
// Background Scheduler Hook
// ---------------------------------------------------------------------------

pub(crate) async fn tick_due_export(state: &Arc<Shared>) {
    let Some(vault_dir) = resolve_vault_dir(state) else {
        return;
    };
    let due = state::load(&vault_dir).map(|held| held.is_due(now_ms()));
    if matches!(due, Ok(true)) {
        export_in_background(state.clone()).await;
    } else {
        let result = due.map(|_| ());
        state.trace_vault.trouble.note("trace vault", &result);
    }
}

// ---------------------------------------------------------------------------
// Authenticated REST Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn get_vault_status(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    snapshot_response(&state).await
}

async fn snapshot_response(state: &Arc<Shared>) -> Response {
    let st = state.clone();
    let snapshot = tokio::task::spawn_blocking(move || compute_vault_snapshot(&st)).await;
    respond(
        state,
        snapshot
            .unwrap_or_else(|error| Err(Refusal::from(format!("Snapshot task failed: {error}")))),
    )
}

pub(crate) async fn update_vault_config(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_CONFIG_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Request body too large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<UpdateVaultConfigRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON trace vault config" }),
        );
    };
    let Some(vault_dir) = resolve_vault_dir(&state) else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "No data directory available for Trace Vault" }),
        );
    };

    let should_trigger_initial = match state::update(&vault_dir, |held| {
        let was_enabled = held.config.enabled;
        change_config(&mut held.config, req);
        held.config.enabled && (!was_enabled || held.last_export_ms.is_none())
    }) {
        Ok(should_trigger) => should_trigger,
        Err(error) => return Refusal::from(error).answer(&state),
    };

    if should_trigger_initial {
        tokio::spawn(export_in_background(state.clone()));
    }
    snapshot_response(&state).await
}

fn change_config(config: &mut TraceVaultConfig, req: UpdateVaultConfigRequest) {
    if let Some(enabled) = req.enabled {
        config.enabled = enabled;
    }
    if let Some(days) = req.cadence_days {
        config.cadence_days = normalize_cadence_days(days);
    }
    if let Some(anon) = req.anonymize_paths {
        config.anonymize_paths = anon;
    }
    if let Some(pii) = req.scrub_pii {
        config.scrub_pii = pii;
    }
    if let Some(only_new) = req.only_new {
        config.only_new = only_new;
    }
    if let Some(license) = req.license {
        config.license = normalize_license(&license);
    }
}

pub(crate) async fn export_now(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_CONFIG_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Request body too large" }),
        );
    }
    let req: ExportNowRequest = if body.is_empty() {
        ExportNowRequest::default()
    } else if let Ok(parsed) = serde_json::from_slice(&body) {
        parsed
    } else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON export request" }),
        );
    };

    let Some(vault_dir) = resolve_vault_dir(&state) else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "No data directory available for Trace Vault" }),
        );
    };
    let Some(db_path) = resolve_db_path(&state) else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "No trace database path configured" }),
        );
    };

    if state
        .trace_vault
        .exporting
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "An export is already running" }),
        );
    }

    let pref_dir = resolve_pref_dir(&state);
    let only_new_override = req.only_new;
    let build_res = tokio::task::spawn_blocking(move || {
        build_bundle_sync(&db_path, pref_dir.as_deref(), &vault_dir, only_new_override)
    })
    .await;
    state.trace_vault.exporting.store(false, Ordering::Release);

    let outcome = match build_res {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(refusal)) => return refusal.answer(&state),
        Err(err) => {
            return Refusal::from(format!("Export task failed: {err}")).answer(&state);
        }
    };

    let st = state.clone();
    let snapshot = tokio::task::spawn_blocking(move || compute_vault_snapshot(&st))
        .await
        .ok()
        .and_then(Result::ok);

    match outcome {
        BuildOutcome::Exported(bundle) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "exported": true,
                "bundle": bundle,
                "status": snapshot,
            }),
        ),
        BuildOutcome::NothingNew => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "exported": false,
                "reason": "no_new_traces",
                "status": snapshot,
            }),
        ),
    }
}

pub(crate) async fn download_bundle(
    State(state): State<Arc<Shared>>,
    AxumPath(filename): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if !is_valid_bundle_filename(&filename) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid trace bundle filename" }),
        );
    }
    let Some(vault_dir) = resolve_vault_dir(&state) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let target = vault_dir.join(&filename);
    let Ok(bytes) = tokio::fs::read(&target).await else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };

    let mut response = (StatusCode::OK, bytes).into_response();
    apply_security_headers(&mut response, &state);
    let resp_headers = response.headers_mut();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp_headers.insert(header::CONTENT_DISPOSITION, disp);
    }
    response
}

#[cfg(test)]
#[path = "trace_vault_api_tests.rs"]
mod tests;
