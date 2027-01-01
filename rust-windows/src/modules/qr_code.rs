//! Pure-Rust offline QR Code generator (ISO/IEC 18004, Byte mode, Error Correction L, Versions 1..=10).
//! Zero external crates, zero network calls — URLs never leave the user's device.

pub struct QrMatrix {
    pub size: usize,
    /// Row-major modules (`true` = dark module).
    pub modules: Vec<bool>,
}

impl QrMatrix {
    #[inline]
    pub fn get(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }

    /// Renders an RGBA buffer with a 4-module white quiet zone, ready for `slint::Image::from_rgba8`.
    pub fn to_rgba8(&self, target_px: usize) -> (u32, u32, Vec<u8>) {
        let quiet = 4usize;
        let total_mods = self.size + quiet * 2;
        let scale = (target_px / total_mods).max(3);
        let side = total_mods * scale;
        let mut buf = vec![255u8; side * side * 4];
        for my in 0..self.size {
            for mx in 0..self.size {
                if !self.get(mx, my) {
                    continue;
                }
                let x0 = (mx + quiet) * scale;
                let y0 = (my + quiet) * scale;
                for dy in 0..scale {
                    let row = (y0 + dy) * side;
                    for dx in 0..scale {
                        let idx = (row + x0 + dx) * 4;
                        buf[idx] = 20;
                        buf[idx + 1] = 22;
                        buf[idx + 2] = 28;
                        buf[idx + 3] = 255;
                    }
                }
            }
        }
        (side as u32, side as u32, buf)
    }

    /// Renders a clean standalone SVG string with a 4-module quiet zone.
    pub fn to_svg(&self) -> String {
        let quiet = 4usize;
        let total = self.size + quiet * 2;
        let mut paths = String::with_capacity(self.size * self.size * 4);
        for y in 0..self.size {
            let mut x = 0usize;
            while x < self.size {
                if self.get(x, y) {
                    let start = x;
                    while x < self.size && self.get(x, y) {
                        x += 1;
                    }
                    let w = x - start;
                    paths.push_str(&format!(
                        "M{},{}h{}v1h-{}z",
                        start + quiet,
                        y + quiet,
                        w,
                        w
                    ));
                } else {
                    x += 1;
                }
            }
        }
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {t} {t}" shape-rendering="crispEdges"><rect width="{t}" height="{t}" fill="#FFFFFF"/><path d="{p}" fill="#14161C"/></svg>"##,
            t = total,
            p = paths
        )
    }
}

#[derive(Clone, Copy)]
struct VersionSpec {
    ver: u8,
    total_cw: usize,
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data: usize,
    g2_blocks: usize,
    g2_data: usize,
    alignments: &'static [usize],
}

// ISO/IEC 18004 Table 9 (Error Correction Level L, Versions 1..=10)
const SPECS_L: &[VersionSpec] = &[
    VersionSpec { ver: 1, total_cw: 26, ec_per_block: 7, g1_blocks: 1, g1_data: 19, g2_blocks: 0, g2_data: 0, alignments: &[] },
    VersionSpec { ver: 2, total_cw: 44, ec_per_block: 10, g1_blocks: 1, g1_data: 34, g2_blocks: 0, g2_data: 0, alignments: &[6, 18] },
    VersionSpec { ver: 3, total_cw: 70, ec_per_block: 15, g1_blocks: 1, g1_data: 55, g2_blocks: 0, g2_data: 0, alignments: &[6, 22] },
    VersionSpec { ver: 4, total_cw: 100, ec_per_block: 20, g1_blocks: 1, g1_data: 80, g2_blocks: 0, g2_data: 0, alignments: &[6, 26] },
    VersionSpec { ver: 5, total_cw: 134, ec_per_block: 26, g1_blocks: 1, g1_data: 108, g2_blocks: 0, g2_data: 0, alignments: &[6, 30] },
    VersionSpec { ver: 6, total_cw: 172, ec_per_block: 18, g1_blocks: 2, g1_data: 68, g2_blocks: 0, g2_data: 0, alignments: &[6, 34] },
    VersionSpec { ver: 7, total_cw: 196, ec_per_block: 20, g1_blocks: 2, g1_data: 78, g2_blocks: 0, g2_data: 0, alignments: &[6, 22, 38] },
    VersionSpec { ver: 8, total_cw: 242, ec_per_block: 24, g1_blocks: 2, g1_data: 97, g2_blocks: 0, g2_data: 0, alignments: &[6, 24, 42] },
    VersionSpec { ver: 9, total_cw: 292, ec_per_block: 30, g1_blocks: 2, g1_data: 116, g2_blocks: 0, g2_data: 0, alignments: &[6, 26, 46] },
    VersionSpec { ver: 10, total_cw: 346, ec_per_block: 18, g1_blocks: 2, g1_data: 68, g2_blocks: 2, g2_data: 69, alignments: &[6, 28, 50] },
];

