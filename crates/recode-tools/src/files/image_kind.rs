//! Which image format a file's bytes are, judged by the bytes and not by the name.
//!
//! Limits: this checks the container's framing (signature, chunk layout, length fields), not
//! that the picture inside decodes.

fn is_valid_png(bytes: &[u8]) -> bool {
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return false;
    }
    let mut offset = 8usize;
    while offset + 12 <= bytes.len() {
        let len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let Some(end) = offset.checked_add(12).and_then(|n| n.checked_add(len)) else {
            return false;
        };
        if end > bytes.len() {
            return false;
        }
        if offset == 8 && (chunk_type != b"IHDR" || len != 13) {
            return false;
        }
        if chunk_type == b"IEND" {
            return len == 0 && end == bytes.len();
        }
        offset = end;
    }
    false
}

pub fn detect_valid_image(bytes: &[u8]) -> Option<&'static str> {
    if is_valid_png(bytes) {
        return Some("image/png");
    }
    if bytes.len() >= 12 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) && bytes.ends_with(&[0xFF, 0xD9])
    {
        return Some("image/jpeg");
    }
    if bytes.len() >= 14
        && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
        && bytes.ends_with(&[0x3B])
    {
        return Some("image/gif");
    }
    if bytes.len() >= 16 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        let riff_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        if riff_len >= 4
            && 8usize
                .checked_add(riff_len)
                .is_some_and(|total| total <= bytes.len())
        {
            return Some("image/webp");
        }
    }
    None
}
