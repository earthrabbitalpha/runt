// SPDX-License-Identifier: GPL-3.0-or-later
//! Mach-O `LC_LOAD_DYLIB` injection (Rust port of `internal/macho`).
//!
//! Adds a single load command to a 64-bit little-endian Mach-O without
//! moving any existing offsets, reusing header padding between the end of
//! the load commands and the first section data. This replaces the macOS
//! "Injector" (`insert_dylib`), which imports `_copyfile` and therefore
//! cannot run under Rosemary.

use anyhow::{bail, Context, Result};

/// `MH_MAGIC_64`: 64-bit little-endian Mach-O magic.
const MAGIC_MH_64: u32 = 0xfeedfacf;
/// `LC_SEGMENT_64`.
const LC_SEGMENT_64: u32 = 0x19;
/// `LC_LOAD_DYLIB`.
const LC_LOAD_DYLIB: u32 = 0xc;

/// Padding reports how many bytes of header padding a Mach-O has between the
/// end of its load commands and the first section data. A new `LC_LOAD_DYLIB`
/// command needs ~88 bytes for a ~60-byte dylib path.
pub fn padding(path: &str) -> Result<u64> {
    let (data, _mode) = read_file(path)?;
    if data.len() < 32 {
        bail!("{path}: file is too short to be a Mach-O");
    }
    if u32_le(&data, 0) != MAGIC_MH_64 {
        bail!(
            "{path}: not a 64-bit little-endian Mach-O (magic=0x{:x})",
            u32_le(&data, 0)
        );
    }
    let ncmds = u32_le(&data, 16);
    let sizeofcmds = u32_le(&data, 20);

    let min_data = first_section_offset(&data, path, ncmds)?;
    let first = 32u64 + u64::from(sizeofcmds);
    if min_data <= first {
        return Ok(0);
    }
    Ok(min_data - first)
}

/// Patch injects `dylib_path` into the Mach-O at `path`. It is idempotent
/// and returns `true` when the file was modified, `false` when the dylib
/// path was already present.
pub fn patch(path: &str, dylib_path: &str) -> Result<bool> {
    let (mut data, mode) = read_file(path)?;
    if data.len() < 32 {
        bail!("{path}: file is too short to be a Mach-O");
    }
    if dylib_path.is_empty() || contains_bytes(&data, dylib_path.as_bytes()) {
        return Ok(false);
    }

    if u32_le(&data, 0) != MAGIC_MH_64 {
        bail!(
            "{path}: not a 64-bit little-endian Mach-O (magic=0x{:x})",
            u32_le(&data, 0)
        );
    }
    let ncmds = u32_le(&data, 16);
    let sizeofcmds = u32_le(&data, 20);

    let min_data = first_section_offset(&data, path, ncmds)?;

    let first = 32u64 + u64::from(sizeofcmds);
    if min_data <= first {
        bail!(
            "{path}: no room for a new load command (commands end at {first}, first data at {min_data})"
        );
    }

    let cmd_size = align8(24 + dylib_path.len() + 1) as u64;
    let slack = min_data - first;
    if cmd_size > slack {
        bail!("{path}: not enough header padding: need {cmd_size} bytes, have {slack}");
    }

    put_u32_le(&mut data, 16, ncmds.wrapping_add(1));
    put_u32_le(&mut data, 20, sizeofcmds.wrapping_add(cmd_size as u32));

    let pos = first as usize;
    put_u32_le(&mut data, pos, LC_LOAD_DYLIB);
    put_u32_le(&mut data, pos + 4, cmd_size as u32);
    put_u32_le(&mut data, pos + 8, 24); // name offset
    put_u32_le(&mut data, pos + 12, 0); // timestamp
    put_u32_le(&mut data, pos + 16, 0); // current version
    put_u32_le(&mut data, pos + 20, 0); // compatibility version
    let name_start = pos + 24;
    data[name_start..name_start + dylib_path.len()].copy_from_slice(dylib_path.as_bytes());
    // The remaining bytes of the command stay as they were (padding).

    std::fs::write(path, &data).with_context(|| format!("write {path}"))?;
    std::fs::set_permissions(path, mode).with_context(|| format!("write {path}"))?;
    Ok(true)
}

fn read_file(path: &str) -> Result<(Vec<u8>, std::fs::Permissions)> {
    let info = std::fs::metadata(path).with_context(|| format!("read {path}"))?;
    let data = std::fs::read(path).with_context(|| format!("read {path}"))?;
    Ok((data, info.permissions()))
}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

fn u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn u64_le(data: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        data[off],
        data[off + 1],
        data[off + 2],
        data[off + 3],
        data[off + 4],
        data[off + 5],
        data[off + 6],
        data[off + 7],
    ])
}

