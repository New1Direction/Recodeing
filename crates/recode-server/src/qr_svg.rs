//! Zero-dependency ISO/IEC 18004 QR Code matrix & crisp `<svg>` encoder (Versions 1–6, Byte mode,
//! Error Correction Level L, up to 134 UTF-8 bytes).
//!
//! Keeps pairing QR codes 100% local (`'self'`), fast, deterministic, and free of external image
//! services or extra crate dependencies.

use std::fmt::Write as _;

/// Capacity table for QR Versions 1..=6 at ECC Level L:
/// `(version, total_data_codewords, ec_codewords_per_block, num_blocks)`
const VERSION_SPECS: [(usize, usize, usize, usize); 6] = [
    (1, 19, 7, 1),
    (2, 34, 10, 1),
    (3, 55, 15, 1),
    (4, 80, 20, 1),
    (5, 108, 26, 1),
    (6, 136, 18, 2),
];

/// Precomputed BCH(15,5) format bitstrings (XOR `0x5412`) for ECC Level L (`01`) and masks `0..8`.
const FORMAT_BITS_L: [u16; 8] = [
    0x77c4, 0x72f3, 0x7daa, 0x789d, 0x662f, 0x6318, 0x6c41, 0x6976,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QrMatrix {
    pub(crate) version: usize,
    pub(crate) size: usize,
    pub(crate) modules: Vec<bool>,
}

impl QrMatrix {
    pub(crate) fn get(&self, r: usize, c: usize) -> bool {
        self.modules
            .get(r.saturating_mul(self.size).saturating_add(c))
            .copied()
            .unwrap_or(false)
    }
}

/// Encode `payload` (1..=134 bytes) into a QR Code matrix and render as a crisp, self-contained SVG.
pub(crate) fn encode_svg(payload: &str) -> Result<String, &'static str> {
    let qr = encode_matrix(payload.as_bytes())?;
    let quiet = 4usize;
    let dim = qr.size + quiet * 2;
    let mut svg = String::with_capacity(2048 + qr.size * qr.size * 18);
    let _ = write!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {dim} {dim}\" width=\"280\" height=\"280\" shape-rendering=\"crispEdges\" role=\"img\" aria-label=\"QR code\">"
    );
    let _ = write!(
        svg,
        "<rect width=\"{dim}\" height=\"{dim}\" fill=\"#ffffff\" rx=\"2\"/>"
    );
    svg.push_str("<path fill=\"#0b0c10\" d=\"");
    for r in 0..qr.size {
        let mut c = 0usize;
        while c < qr.size {
            if qr.get(r, c) {
                let start = c;
                while c + 1 < qr.size && qr.get(r, c + 1) {
                    c += 1;
                }
                let run = c - start + 1;
                let x = start + quiet;
                let y = r + quiet;
                let _ = write!(svg, "M{x} {y}h{run}v1H{x}z");
            }
            c += 1;
        }
    }
    svg.push_str("\"/></svg>");
    Ok(svg)
}

pub(crate) fn encode_matrix(data: &[u8]) -> Result<QrMatrix, &'static str> {
    if data.is_empty() {
        return Err("qr_payload_empty");
    }
    // Byte mode header is 4 bits (`0100`) + 8-bit length (for V1..=9) + 8*N bits -> N + 2 bytes max.
    let &(version, total_data_cw, ec_cw_per_block, num_blocks) = VERSION_SPECS
        .iter()
        .find(|&&(_, cap, _, _)| data.len() + 2 <= cap)
        .ok_or("qr_payload_too_long")?;

    let codewords = build_codewords(data, total_data_cw, ec_cw_per_block, num_blocks);
    let size = 17 + version * 4;
    let mut base = vec![false; size * size];
    let mut is_fn = vec![false; size * size];

    place_function_patterns(version, size, &mut base, &mut is_fn);
    place_data_bits(size, &codewords, &mut base, &is_fn);

    // Evaluate all 8 ISO masks and pick the lowest penalty score so phone cameras scan immediately.
    let mut best_mask = 0usize;
    let mut best_penalty = usize::MAX;
    let mut best_modules = base.clone();

    for (mask, &fmt_bits) in FORMAT_BITS_L.iter().enumerate() {
        let mut candidate = base.clone();
        apply_mask(size, mask, &mut candidate, &is_fn);
        write_format_bits(size, fmt_bits, &mut candidate);
        let pen = penalty_score(size, &candidate);
        if pen < best_penalty {
            best_penalty = pen;
            best_mask = mask;
            best_modules = candidate;
        }
    }
    let _ = best_mask;

    Ok(QrMatrix {
        version,
        size,
        modules: best_modules,
    })
}

fn push_bits(buf: &mut Vec<bool>, val: u32, count: usize) {
    for i in (0..count).rev() {
        buf.push(((val >> i) & 1) != 0);
    }
}

