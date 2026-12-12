// SPDX-License-Identifier: GPL-3.0-or-later
//! Fetch, verify and unpack payloads. Port of the Go `download` package:
//! only the standard library plus `ureq`/`zip`/`sha2`, so Runt needs no
//! curl, unzip, python or 7z at runtime.

use anyhow::{anyhow, bail, Result};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

/// User-Agent sent on every request, matching the Go client.
pub const USER_AGENT: &str = "Runt installer";

static AGENT: OnceLock<ureq::Agent> = OnceLock::new();

/// Shared HTTP client. Timeouts mirror the Go transport: 30s to connect
/// (including the TLS handshake, which ureq counts as part of connecting),
/// 60s waiting for response headers, idle connections kept 90s. There is
/// deliberately no total body timeout, so a slow but healthy download is
/// not aborted part-way through.
fn agent() -> &'static ureq::Agent {
    AGENT.get_or_init(|| {
        ureq::Agent::new_with_config(
            ureq::config::Config::builder()
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(30)))
                .timeout_recv_response(Some(Duration::from_secs(60)))
                .max_idle_connections(10)
                .max_idle_age(Duration::from_secs(90))
                .build(),
        )
    })
}

fn status_display(code: u16) -> String {
    ureq::http::StatusCode::from_u16(code)
        .map(|s| s.to_string())
        .unwrap_or_else(|_| code.to_string())
}

/// Fetch `raw_url` to `dest`. When `expected_sha` is non-empty the file is
/// verified against it and a mismatch is returned as an error; the
/// previously published file (if any) is left untouched in that case.
pub fn fetch(raw_url: &str, dest: &str, expected_sha: &str, label: &str) -> Result<()> {
    let label = if label.is_empty() {
        Path::new(dest)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| dest.to_string())
    } else {
        label.to_string()
    };

    let parent = parent_or_dot(Path::new(dest));
    mkdir_all_mode(&parent, 0o755).map_err(|e| anyhow!("create download directory: {e}"))?;

    if raw_url.starts_with("file://") || is_local_path(raw_url) {
        let path = local_path(raw_url)?;
        let mut input = File::open(&path).map_err(|e| anyhow!("copy {label}: {e}"))?;
        write_temp(dest, &mut input, expected_sha, &label)
            .map_err(|e| anyhow!("copy {label}: {e}"))?;
        return Ok(());
    }

    let mut response = match agent().get(raw_url).header("User-Agent", USER_AGENT).call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(code)) => {
            bail!("download {label}: HTTP {}", status_display(code))
        }
        Err(e @ ureq::Error::BadUri(_)) => {
            // ureq reports URI problems from call(); the Go client built
            // the request up front and reported those separately.
            return Err(anyhow!("build request for {label}: {e}"));
        }
        Err(e) => return Err(anyhow!("download {label}: {e}")),
    };

    let status = response.status();
    if !(200..300).contains(&status.as_u16()) {
        bail!("download {label}: HTTP {status}");
    }

    let mut reader = response.body_mut().as_reader();
    write_temp(dest, &mut reader, expected_sha, &label)
        .map_err(|e| anyhow!("download {label}: {e}"))?;
    Ok(())
}