pub fn encode_bytes(input: &[u8]) -> Result<QrMatrix, String> {
    if input.len() > 271 {
        return Err("URL is too long for offline QR code (max 271 bytes)".to_string());
    }
    let trimmed = input;
    let spec = SPECS_L
        .iter()
        .find(|s| {
            let cap = s.g1_blocks * s.g1_data + s.g2_blocks * s.g2_data;
            let len_bits = if s.ver <= 9 { 8 } else { 16 };
            let total_bits = 4 + len_bits + trimmed.len() * 8;
            total_bits <= cap * 8
        })
        .ok_or_else(|| "URL is too long for QR code".to_string())?;

    let data_cap = spec.g1_blocks * spec.g1_data + spec.g2_blocks * spec.g2_data;
    let mut bits: Vec<bool> = Vec::with_capacity(data_cap * 8);

    // Byte mode indicator (0100)
    push_bits(&mut bits, 0b0100, 4);
    let len_bits = if spec.ver <= 9 { 8 } else { 16 };
    push_bits(&mut bits, trimmed.len() as u32, len_bits);
    for &b in trimmed {
        push_bits(&mut bits, b as u32, 8);
    }

    // Terminator (up to 4 zero bits)
    let remaining = data_cap * 8 - bits.len();
    push_bits(&mut bits, 0, remaining.min(4));
    // Pad to byte boundary
    while bits.len() % 8 != 0 {
        bits.push(false);
    }

    let mut data_cw: Vec<u8> = Vec::with_capacity(data_cap);
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for (i, &bit) in chunk.iter().enumerate() {
            if bit {
                byte |= 1 << (7 - i);
            }
        }
        data_cw.push(byte);
    }
    let pads = [0xECu8, 0x11u8];
    let mut p_idx = 0usize;
    while data_cw.len() < data_cap {
        data_cw.push(pads[p_idx & 1]);
        p_idx += 1;
    }

    // Split into blocks and compute Reed-Solomon EC codewords
    let mut blocks_data: Vec<Vec<u8>> = Vec::new();
    let mut blocks_ec: Vec<Vec<u8>> = Vec::new();
    let mut off = 0usize;
    for _ in 0..spec.g1_blocks {
        let blk = data_cw[off..off + spec.g1_data].to_vec();
        blocks_ec.push(rs_encode(&blk, spec.ec_per_block));
        blocks_data.push(blk);
        off += spec.g1_data;
    }
    for _ in 0..spec.g2_blocks {
        let blk = data_cw[off..off + spec.g2_data].to_vec();
        blocks_ec.push(rs_encode(&blk, spec.ec_per_block));
        blocks_data.push(blk);
        off += spec.g2_data;
    }

    // Interleave data codewords, then EC codewords
    let mut stream: Vec<u8> = Vec::with_capacity(spec.total_cw);
    let max_data_len = blocks_data.iter().map(|b| b.len()).max().unwrap_or(0);
    for i in 0..max_data_len {
        for blk in &blocks_data {
            if i < blk.len() {
                stream.push(blk[i]);
            }
        }
    }
    for i in 0..spec.ec_per_block {
        for ec in &blocks_ec {
            stream.push(ec[i]);
        }
    }

    let size = 17 + (spec.ver as usize) * 4;
    let mut modules = vec![false; size * size];
    let mut is_fn = vec![false; size * size];

    // Finder patterns + separators
    place_finder(&mut modules, &mut is_fn, size, 0, 0);
    place_finder(&mut modules, &mut is_fn, size, size - 7, 0);
    place_finder(&mut modules, &mut is_fn, size, 0, size - 7);

    // Timing patterns
    for i in 8..(size - 8) {
        let dark = i % 2 == 0;
        set_fn(&mut modules, &mut is_fn, size, i, 6, dark);
        set_fn(&mut modules, &mut is_fn, size, 6, i, dark);
    }

    // Alignment patterns
    for &ay in spec.alignments {
        for &ax in spec.alignments {
            if is_fn[ay * size + ax] {
                continue;
            }
            for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let x = (ax as i32 + dx) as usize;
                    let y = (ay as i32 + dy) as usize;
                    let dark = dx.abs() == 2 || dy.abs() == 2 || (dx == 0 && dy == 0);
                    set_fn(&mut modules, &mut is_fn, size, x, y, dark);
                }
            }
        }
    }

    // Reserve format info modules
    for i in 0..9 {
        if i != 6 {
            is_fn[8 * size + i] = true;
            is_fn[i * size + 8] = true;
        }
    }
    for i in 0..8 {
        is_fn[8 * size + (size - 1 - i)] = true;
        is_fn[(size - 1 - i) * size + 8] = true;
    }
    // Dark module
    set_fn(&mut modules, &mut is_fn, size, 8, size - 8, true);

    // Reserve and write version info for v >= 7
    if spec.ver >= 7 {
        let vbits = bch_version(spec.ver);
        for i in 0..18 {
            let dark = ((vbits >> i) & 1) == 1;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_fn(&mut modules, &mut is_fn, size, a, b, dark);
            set_fn(&mut modules, &mut is_fn, size, b, a, dark);
        }
    }

    // Place data bits in zig-zag order
    let mut bit_idx = 0usize;
    let total_bits = stream.len() * 8;
    let mut right = (size - 1) as i32;
    let mut upward = true;
    while right > 0 {
        if right == 6 {
            right -= 1;
        }
        for row_step in 0..size {
            let y = if upward { size - 1 - row_step } else { row_step };
            for col_off in 0..2 {
                let x = (right - col_off) as usize;
                let idx = y * size + x;
                if is_fn[idx] {
                    continue;
                }
                let dark = if bit_idx < total_bits {
                    let b = stream[bit_idx >> 3];
                    ((b >> (7 - (bit_idx & 7))) & 1) == 1
                } else {
                    false
                };
                modules[idx] = dark;
                bit_idx += 1;
            }
        }
        upward = !upward;
        right -= 2;
    }

    // Evaluate all 8 mask patterns and choose lowest penalty
    let mut best_mask = 0u8;
    let mut best_penalty = u32::MAX;
    let mut best_modules = modules.clone();
    for mask in 0..8u8 {
        let mut candidate = modules.clone();
        apply_mask(&mut candidate, &is_fn, size, mask);
        write_format_info(&mut candidate, size, mask);
        let p = calc_penalty(&candidate, size);
        if p < best_penalty {
            best_penalty = p;
            best_mask = mask;
            best_modules = candidate;
        }
    }
    let _ = best_mask;

    Ok(QrMatrix {
        size,
        modules: best_modules,
    })
}