fn build_codewords(
    data: &[u8],
    total_data_cw: usize,
    ec_cw_per_block: usize,
    num_blocks: usize,
) -> Vec<u8> {
    let mut bits = Vec::with_capacity(total_data_cw * 8);
    // Byte mode indicator `0100`
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, data.len() as u32, 8);
    for &b in data {
        push_bits(&mut bits, u32::from(b), 8);
    }
    let capacity_bits = total_data_cw * 8;
    let term = (capacity_bits.saturating_sub(bits.len())).min(4);
    push_bits(&mut bits, 0, term);
    while bits.len() % 8 != 0 {
        bits.push(false);
    }

    let mut data_cw = Vec::with_capacity(total_data_cw);
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        data_cw.push(byte);
    }
    let pads = [0xECu8, 0x11u8];
    let mut pad_idx = 0usize;
    while data_cw.len() < total_data_cw {
        data_cw.push(pads[pad_idx % 2]);
        pad_idx += 1;
    }

    let block_data_len = total_data_cw / num_blocks;
    let mut data_blocks = Vec::with_capacity(num_blocks);
    let mut ec_blocks = Vec::with_capacity(num_blocks);
    for b in 0..num_blocks {
        let start = b * block_data_len;
        let slice = &data_cw[start..start + block_data_len];
        data_blocks.push(slice.to_vec());
        ec_blocks.push(reed_solomon_remainder(slice, ec_cw_per_block));
    }

    let mut out = Vec::with_capacity(total_data_cw + ec_cw_per_block * num_blocks);
    for i in 0..block_data_len {
        for blk in &data_blocks {
            if let Some(&v) = blk.get(i) {
                out.push(v);
            }
        }
    }
    for i in 0..ec_cw_per_block {
        for blk in &ec_blocks {
            if let Some(&v) = blk.get(i) {
                out.push(v);
            }
        }
    }
    out
}

fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut z = 0u8;
    for _ in 0..8 {
        if (y & 1) != 0 {
            z ^= x;
        }
        let hi = (x & 0x80) != 0;
        x <<= 1;
        if hi {
            x ^= 0x1D;
        }
        y >>= 1;
    }
    z
}

fn reed_solomon_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![0u8; degree];
    if let Some(last) = poly.last_mut() {
        *last = 1;
    }
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            let next = poly.get(j + 1).copied().unwrap_or(0);
            poly[j] = gf_mul(poly[j], root) ^ next;
        }
        root = gf_mul(root, 0x02);
    }
    poly
}