fn put_u32_le(data: &mut [u8], off: usize, value: u32) {
    data[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

fn contains_bytes(data: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > data.len() {
        return false;
    }
    data.windows(needle.len()).any(|w| w == needle)
}

/// first_section_offset walks the load commands and returns the smallest
/// non-empty section file offset. Bytes between the end of the load commands
/// and that offset are header padding.
fn first_section_offset(data: &[u8], path: &str, ncmds: u32) -> Result<u64> {
    let mut off: u32 = 32;
    let mut min_data: u64 = 0;
    for i in 0..ncmds {
        if u64::from(off) + 8 > data.len() as u64 {
            bail!("{path}: load command {i} is out of bounds");
        }
        let cmd = u32_le(data, off as usize);
        let size = u32_le(data, off as usize + 4);
        if size < 8 {
            bail!("{path}: load command {i} has invalid size {size}");
        }
        if cmd == LC_SEGMENT_64 {
            if u64::from(off) + 72 > data.len() as u64 {
                bail!("{path}: segment command is out of bounds");
            }
            let nsects = u32_le(data, off as usize + 64);
            let sect_base = off + 72;
            for j in 0..nsects {
                let base = u64::from(sect_base) + u64::from(j) * 80;
                if base + 80 > data.len() as u64 {
                    bail!("{path}: section header is out of bounds");
                }
                let base = base as usize;
                let fileoff = u32_le(data, base + 48);
                let filesize = u64_le(data, base + 40);
                if fileoff > 0 && filesize > 0 {
                    let fileoff = u64::from(fileoff);
                    if min_data == 0 || fileoff < min_data {
                        min_data = fileoff;
                    }
                }
            }
        }
        off = off.wrapping_add(size);
    }
    Ok(min_data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("runt-macho-test-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn build_synthetic(first_data: u64) -> Vec<u8> {
        let mut data = vec![0u8; 5000];
        put_u32_le(&mut data, 0, MAGIC_MH_64);
        put_u32_le(&mut data, 4, 0x0100_0007); // CPU_TYPE_X86_64
        put_u32_le(&mut data, 12, 2); // MH_EXECUTE
        put_u32_le(&mut data, 16, 1); // ncmds
        put_u32_le(&mut data, 20, 152); // sizeofcmds

        // LC_SEGMENT_64 with one section.
        put_u32_le(&mut data, 32, LC_SEGMENT_64);
        put_u32_le(&mut data, 36, 152);
        put_u32_le(&mut data, 32 + 64, 1); // nsects
        let section = 32 + 72;
        data[section + 40..section + 48].copy_from_slice(&1u64.to_le_bytes()); // filesize
        put_u32_le(&mut data, section + 48, first_data as u32); // fileoff
        data
    }

    fn write_mode_755(path: &std::path::Path, data: &[u8]) {
        std::fs::write(path, data).expect("write synthetic");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod synthetic");
    }

    #[test]
    fn test_patch_adds_load_command() {
        let dir = temp_dir("patch");
        let path = dir.join("libmimalloc.3.dylib");
        let path_str = path.to_str().expect("utf8 path");
        write_mode_755(&path, &build_synthetic(4096));

        let lib = "/Applications/Roblox.app/Contents/Resources/libOpiumware.dylib";
        let changed = patch(path_str, lib).expect("Patch");
        assert!(changed, "Patch reported no change");

        let patched = std::fs::read(&path).expect("read patched");
        assert_eq!(u32_le(&patched, 16), 2, "ncmds");
        let want_size = 152u32 + align8(24 + lib.len() + 1) as u32;
        assert_eq!(u32_le(&patched, 20), want_size, "sizeofcmds");
        assert!(
            contains_bytes(&patched, lib.as_bytes()),
            "patched file does not contain the library path"
        );
        let cmd_off = 32 + 152;
        assert_eq!(u32_le(&patched, cmd_off), LC_LOAD_DYLIB, "new command");

        let again = patch(path_str, lib).expect("second Patch");
        assert!(!again, "Patch is not idempotent");
    }

    #[test]
    fn test_patch_rejects_full_header() {
        let dir = temp_dir("full");
        let path = dir.join("full.dylib");
        // Data begins at 184, exactly where the load commands end.
        write_mode_755(&path, &build_synthetic(184));
        let err = patch(
            path.to_str().expect("utf8 path"),
            "/Applications/Roblox.app/Contents/Resources/libOpiumware.dylib",
        );
        assert!(err.is_err(), "expected an error when no header padding");
    }

    #[test]
    fn test_padding() {
        let dir = temp_dir("padding");
        let path = dir.join("libmimalloc.3.dylib");
        write_mode_755(&path, &build_synthetic(4096));
        let got = padding(path.to_str().expect("utf8 path")).expect("Padding");
        assert_eq!(got, 4096 - 184);

        let full = dir.join("full.dylib");
        write_mode_755(&full, &build_synthetic(184));
        let got = padding(full.to_str().expect("utf8 path")).expect("Padding(full)");
        assert_eq!(got, 0);

        let missing = dir.join("missing.dylib");
        assert!(
            padding(missing.to_str().expect("utf8 path")).is_err(),
            "expected an error for a missing file"
        );
    }

    #[test]
    fn test_padding_rejects_non_macho() {
        let dir = temp_dir("nonmacho");
        let path = dir.join("not-a-macho");
        write_mode_755(&path, b"hello");
        assert!(
            padding(path.to_str().expect("utf8 path")).is_err(),
            "expected an error for a non-Mach-O file"
        );
    }
}