pub fn encode_url_to_svg(url: &str) -> String {
    match encode_bytes(url.as_bytes()) {
        Ok(m) => m.to_svg(),
        Err(_) => String::new(),
    }
}

pub fn encode_url_to_rgba(url: &str, target_px: usize) -> Option<(u32, u32, Vec<u8>)> {
    encode_bytes(url.as_bytes())
        .ok()
        .map(|m| m.to_rgba8(target_px))
}

fn push_bits(out: &mut Vec<bool>, val: u32, count: usize) {
    for i in (0..count).rev() {
        out.push(((val >> i) & 1) == 1);
    }
}

fn set_fn(m: &mut [bool], is_fn: &mut [bool], size: usize, x: usize, y: usize, dark: bool) {
    let idx = y * size + x;
    m[idx] = dark;
    is_fn[idx] = true;
}

fn place_finder(m: &mut [bool], is_fn: &mut [bool], size: usize, ox: usize, oy: usize) {
    for dy in -1i32..=7 {
        for dx in -1i32..=7 {
            let x = ox as i32 + dx;
            let y = oy as i32 + dy;
            if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
                continue;
            }
            let in_box = dx >= 0 && dx <= 6 && dy >= 0 && dy <= 6;
            let dark = if !in_box {
                false
            } else {
                dx == 0 || dx == 6 || dy == 0 || dy == 6 || (dx >= 2 && dx <= 4 && dy >= 2 && dy <= 4)
            };
            set_fn(m, is_fn, size, x as usize, y as usize, dark);
        }
    }
}

fn gf_mul(x: u8, y: u8) -> u8 {
    let mut z = 0u8;
    for i in (0..8).rev() {
        z = (z << 1) ^ ((z >> 7) * 0x1D);
        z ^= ((y >> i) & 1) * x;
    }
    z
}

fn rs_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![0u8; degree];
    poly[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    poly
}