/// GET `url` with the Runt User-Agent and return at most `limit` bytes of
/// the body as text (truncating, like Go's `io.LimitReader`). Non-2xx
/// responses are an error naming the status.
pub fn get_text(url: &str, limit: usize) -> Result<String> {
    let mut response = http_get(url)?;
    let status = response.status();
    if !(200..300).contains(&status.as_u16()) {
        bail!("{url}: HTTP {status}");
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit as u64)
        .read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// GET `url` with the Runt User-Agent and return the whole body. Non-2xx
/// responses are an error naming the status.
pub fn get_bytes(url: &str) -> Result<Vec<u8>> {
    let mut response = http_get(url)?;
    let status = response.status();
    if !(200..300).contains(&status.as_u16()) {
        bail!("{url}: HTTP {status}");
    }
    let mut bytes = Vec::new();
    response.body_mut().as_reader().read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn http_get(url: &str) -> Result<ureq::http::Response<ureq::Body>> {
    match agent().get(url).header("User-Agent", USER_AGENT).call() {
        Ok(response) => Ok(response),
        Err(ureq::Error::StatusCode(code)) => Err(anyhow!("{url}: HTTP {}", status_display(code))),
        Err(e) => Err(anyhow!("{e}")),
    }
}

fn parent_or_dot(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn mkdir_all_mode(path: &Path, mode: u32) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(mode);
    builder.recursive(true).create(path)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn random_suffix() -> String {
    // Prefer kernel randomness; fall back to time/pid/counter so the name
    // is still unique and unguessable enough not to collide with a planted
    // symlink under create_new.
    let mut buf = [0u8; 8];
    if let Ok(mut f) = File::open("/dev/urandom") {
        if f.read_exact(&mut buf).is_ok() {
            return hex_lower(&buf);
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_nanos() & 0xffff_ffff_ffff_ffff) as u64)
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mixed =
        nanos ^ ((std::process::id() as u64) << 32) ^ counter.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    format!("{mixed:016x}")
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn create_temp_file(dir: &Path, base: &str) -> Result<(File, PathBuf)> {
    for _ in 0..100 {
        let path = dir.join(format!(".{base}.part-{}", random_suffix()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(anyhow!("create temporary download: {e}")),
        }
    }
    Err(anyhow!("create temporary download: too many attempts"))
}

fn write_temp(dest: &str, src: &mut dyn Read, expected_sha: &str, label: &str) -> Result<()> {
    let dest_path = Path::new(dest);
    let dir = parent_or_dot(dest_path);
    let base = dest_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| dest.to_string());
    let (mut file, tmp) = create_temp_file(&dir, &base)?;

    if let Err(e) = io::copy(src, &mut file) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(anyhow!("{e}"));
    }
    drop(file);

    if let Err(e) = verify(&tmp, expected_sha, label) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // Keep the published download private too; callers that execute a
    // payload explicitly set its required executable mode.
    if let Err(e) = fs::rename(&tmp, dest_path) {
        let _ = fs::remove_file(&tmp);
        return Err(anyhow!("finish download: {e}"));
    }
    Ok(())
}

/// Return the lowercase hex SHA-256 digest of `path`.
pub fn sha256_file(path: &str) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn verify(path: &Path, expected: &str, label: &str) -> Result<()> {
    if expected.is_empty() {
        return Ok(());
    }
    let path_str = path.to_string_lossy();
    let actual = sha256_file(&path_str).map_err(|e| anyhow!("checksum {label}: {e}"))?;
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("checksum mismatch for {label}\n  expected: {expected}\n  actual:   {actual}");
    }
    Ok(())
}

struct SymlinkEntry {
    target: PathBuf,
    link: String,
    name: String,
}

/// Unpack `src` into an empty `dest`. Guards against path traversal,
/// preserves executable bits and in-tree symlinks, and never writes
/// through an archive-created symlink. Port of Go's `ExtractZip`.
pub fn extract_zip(src: &str, dest: &str) -> Result<()> {
    let base = Path::new(src)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| src.to_string());
    let file = File::open(src).map_err(|e| anyhow!("open archive {base}: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| anyhow!("open archive {base}: {e}"))?;

    let dest_abs =
        std::path::absolute(dest).map_err(|e| anyhow!("resolve extraction directory: {e}"))?;
    mkdir_all_mode(&dest_abs, 0o755).map_err(|e| anyhow!("create extraction directory: {e}"))?;

    let info = fs::symlink_metadata(&dest_abs)
        .map_err(|e| anyhow!("inspect extraction directory: {e}"))?;
    if !info.is_dir() || info.file_type().is_symlink() {
        bail!(
            "extraction destination is not a real directory: {}",
            dest_abs.display()
        );
    }
    let mut existing =
        fs::read_dir(&dest_abs).map_err(|e| anyhow!("read extraction directory: {e}"))?;
    if existing.next().is_some() {
        bail!(
            "extraction destination is not empty: {}",
            dest_abs.display()
        );
    }

    // ZipArchive indexes entries by name, which hides duplicates from
    // by_index; Go's reader keeps every entry. Scan the central
    // directory directly so duplicates are still rejected. Best-effort:
    // zip64 or malformed-directory archives skip the scan here and are
    // handled by ZipArchive below.
    if let Some(duplicate) = find_duplicate_entry(src) {
        bail!("duplicate archive entry: {duplicate}");
    }

    let mut symlinks: Vec<SymlinkEntry> = Vec::new();
    let mut symlink_names: HashSet<String> = HashSet::new();
    let mut names: HashSet<String> = HashSet::new();

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| anyhow!("open archive {base}: {e}"))?;
        let entry_name = entry.name().to_string();
        let is_dir = entry.is_dir();
        let archive_name_owned;
        let archive_name: &str = if is_dir {
            archive_name_owned = entry_name
                .strip_suffix('/')
                .unwrap_or(&entry_name)
                .to_string();
            &archive_name_owned
        } else {
            &entry_name
        };

        if archive_name.is_empty()
            || archive_name.contains('\0')
            || archive_name.starts_with('/')
            || clean_path(archive_name) != archive_name
            || archive_name == ".."
            || archive_name.starts_with("../")
        {
            bail!("archive entry escapes destination: {entry_name}");
        }
        if !names.insert(archive_name.to_string()) {
            bail!("duplicate archive entry: {entry_name}");
        }

        let target = dest_abs.join(archive_name);
        if !target.starts_with(&dest_abs) {
            bail!("archive entry escapes destination: {entry_name}");
        }

        let mode = entry.unix_mode().unwrap_or(0);
        if is_dir {
            let dir_mode = (mode & 0o777) | 0o755;
            mkdir_all_mode(&target, dir_mode)
                .map_err(|e| anyhow!("create archive directory {entry_name}: {e}"))?;
        } else if mode & 0o170000 == 0o120000 {
            // Symlink: read the target now, create the link only after
            // every regular entry has been written.
            let mut link_bytes = Vec::new();
            let read_result = entry
                .by_ref()
                .take((1 << 20) + 1)
                .read_to_end(&mut link_bytes);
            if let Err(e) = read_result {
                bail!("read archive symlink {entry_name}: {e}");
            }
            if link_bytes.len() > (1 << 20) {
                bail!("archive symlink target is too long: {entry_name}");
            }
            let link_name = String::from_utf8_lossy(&link_bytes).into_owned();
            let resolved = slash_join(&slash_dir(archive_name), &link_name);
            if link_name.is_empty()
                || link_name.starts_with('/')
                || resolved == ".."
                || resolved.starts_with("../")
            {
                bail!("archive symlink escapes destination: {entry_name} -> {link_name}");
            }
            symlink_names.insert(archive_name.to_string());
            symlinks.push(SymlinkEntry {
                target,
                link: link_name,
                name: archive_name.to_string(),
            });
        } else {
            let parent = target.parent().unwrap_or(&dest_abs).to_path_buf();
            mkdir_all_mode(&parent, 0o755)
                .map_err(|e| anyhow!("create parent for {entry_name}: {e}"))?;
            let mut perm = mode & 0o777;
            if perm == 0 {
                perm = 0o644;
            }
            extract_file(&mut entry, &target, perm)
                .map_err(|e| anyhow!("extract {entry_name}: {e}"))?;
        }
    }

    // Create links only after regular entries are written. Otherwise an
    // archive can route a later file through a symlink and overwrite a
    // host path.
    for entry in &symlinks {
        let mut parent = slash_dir(&entry.name);
        loop {
            if parent == "." {
                break;
            }
            if symlink_names.contains(&parent) {
                bail!("archive symlink has a symlink parent: {}", entry.name);
            }
            let next = slash_dir(&parent);
            if next == parent {
                break;
            }
            parent = next;
        }
        let parent = entry.target.parent().unwrap_or(&dest_abs);
        mkdir_all_mode(parent, 0o755)
            .map_err(|e| anyhow!("create parent for symlink {}: {e}", entry.name))?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&entry.link, &entry.target)
            .map_err(|e| anyhow!("create archive symlink {}: {e}", entry.name))?;
        #[cfg(not(unix))]
        bail!("symlinks are not supported on this platform");
    }
    Ok(())
}

