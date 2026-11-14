//! Minimal, strict ustar reader for source bundles. Only regular files and
//! directories are accepted; anything that could escape the destination
//! (absolute paths, `..`, links, devices) rejects the whole archive.
use anyhow::{bail, Context, Result};
use std::path::{Component, Path};

fn octal(b: &[u8]) -> Result<u64> {
    let s = std::str::from_utf8(b)?.trim_matches(|c| c == '\0' || c == ' ');
    if s.is_empty() {
        return Ok(0);
    }
    Ok(u64::from_str_radix(s, 8).context("bad octal field")?)
}

fn cstr(b: &[u8]) -> Result<String> {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    Ok(std::str::from_utf8(&b[..end])?.to_string())
}

/// Returns (files, total bytes).
pub fn extract(tar: &[u8], dest: &Path, max_total: u64) -> Result<(usize, u64)> {
    std::fs::create_dir_all(dest)?;
    let (mut off, mut files, mut total) = (0usize, 0usize, 0u64);
    while off + 512 <= tar.len() {
        let h = &tar[off..off + 512];
        if h.iter().all(|&b| b == 0) {
            return Ok((files, total));
        }
        let sum: u64 = h.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { b as u64 }).sum();
        if sum != octal(&h[148..156])? {
            bail!("tar header checksum mismatch at offset {off}");
        }
        let name = cstr(&h[0..100])?;
        let prefix = if &h[257..262] == b"ustar" { cstr(&h[345..500])? } else { String::new() };
        let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let size = octal(&h[124..136])?;
        let mode = octal(&h[100..108])? as u32;
        let kind = h[156];
        let rel = Path::new(path.trim_end_matches('/'));
        if path.is_empty() || rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
            bail!("unsafe path in archive: {path:?}");
        }
        let target = dest.join(rel);
        off += 512;
        match kind {
            b'0' | 0 => {
                total += size;
                if total > max_total {
                    bail!("archive expands beyond {max_total} bytes");
                }
                let end = off + size as usize;
                if end > tar.len() {
                    bail!("truncated archive");
                }
                if let Some(p) = target.parent() {
                    std::fs::create_dir_all(p)?;
                }
                std::fs::write(&target, &tar[off..end])?;
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(if mode & 0o111 != 0 { 0o755 } else { 0o644 }))?;
                files += 1;
                off += (size as usize).div_ceil(512) * 512;
            }
            b'5' => std::fs::create_dir_all(&target)?,
            other => bail!("unsupported tar entry type {:?} for {path:?} (links and special files are refused)", other as char),
        }
    }
    bail!("archive has no end marker")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(name: &str, size: usize, kind: u8) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        h
    }

    fn archive(entries: &[(&str, &[u8], u8)]) -> Vec<u8> {
        let mut t = vec![];
        for (n, data, k) in entries {
            t.extend(header(n, data.len(), *k));
            t.extend_from_slice(data);
            t.resize(t.len().div_ceil(512) * 512, 0);
        }
        t.extend(vec![0u8; 1024]);
        t
    }

    #[test]
    fn extracts_files_and_rejects_escapes() {
        let dir = std::env::temp_dir().join(format!("tarx-{}", hex::encode(crate::proto::random_bytes::<4>())));
        let ok = archive(&[("src/", b"", b'5'), ("src/a.txt", b"hello", b'0')]);
        assert_eq!(extract(&ok, &dir, 1 << 20).unwrap(), (1, 5));
        assert_eq!(std::fs::read_to_string(dir.join("src/a.txt")).unwrap(), "hello");
        for (bad, why) in [
            (archive(&[("../x", b"x", b'0')]), "dotdot"),
            (archive(&[("/etc/x", b"x", b'0')]), "absolute"),
            (archive(&[("link", b"", b'2')]), "symlink"),
            (archive(&[("hard", b"", b'1')]), "hardlink"),
            (archive(&[("big", &[0u8; 2048], b'0')]), "size"),
        ] {
            let d = dir.join(why);
            let max = if why == "size" { 1024 } else { 1 << 20 };
            assert!(extract(&bad, &d, max).is_err(), "{why} accepted");
        }
        let mut corrupt = ok.clone();
        corrupt[10] ^= 1;
        assert!(extract(&corrupt, &dir.join("c"), 1 << 20).is_err(), "checksum");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