fn rs_encode(data: &[u8], ec_len: usize) -> Vec<u8> {
    let gen = rs_generator(ec_len);
    let mut rem = vec![0u8; ec_len];
    for &b in data {
        let factor = b ^ rem[0];
        rem.remove(0);
        rem.push(0);
        for (i, &g) in gen.iter().enumerate() {
            rem[i] ^= gf_mul(g, factor);
        }
    }
    rem
}

fn bch_format_l(mask: u8) -> u16 {
    // EC level L indicator = 0b01
    let data = ((0b01u16) << 3) | (mask as u16);
    let mut rem = data << 10;
    for i in (10..=14).rev() {
        if ((rem >> i) & 1) == 1 {
            rem ^= 0x537 << (i - 10);
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn bch_version(ver: u8) -> u32 {
    let mut rem = (ver as u32) << 12;
    for i in (12..=17).rev() {
        if ((rem >> i) & 1) == 1 {
            rem ^= 0x1F25 << (i - 12);
        }
    }
    ((ver as u32) << 12) | rem
}

fn write_format_info(m: &mut [bool], size: usize, mask: u8) {
    let bits = bch_format_l(mask);
    // Top-left vertical + horizontal
    for i in 0..=5 {
        m[i * size + 8] = ((bits >> i) & 1) == 1;
    }
    m[7 * size + 8] = ((bits >> 6) & 1) == 1;
    m[8 * size + 8] = ((bits >> 7) & 1) == 1;
    m[8 * size + 7] = ((bits >> 8) & 1) == 1;
    for i in 9..15 {
        m[8 * size + (14 - i)] = ((bits >> i) & 1) == 1;
    }
    // Bottom-left vertical + top-right horizontal
    for i in 0..8 {
        m[8 * size + (size - 1 - i)] = ((bits >> i) & 1) == 1;
    }
    for i in 8..15 {
        m[(size - 15 + i) * size + 8] = ((bits >> i) & 1) == 1;
    }
    m[(size - 8) * size + 8] = true;
}

fn apply_mask(m: &mut [bool], is_fn: &[bool], size: usize, mask: u8) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if is_fn[idx] {
                continue;
            }
            let invert = match mask {
                0 => (x + y) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (x + y) % 3 == 0,
                4 => ((y / 2) + (x / 3)) % 2 == 0,
                5 => ((x * y) % 2) + ((x * y) % 3) == 0,
                6 => (((x * y) % 2) + ((x * y) % 3)) % 2 == 0,
                _ => (((x + y) % 2) + ((x * y) % 3)) % 2 == 0,
            };
            if invert {
                m[idx] = !m[idx];
            }
        }
    }
}

fn calc_penalty(m: &[bool], size: usize) -> u32 {
    let mut score = 0u32;
    // Rule 1: runs of 5+
    for y in 0..size {
        let mut run = 1u32;
        for x in 1..size {
            if m[y * size + x] == m[y * size + x - 1] {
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
    for x in 0..size {
        let mut run = 1u32;
        for y in 1..size {
            if m[y * size + x] == m[(y - 1) * size + x] {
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
    // Rule 2: 2x2 blocks
    for y in 0..(size - 1) {
        for x in 0..(size - 1) {
            let v = m[y * size + x];
            if v == m[y * size + x + 1]
                && v == m[(y + 1) * size + x]
                && v == m[(y + 1) * size + x + 1]
            {
                score += 3;
            }
        }
    }
    // Rule 3: finder-like 1:1:3:1:1 patterns with 4 light modules on either side
    const PAT_A: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
    const PAT_B: [bool; 11] = [false, false, false, false, true, false, true, true, true, false, true];
    if size >= 11 {
        for y in 0..size {
            let row = y * size;
            for x in 0..=(size - 11) {
                let s = &m[row + x..row + x + 11];
                if s == PAT_A || s == PAT_B {
                    score += 40;
                }
            }
        }
        for x in 0..size {
            for y in 0..=(size - 11) {
                let mut a_ok = true;
                let mut b_ok = true;
                for k in 0..11 {
                    let v = m[(y + k) * size + x];
                    if v != PAT_A[k] { a_ok = false; }
                    if v != PAT_B[k] { b_ok = false; }
                    if !a_ok && !b_ok { break; }
                }
                if a_ok || b_ok {
                    score += 40;
                }
            }
        }
    }
    // Rule 4: dark ratio balance
    let dark = m.iter().filter(|&&b| b).count();
    let total = (size * size).max(1);
    let pct = (dark * 100) / total;
    let diff = (pct as i32 - 50).abs() / 5;
    score += (diff * 10) as u32;
    score
}