/// Scan the zip central directory for a repeated entry name (after the
/// same trailing-slash trim `extract_zip` applies to directories),
/// returning the raw name of the first repeat. Returns `None` when
/// there is no duplicate, the archive uses zip64 end records, or the
/// directory cannot be located — in those cases ZipArchive remains the
/// authority on validity.
fn find_duplicate_entry(src: &str) -> Option<String> {
    use std::io::{Seek, SeekFrom};

    fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
        bytes
            .get(offset..offset + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
        bytes
            .get(offset..offset + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    let mut file = File::open(src).ok()?;
    let len = file.metadata().ok()?.len();
    if len < 22 {
        return None;
    }
    // Locate the end-of-central-directory record in the tail.
    let tail_len = len.min(22 + 65_536) as usize;
    let tail_start = len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).ok()?;

    let mut eocd: Option<usize> = None;
    if tail_len >= 22 {
        let mut pos = tail_len - 22;
        loop {
            if tail[pos..pos + 4] == *b"PK\x05\x06" {
                let comment_len = u16_at(&tail, pos + 20).unwrap_or(0) as usize;
                if pos + 22 + comment_len == tail_len {
                    eocd = Some(pos);
                    break;
                }
            }
            if pos == 0 {
                break;
            }
            pos -= 1;
        }
    }
    let eocd = eocd?;
    let total_entries = u16_at(&tail, eocd + 10)?;
    let cd_size = u32_at(&tail, eocd + 12)?;
    let cd_offset = u32_at(&tail, eocd + 16)?;
    // Zip64 end records saturate these fields; skip the scan then.
    if total_entries == 0xffff || cd_size == 0xffff_ffff || cd_offset == 0xffff_ffff {
        return None;
    }
    if cd_size as u64 > len {
        return None;
    }
    let eocd_abs = tail_start + eocd as u64;
    let candidates = [
        u64::from(cd_offset),
        eocd_abs.saturating_sub(u64::from(cd_size)),
    ];
    let mut cd: Option<Vec<u8>> = None;
    for candidate in candidates {
        if candidate + u64::from(cd_size) > len {
            continue;
        }
        if file.seek(SeekFrom::Start(candidate)).is_err() {
            continue;
        }
        let mut bytes = vec![0u8; cd_size as usize];
        if file.read_exact(&mut bytes).is_err() {
            continue;
        }
        if bytes.is_empty() || bytes[..4] == *b"PK\x01\x02" {
            cd = Some(bytes);
            break;
        }
    }
    let cd = cd?;

    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut offset = 0usize;
    while offset + 46 <= cd.len() {
        if cd[offset..offset + 4] != *b"PK\x01\x02" {
            return None;
        }
        let name_len = u16_at(&cd, offset + 28)? as usize;
        let extra_len = u16_at(&cd, offset + 30)? as usize;
        let comment_len = u16_at(&cd, offset + 32)? as usize;
        let name_start = offset + 46;
        let name_end = name_start.checked_add(name_len)?;
        let next = name_end.checked_add(extra_len)?.checked_add(comment_len)?;
        if next > cd.len() {
            return None;
        }
        let raw_name = &cd[name_start..name_end];
        // Same trim extract_zip applies to directory entries.
        let key: &[u8] = if raw_name.last() == Some(&b'/') {
            &raw_name[..raw_name.len() - 1]
        } else {
            raw_name
        };
        if !seen.insert(key.to_vec()) {
            return Some(String::from_utf8_lossy(raw_name).into_owned());
        }
        offset = next;
    }
    None
}

fn extract_file(reader: &mut dyn Read, target: &Path, perm: u32) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(perm);
    let mut out = options.open(target)?;
    io::copy(reader, &mut out)?;
    drop(out);
    // Some archives lose the executable bit; make sure it survives an
    // unzip round trip.
    #[cfg(unix)]
    fs::set_permissions(target, fs::Permissions::from_mode(perm))?;
    Ok(())
}