fn reed_solomon_remainder(data: &[u8], degree: usize) -> Vec<u8> {
    let gen_poly = reed_solomon_generator(degree);
    let mut rem = vec![0u8; degree];
    for &byte in data {
        let factor = byte ^ rem.first().copied().unwrap_or(0);
        rem.rotate_left(1);
        if let Some(last) = rem.last_mut() {
            *last = 0;
        }
        for (r, &g) in rem.iter_mut().zip(gen_poly.iter()) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn set_fn(size: usize, base: &mut [bool], is_fn: &mut [bool], r: isize, c: isize, dark: bool) {
    if r >= 0 && c >= 0 && (r as usize) < size && (c as usize) < size {
        let idx = (r as usize) * size + (c as usize);
        base[idx] = dark;
        is_fn[idx] = true;
    }
}

fn place_finder(size: usize, base: &mut [bool], is_fn: &mut [bool], top: isize, left: isize) {
    for dr in -1isize..=7 {
        for dc in -1isize..=7 {
            let dist = (dr - 3).abs().max((dc - 3).abs());
            let dark = (0..=6).contains(&dr) && (0..=6).contains(&dc) && (dist != 2);
            set_fn(size, base, is_fn, top + dr, left + dc, dark);
        }
    }
}

fn place_alignment(size: usize, base: &mut [bool], is_fn: &mut [bool], cr: isize, cc: isize) {
    for dr in -2isize..=2 {
        for dc in -2isize..=2 {
            let dist = dr.abs().max(dc.abs());
            set_fn(size, base, is_fn, cr + dr, cc + dc, dist != 1);
        }
    }
}

fn place_function_patterns(version: usize, size: usize, base: &mut [bool], is_fn: &mut [bool]) {
    let s = size as isize;
    place_finder(size, base, is_fn, 0, 0);
    place_finder(size, base, is_fn, 0, s - 7);
    place_finder(size, base, is_fn, s - 7, 0);

    for i in 8..(size.saturating_sub(8)) {
        let dark = i % 2 == 0;
        set_fn(size, base, is_fn, 6, i as isize, dark);
        set_fn(size, base, is_fn, i as isize, 6, dark);
    }

    if version >= 2 {
        let pos = [6isize, s - 7];
        for &r in &pos {
            for &c in &pos {
                let overlaps_finder =
                    (r == 6 && c == 6) || (r == 6 && c == s - 7) || (r == s - 7 && c == 6);
                if !overlaps_finder {
                    place_alignment(size, base, is_fn, r, c);
                }
            }
        }
    }

    // Reserve format areas + dark module `(4*V + 9, 8)`
    for i in 0..9 {
        if i != 6 {
            set_fn(size, base, is_fn, 8, i, false);
            set_fn(size, base, is_fn, i, 8, false);
        }
    }
    for i in 0..8 {
        set_fn(size, base, is_fn, 8, s - 1 - i, false);
        set_fn(size, base, is_fn, s - 1 - i, 8, false);
    }
    set_fn(size, base, is_fn, (4 * version + 9) as isize, 8, true);
}

fn place_data_bits(size: usize, codewords: &[u8], base: &mut [bool], is_fn: &[bool]) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut right = (size as isize) - 1;
    let mut upward = true;

    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let r = if upward { size - 1 - step } else { step };
            for dx in 0..2 {
                let c = (right - dx) as usize;
                let idx = r * size + c;
                if !is_fn[idx] {
                    let dark = if bit_idx < total_bits {
                        let byte = codewords[bit_idx / 8];
                        ((byte >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    base[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn apply_mask(size: usize, mask: usize, modules: &mut [bool], is_fn: &[bool]) {
    for r in 0..size {
        for c in 0..size {
            let idx = r * size + c;
            if is_fn[idx] {
                continue;
            }
            let flip = match mask {
                0 => (r + c) % 2 == 0,
                1 => r % 2 == 0,
                2 => c % 3 == 0,
                3 => (r + c) % 3 == 0,
                4 => (r / 2 + c / 3) % 2 == 0,
                5 => (r * c) % 2 + (r * c) % 3 == 0,
                6 => ((r * c) % 2 + (r * c) % 3) % 2 == 0,
                _ => ((r + c) % 2 + (r * c) % 3) % 2 == 0,
            };
            if flip {
                modules[idx] = !modules[idx];
            }
        }
    }
}

fn write_format_bits(size: usize, bits: u16, modules: &mut [bool]) {
    let bit = |i: usize| ((bits >> i) & 1) != 0;
    // ISO/IEC 18004 Fig. 25: MSB (bit 14) starts at (8, 0) and (size - 1, 8);
    // LSB (bit 0) lands at (0, 8) and (8, size - 1).
    let tl_coords: [(usize, usize); 15] = [
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
    ];
    for (i, &(r, c)) in tl_coords.iter().enumerate() {
        modules[r * size + c] = bit(i);
    }
    // Top-right row 8 holds bits 0..=7: (8, size - 1) is bit 0, (8, size - 8) is bit 7
    for i in 0..8 {
        modules[8 * size + (size - 1 - i)] = bit(i);
    }
    // Bottom-left col 8 holds bits 8..=14: (size - 7, 8) is bit 8, (size - 1, 8) is bit 14
    for i in 8..15 {
        modules[(size - 15 + i) * size + 8] = bit(i);
    }
}

fn penalty_score(size: usize, modules: &[bool]) -> usize {
    let mut score = 0usize;
    for r in 0..size {
        let mut run = 1usize;
        for c in 1..size {
            if modules[r * size + c] == modules[r * size + c - 1] {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }
    for c in 0..size {
        let mut run = 1usize;
        for r in 1..size {
            if modules[r * size + c] == modules[(r - 1) * size + c] {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_pairing_urls_into_valid_qr_matrices_and_crisp_svg() {
        let url = "http://192.168.1.42:54321/pair/t_9f8e7d6c5b4a3210fedcba98";
        let qr = encode_matrix(url.as_bytes()).unwrap();
        assert_eq!(qr.version, 4);
        assert_eq!(qr.size, 33);
        // Top-left, top-right, bottom-left finder corners and centers must be dark
        assert!(qr.get(0, 0) && qr.get(3, 3) && qr.get(6, 6));
        assert!(qr.get(0, 32) && qr.get(3, 29));
        assert!(qr.get(32, 0) && qr.get(29, 3));
        // Separator border around top-left finder must be light
        for i in 0..8 {
            assert!(!qr.get(7, i));
            assert!(!qr.get(i, 7));
        }

        let svg = encode_svg(url).unwrap();
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.contains("viewBox=\"0 0 41 41\""));
        assert!(svg.ends_with("\"/></svg>"));
    }

    #[test]
    fn rejects_empty_and_overlong_payloads() {
        assert!(encode_svg("").is_err());
        assert!(encode_svg(&"a".repeat(140)).is_err());
    }
}