/// Go `path.Clean` for slash-separated paths.
fn clean_path(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let rooted = path.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if let Some(last) = out.last() {
                    if *last != ".." {
                        out.pop();
                        continue;
                    }
                }
                if !rooted {
                    out.push("..");
                }
            }
            _ => out.push(component),
        }
    }
    let joined = out.join("/");
    if rooted {
        if joined.is_empty() {
            "/".to_string()
        } else {
            format!("/{joined}")
        }
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Go `path.Dir` for slash-separated paths.
fn slash_dir(path: &str) -> String {
    match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => path[..i].to_string(),
        None => ".".to_string(),
    }
}

/// Go `path.Join` for two slash-separated elements.
fn slash_join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return clean_path(b);
    }
    if b.is_empty() {
        return clean_path(a);
    }
    clean_path(&format!("{a}/{b}"))
}

fn is_local_path(raw: &str) -> bool {
    if raw.contains("://") {
        return false;
    }
    fs::metadata(raw).is_ok()
}

fn local_path(raw: &str) -> Result<String> {
    // Go url.Parse(raw).Path: strip scheme/authority and percent-decode.
    if let Some(rest) = raw.strip_prefix("file://") {
        // file:///abs keeps its leading slash; file://host/abs drops the
        // host and keeps the absolute path after it (Go url.Parse.Path).
        let path_part = if rest.starts_with('/') {
            rest.to_string()
        } else {
            match rest.find('/') {
                Some(i) => rest[i..].to_string(),
                None => String::new(),
            }
        };
        Ok(percent_decode(&path_part))
    } else {
        Ok(raw.to_string())
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = if bytes[i] == b'%' && i + 2 < bytes.len() {
            match (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                (Some(hi), Some(lo)) => Some((hi << 4) | lo),
                _ => None,
            }
        } else {
            None
        };
        if let Some(byte) = decoded {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::MetadataExt;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> TestDir {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = format!(
                "runt-test-{}-{}-{}-{}",
                tag,
                std::process::id(),
                random_suffix(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(unique);
            fs::create_dir_all(&path).unwrap();
            TestDir(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn join(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_zip(path: &Path, entries: &[(&str, &str, u32)]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        for (name, body, mode) in entries {
            let options = SimpleFileOptions::default().unix_permissions(*mode);
            writer.start_file(*name, options).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xffff_ffff;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        crc ^ 0xffff_ffff
    }

    /// Hand-build a stored zip. The zip writer refuses duplicate names,
    /// so the duplicate-entry fixture has to be assembled manually.
    fn write_raw_zip(path: &Path, entries: &[(&str, &[u8])]) {
        fn put_u16(out: &mut Vec<u8>, value: u16) {
            out.extend_from_slice(&value.to_le_bytes());
        }
        fn put_u32(out: &mut Vec<u8>, value: u32) {
            out.extend_from_slice(&value.to_le_bytes());
        }
        let mut out: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for (name, body) in entries {
            let crc = crc32_ieee(body);
            let offset = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            put_u16(&mut out, 20);
            put_u16(&mut out, 0);
            put_u16(&mut out, 0);
            put_u16(&mut out, 0);
            put_u16(&mut out, 0);
            put_u32(&mut out, crc);
            put_u32(&mut out, body.len() as u32);
            put_u32(&mut out, body.len() as u32);
            put_u16(&mut out, name.len() as u16);
            put_u16(&mut out, 0);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(body);

            central.extend_from_slice(b"PK\x01\x02");
            put_u16(&mut central, 20 | (3 << 8));
            put_u16(&mut central, 20);
            put_u16(&mut central, 0);
            put_u16(&mut central, 0);
            put_u16(&mut central, 0);
            put_u16(&mut central, 0);
            put_u32(&mut central, crc);
            put_u32(&mut central, body.len() as u32);
            put_u32(&mut central, body.len() as u32);
            put_u16(&mut central, name.len() as u16);
            put_u16(&mut central, 0);
            put_u16(&mut central, 0);
            put_u16(&mut central, 0);
            put_u16(&mut central, 0);
            put_u32(&mut central, (0o100644u32) << 16);
            put_u32(&mut central, offset);
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        put_u16(&mut out, 0);
        put_u16(&mut out, 0);
        put_u16(&mut out, entries.len() as u16);
        put_u16(&mut out, entries.len() as u16);
        put_u32(&mut out, cd_size);
        put_u32(&mut out, cd_offset);
        put_u16(&mut out, 0);
        fs::write(path, out).unwrap();
    }

    fn write_zip_symlink(path: &Path, entries: &[(&str, &str, u32)], links: &[(&str, &str)]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        for (name, body, mode) in entries {
            let options = SimpleFileOptions::default().unix_permissions(*mode);
            writer.start_file(*name, options).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        for (name, target) in links {
            writer
                .add_symlink(*name, *target, SimpleFileOptions::default())
                .unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn extract_zip_basic() {
        let dir = TestDir::new("extract");
        let archive = dir.join("payload.zip");
        write_zip(
            &archive,
            &[
                ("Payload.app/Contents/MacOS/binary", "hello", 0o755),
                ("Payload.app/Contents/Info.plist", "plist", 0o644),
            ],
        );
        let dest = dir.join("out");
        extract_zip(&archive.to_string_lossy(), &dest.to_string_lossy()).unwrap();
        let body = fs::read_to_string(dest.join("Payload.app/Contents/MacOS/binary")).unwrap();
        assert_eq!(body, "hello");
    }

    #[test]
    fn extract_zip_preserves_in_tree_symlinks() {
        let dir = TestDir::new("symlink-ok");
        let archive = dir.join("payload.zip");
        write_zip_symlink(
            &archive,
            &[("Framework/Versions/A/binary", "hello", 0o755)],
            &[("Framework/Versions/Current", "A")],
        );
        let dest = dir.join("out");
        extract_zip(&archive.to_string_lossy(), &dest.to_string_lossy()).unwrap();
        let body = fs::read_to_string(dest.join("Framework/Versions/Current/binary")).unwrap();
        assert_eq!(body, "hello");
        let meta = fs::symlink_metadata(dest.join("Framework/Versions/Current")).unwrap();
        assert!(meta.file_type().is_symlink());
    }

    #[test]
    fn extract_zip_rejects_symlink_escape() {
        let dir = TestDir::new("symlink-escape");
        let archive = dir.join("payload.zip");
        write_zip_symlink(
            &archive,
            &[("pivot/marker", "must not be written", 0o644)],
            &[("pivot", "../outside")],
        );
        // Rebuild in Go-test order (symlink first) via a second archive:
        // order matters for the early bail, so construct it directly.
        let file = File::create(&archive).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .add_symlink("pivot", "../outside", SimpleFileOptions::default())
            .unwrap();
        writer
            .start_file(
                "pivot/marker",
                SimpleFileOptions::default().unix_permissions(0o644),
            )
            .unwrap();
        writer.write_all(b"must not be written").unwrap();
        writer.finish().unwrap();

        let dest = dir.join("out");
        assert!(
            extract_zip(&archive.to_string_lossy(), &dest.to_string_lossy(),).is_err(),
            "expected an archive symlink escape to be rejected"
        );
        assert!(
            !dir.join("outside/marker").exists(),
            "outside marker was written"
        );
    }

    #[test]
    fn extract_zip_rejects_path_traversal() {
        for name in ["../escape", "a/../../escape", "/absolute"] {
            let dir = TestDir::new("traversal");
            let archive = dir.join("payload.zip");
            write_zip(&archive, &[(name, "must not be written", 0o644)]);
            let dest = dir.join("out");
            assert!(
                extract_zip(&archive.to_string_lossy(), &dest.to_string_lossy(),).is_err(),
                "expected traversal entry {name} to be rejected"
            );
            assert!(!dir.join("escape").exists());
        }
    }

    #[test]
    fn extract_zip_requires_empty_destination() {
        let dir = TestDir::new("nonempty");
        let archive = dir.join("payload.zip");
        write_zip(&archive, &[("file", "payload", 0o644)]);
        let dest = dir.join("out");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("existing"), "keep").unwrap();
        assert!(
            extract_zip(&archive.to_string_lossy(), &dest.to_string_lossy(),).is_err(),
            "expected a non-empty destination to be rejected"
        );
    }

    #[test]
    fn extract_zip_rejects_duplicate_entry() {
        let dir = TestDir::new("duplicate");
        let archive = dir.join("payload.zip");
        write_raw_zip(&archive, &[("file", b"one"), ("file", b"two")]);
        let dest = dir.join("out");
        let err = extract_zip(&archive.to_string_lossy(), &dest.to_string_lossy()).unwrap_err();
        assert!(
            err.to_string().contains("duplicate archive entry"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn extract_zip_preserves_executable_bit() {
        let dir = TestDir::new("execbit");
        let archive = dir.join("payload.zip");
        write_zip(&archive, &[("tool", "x", 0o755), ("data", "y", 0o644)]);
        let dest = dir.join("out");
        extract_zip(&archive.to_string_lossy(), &dest.to_string_lossy()).unwrap();
        let tool_mode = fs::metadata(dest.join("tool")).unwrap().mode() & 0o777;
        let data_mode = fs::metadata(dest.join("data")).unwrap().mode() & 0o777;
        assert_eq!(tool_mode, 0o755);
        assert_eq!(data_mode, 0o644);
    }

    #[test]
    fn fetch_local_file_and_checksum() {
        let dir = TestDir::new("fetch-local");
        let src = dir.join("source.bin");
        fs::write(&src, "payload").unwrap();
        let dest = dir.join("dest.bin");
        let dest_str = dest.to_string_lossy().into_owned();
        let src_url = format!("file://{}", src.to_string_lossy());

        fetch(&src_url, &dest_str, "", "test").unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "payload");

        let sum = sha256_file(&dest_str).unwrap();
        fetch(&src_url, &dest_str, &sum, "test").unwrap();

        fs::write(&dest, "keep").unwrap();
        assert!(fetch(&src_url, &dest_str, "deadbeef", "test").is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "keep");
    }

    #[test]
    fn fetch_http_checksum_does_not_publish_rejected_content() {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = io::BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nuntrusted")
                .unwrap();
            stream.flush().unwrap();
        });

        let dir = TestDir::new("fetch-http");
        let dest = dir.join("payload.bin");
        fs::write(&dest, "keep").unwrap();
        let dest_str = dest.to_string_lossy().into_owned();
        let url = format!("http://{addr}/payload");
        let result = fetch(&url, &dest_str, "deadbeef", "payload");
        server.join().unwrap();
        assert!(result.is_err(), "expected a checksum mismatch");
        assert_eq!(fs::read_to_string(&dest).unwrap(), "keep");

        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".payload.bin.part-")
            })
            .collect();
        assert!(leftovers.is_empty(), "temporary download not cleaned up");
    }

    #[test]
    fn fetch_does_not_follow_predictable_part_symlink() {
        let dir = TestDir::new("fetch-symlink");
        let src = dir.join("source.bin");
        fs::write(&src, "download").unwrap();
        let dest = dir.join("payload.bin");
        let other = dir.join("important");
        fs::write(&other, "keep").unwrap();
        std::os::unix::fs::symlink(&other, format!("{}.part", dest.to_string_lossy())).unwrap();

        // Plain local path (no file://) exercises the isLocalPath branch.
        fetch(
            &src.to_string_lossy(),
            &dest.to_string_lossy(),
            "",
            "payload",
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
    }

    #[test]
    fn clean_path_matches_go() {
        assert_eq!(clean_path(""), ".");
        assert_eq!(clean_path("a//b"), "a/b");
        assert_eq!(clean_path("a/./b"), "a/b");
        assert_eq!(clean_path("./a"), "a");
        assert_eq!(clean_path("a/../b"), "b");
        assert_eq!(clean_path("../a"), "../a");
        assert_eq!(clean_path("a/../../b"), "../b");
        assert_eq!(clean_path("/a/../b"), "/b");
        assert_eq!(clean_path("/"), "/");
        assert_eq!(clean_path(".."), "..");
        assert_eq!(slash_dir("a/b/c"), "a/b");
        assert_eq!(slash_dir("c"), ".");
        assert_eq!(slash_dir("/c"), "/");
    }
}
