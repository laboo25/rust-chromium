use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::registry::{
    normalize_site_host, site_host_matches, BrowserModule, ModuleDescriptor, ModulePhase,
    ModuleRegistry, APP_VERSION,
};

pub(crate) const VAULT_FILE_VERSION: u32 = 1;
pub(crate) const PBKDF2_ITERATIONS: u32 = 60_000;
const MAX_PASSWORD_HISTORY: usize = 5;
const STALE_PASSWORD_SECS: u64 = 180 * 24 * 60 * 60;

// Standard FIPS 197 AES Forward S-Box
const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const AES_RCON: [u8; 7] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40];

// FIPS 180-4 SHA-256 constants
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const PASSPHRASE_WORDS: &[&str] = &[
    "amber", "anchor", "apple", "atlas", "aurora", "autumn", "bamboo", "beacon", "birch", "breeze",
    "bridge", "cactus", "canyon", "cedar", "cipher", "citadel", "cloud", "cobalt", "comet", "compass",
    "copper", "coral", "cosmos", "crystal", "cypress", "dawn", "delta", "desert", "drift", "dune",
    "echo", "ember", "falcon", "fjord", "flame", "forest", "fossil", "frost", "galaxy", "garden",
    "glacier", "granite", "grove", "harbor", "harvest", "hazel", "horizon", "indigo", "island", "ivory",
    "jasper", "juniper", "kestrel", "lagoon", "lantern", "laurel", "lemon", "linen", "lotus", "lunar",
    "magnet", "maple", "marble", "meadow", "meteor", "mineral", "mirror", "monolith", "moss", "nebula",
    "nectar", "nimbus", "north", "oak", "obsidian", "ocean", "olive", "onyx", "opal", "orbit",
    "orchid", "origin", "osprey", "otter", "oxygen", "palm", "pebble", "pepper", "petal", "phoenix",
    "pine", "planet", "plaza", "polaris", "prism", "quartz", "quest", "quill", "rain", "raven",
    "reef", "ridge", "ripple", "river", "robin", "rocket", "saffron", "sage", "sail", "salmon",
    "sand", "sapphire", "saturn", "scout", "sequoia", "shadow", "shell", "sierra", "signal", "silver",
    "slate", "snow", "solar", "sonar", "sparrow", "spruce", "star", "stone", "storm", "summit",
    "sun", "swift", "temple", "thistle", "thunder", "tide", "timber", "topaz", "torch", "trail",
    "tulip", "tundra", "umber", "valley", "vault", "vector", "velvet", "verge", "vesper", "violet",
    "voyage", "walnut", "wave", "willow", "wind", "winter", "wren", "zenith", "zephyr", "zinc",
];

// =========================================================================
// Pure-Rust Cryptographic Primitives (FIPS 180-4, FIPS 197, RFC 2104/2898)
// =========================================================================

#[inline]
pub(crate) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[inline]
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn random_bytes_vec(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let u = Uuid::new_v4();
        let bytes = u.as_bytes();
        let take = (len - out.len()).min(bytes.len());
        out.extend_from_slice(&bytes[..take]);
    }
    out
}

pub(crate) fn random_bytes_16() -> [u8; 16] {
    *Uuid::new_v4().as_bytes()
}

pub(crate) fn random_bytes_32() -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    out[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    out
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub(crate) fn b64_encode(input: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() { input[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((n >> 18) & 63) as usize] as char);
        out.push(TBL[((n >> 12) & 63) as usize] as char);
        out.push(if i + 1 < input.len() { TBL[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if i + 2 < input.len() { TBL[(n & 63) as usize] as char } else { '=' });
        i += 3;
    }
    out
}

pub(crate) fn b64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() {
        return Some(Vec::new());
    }
    if clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = if chunk[2] == b'=' { None } else { Some(val(chunk[2])?) };
        let d = if chunk[3] == b'=' { None } else { Some(val(chunk[3])?) };
        let n = (a << 18) | (b << 12) | (c.unwrap_or(0) << 6) | d.unwrap_or(0);
        out.push(((n >> 16) & 0xff) as u8);
        if c.is_some() {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if d.is_some() {
            out.push((n & 0xff) as u8);
        }
    }
    Some(out)
}

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut offset = 0usize;
    while offset + 64 <= data.len() {
        let mut block = [0u8; 64];
        block.copy_from_slice(&data[offset..offset + 64]);
        sha256_compress(&mut state, &block);
        offset += 64;
    }
    let rem = data.len() - offset;
    let mut tail = [0u8; 128];
    tail[..rem].copy_from_slice(&data[offset..]);
    tail[rem] = 0x80;
    let total_len = if rem + 1 + 8 <= 64 { 64 } else { 128 };
    let bit_len = (data.len() as u64).wrapping_mul(8);
    tail[total_len - 8..total_len].copy_from_slice(&bit_len.to_be_bytes());
    let mut b0 = [0u8; 64];
    b0.copy_from_slice(&tail[..64]);
    sha256_compress(&mut state, &b0);
    if total_len == 128 {
        let mut b1 = [0u8; 64];
        b1.copy_from_slice(&tail[64..128]);
        sha256_compress(&mut state, &b1);
    }
    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_pad = [0u8; 64];
    if key.len() > 64 {
        let h = sha256(key);
        k_pad[..32].copy_from_slice(&h);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    for &b in &k_pad {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);
    let mut outer = [0u8; 64 + 32];
    for (i, &b) in k_pad.iter().enumerate() {
        outer[i] = b ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    let out = sha256(&outer);
    zeroize_bytes(&mut k_pad);
    zeroize_bytes(&mut inner);
    zeroize_bytes(&mut outer);
    out
}

pub(crate) fn pbkdf2_hmac_sha256_32(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut msg = Vec::with_capacity(salt.len() + 4);
    msg.extend_from_slice(salt);
    msg.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac_sha256(password, &msg);
    let mut dk = u;
    for _ in 1..iterations.max(1) {
        u = hmac_sha256(password, &u);
        for (dst, src) in dk.iter_mut().zip(u.iter()) {
            *dst ^= *src;
        }
    }
    zeroize_bytes(&mut u);
    dk
}

// FIPS 180-4 SHA-1 (used exclusively for RFC 6238 TOTP 2FA codes)
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xefcdab89;
    let mut h2: u32 = 0x98badcfe;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xc3d2e1f0;

    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    let bit_len = (data.len() as u64).wrapping_mul(8);
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdcu32),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut k_pad = [0u8; 64];
    if key.len() > 64 {
        let h = sha1(key);
        k_pad[..20].copy_from_slice(&h);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    for &b in &k_pad {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha1(&inner);
    let mut outer = [0u8; 64 + 20];
    for (i, &b) in k_pad.iter().enumerate() {
        outer[i] = b ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    sha1(&outer)
}

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ if (x & 0x80) != 0 { 0x1b } else { 0x00 }
}

fn aes256_expand_key(key: &[u8; 32]) -> [[u8; 16]; 15] {
    let mut w = [[0u8; 4]; 60];
    for i in 0..8 {
        w[i] = [key[i * 4], key[i * 4 + 1], key[i * 4 + 2], key[i * 4 + 3]];
    }
    for i in 8..60 {
        let mut temp = w[i - 1];
        if i % 8 == 0 {
            temp = [
                AES_SBOX[temp[1] as usize] ^ AES_RCON[i / 8 - 1],
                AES_SBOX[temp[2] as usize],
                AES_SBOX[temp[3] as usize],
                AES_SBOX[temp[0] as usize],
            ];
        } else if i % 8 == 4 {
            temp = [
                AES_SBOX[temp[0] as usize],
                AES_SBOX[temp[1] as usize],
                AES_SBOX[temp[2] as usize],
                AES_SBOX[temp[3] as usize],
            ];
        }
        for j in 0..4 {
            w[i][j] = w[i - 8][j] ^ temp[j];
        }
    }
    let mut rks = [[0u8; 16]; 15];
    for r in 0..15 {
        for c in 0..4 {
            rks[r][c * 4..c * 4 + 4].copy_from_slice(&w[r * 4 + c]);
        }
    }
    rks
}

fn aes256_encrypt_block(rks: &[[u8; 16]; 15], block: &[u8; 16]) -> [u8; 16] {
    let mut s = *block;
    for i in 0..16 {
        s[i] ^= rks[0][i];
    }
    for r in 1..15 {
        // SubBytes
        for b in s.iter_mut() {
            *b = AES_SBOX[*b as usize];
        }
        // ShiftRows (column-major layout)
        let t = s;
        // row 1
        s[1] = t[5];
        s[5] = t[9];
        s[9] = t[13];
        s[13] = t[1];
        // row 2
        s[2] = t[10];
        s[6] = t[14];
        s[10] = t[2];
        s[14] = t[6];
        // row 3
        s[3] = t[15];
        s[7] = t[3];
        s[11] = t[7];
        s[15] = t[11];
        // MixColumns (skipped on final round 14)
        if r < 14 {
            for col in 0..4 {
                let i = col * 4;
                let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                let x = a0 ^ a1 ^ a2 ^ a3;
                s[i] = a0 ^ x ^ xtime(a0 ^ a1);
                s[i + 1] = a1 ^ x ^ xtime(a1 ^ a2);
                s[i + 2] = a2 ^ x ^ xtime(a2 ^ a3);
                s[i + 3] = a3 ^ x ^ xtime(a3 ^ a0);
            }
        }
        // AddRoundKey
        for i in 0..16 {
            s[i] ^= rks[r][i];
        }
    }
    s
}

fn aes256_ctr_xor(key: &[u8; 32], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut rks = aes256_expand_key(key);
    let mut ctr = *iv;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let stream = aes256_encrypt_block(&rks, &ctr);
        for (i, &b) in chunk.iter().enumerate() {
            out.push(b ^ stream[i]);
        }
        // Increment 128-bit big-endian counter
        for i in (0..16).rev() {
            ctr[i] = ctr[i].wrapping_add(1);
            if ctr[i] != 0 {
                break;
            }
        }
    }
    for rk in rks.iter_mut() {
        zeroize_bytes(rk);
    }
    out
}

pub(crate) fn encrypt_etm(master_key: &[u8; 32], plaintext: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut enc_key = hmac_sha256(master_key, b"kestrel-pm-enc-v1");
    let mut mac_key = hmac_sha256(master_key, b"kestrel-pm-mac-v1");
    let iv = random_bytes_16();
    let ciphertext = aes256_ctr_xor(&enc_key, &iv, plaintext);
    let mut mac_input = Vec::with_capacity(4 + 16 + ciphertext.len());
    mac_input.extend_from_slice(&VAULT_FILE_VERSION.to_be_bytes());
    mac_input.extend_from_slice(&iv);
    mac_input.extend_from_slice(&ciphertext);
    let mac = hmac_sha256(&mac_key, &mac_input);
    zeroize_bytes(&mut enc_key);
    zeroize_bytes(&mut mac_key);
    (iv.to_vec(), ciphertext, mac.to_vec())
}

pub(crate) fn decrypt_etm(
    master_key: &[u8; 32],
    iv: &[u8],
    ciphertext: &[u8],
    mac: &[u8],
) -> Result<Vec<u8>, String> {
    if iv.len() != 16 || mac.len() != 32 {
        return Err("Corrupted vault envelope".to_string());
    }
    let mut enc_key = hmac_sha256(master_key, b"kestrel-pm-enc-v1");
    let mut mac_key = hmac_sha256(master_key, b"kestrel-pm-mac-v1");
    let mut mac_input = Vec::with_capacity(4 + 16 + ciphertext.len());
    mac_input.extend_from_slice(&VAULT_FILE_VERSION.to_be_bytes());
    mac_input.extend_from_slice(iv);
    mac_input.extend_from_slice(ciphertext);
    let expected = hmac_sha256(&mac_key, &mac_input);
    if !ct_eq(&expected, mac) {
        zeroize_bytes(&mut enc_key);
        zeroize_bytes(&mut mac_key);
        return Err("Invalid master password or tampered vault".to_string());
    }
    let mut iv_arr = [0u8; 16];
    iv_arr.copy_from_slice(iv);
    let pt = aes256_ctr_xor(&enc_key, &iv_arr, ciphertext);
    zeroize_bytes(&mut enc_key);
    zeroize_bytes(&mut mac_key);
    Ok(pt)
}

// Dynamic Windows DPAPI wrapper (zero extra Cargo dependencies)
#[cfg(target_os = "windows")]
mod win_dpapi {
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    type FnCryptProtectData = unsafe extern "system" fn(
        *const DataBlob,
        *const u16,
        *const DataBlob,
        *mut c_void,
        *mut c_void,
        u32,
        *mut DataBlob,
    ) -> i32;

    type FnCryptUnprotectData = unsafe extern "system" fn(
        *const DataBlob,
        *mut *mut u16,
        *const DataBlob,
        *mut c_void,
        *mut c_void,
        u32,
        *mut DataBlob,
    ) -> i32;

    type FnLocalFree = unsafe extern "system" fn(*mut c_void) -> *mut c_void;

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        unsafe {
            let crypt_name = wide_nul("crypt32.dll");
            let kern_name = wide_nul("kernel32.dll");
            let h_crypt = LoadLibraryW(crypt_name.as_ptr());
            let h_kern = LoadLibraryW(kern_name.as_ptr());
            if h_crypt.is_null() || h_kern.is_null() {
                return None;
            }
            let sym_protect = GetProcAddress(h_crypt, b"CryptProtectData\0".as_ptr())?;
            let sym_free = GetProcAddress(h_kern, b"LocalFree\0".as_ptr())?;
            let crypt_protect: FnCryptProtectData = std::mem::transmute(sym_protect);
            let local_free: FnLocalFree = std::mem::transmute(sym_free);

            let input = DataBlob {
                cb_data: data.len() as u32,
                pb_data: data.as_ptr() as *mut u8,
            };
            let mut output = DataBlob {
                cb_data: 0,
                pb_data: std::ptr::null_mut(),
            };
            let desc = wide_nul("Kestrel Browser Vault Key");
            let ok = crypt_protect(
                &input,
                desc.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            );
            if ok == 0 || output.pb_data.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(output.pb_data, output.cb_data as usize);
            let result = slice.to_vec();
            local_free(output.pb_data as *mut c_void);
            Some(result)
        }
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        unsafe {
            let crypt_name = wide_nul("crypt32.dll");
            let kern_name = wide_nul("kernel32.dll");
            let h_crypt = LoadLibraryW(crypt_name.as_ptr());
            let h_kern = LoadLibraryW(kern_name.as_ptr());
            if h_crypt.is_null() || h_kern.is_null() {
                return None;
            }
            let sym_unprotect = GetProcAddress(h_crypt, b"CryptUnprotectData\0".as_ptr())?;
            let sym_free = GetProcAddress(h_kern, b"LocalFree\0".as_ptr())?;
            let crypt_unprotect: FnCryptUnprotectData = std::mem::transmute(sym_unprotect);
            let local_free: FnLocalFree = std::mem::transmute(sym_free);

            let input = DataBlob {
                cb_data: data.len() as u32,
                pb_data: data.as_ptr() as *mut u8,
            };
            let mut output = DataBlob {
                cb_data: 0,
                pb_data: std::ptr::null_mut(),
            };
            let ok = crypt_unprotect(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            );
            if ok == 0 || output.pb_data.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(output.pb_data, output.cb_data as usize);
            let result = slice.to_vec();
            for b in std::slice::from_raw_parts_mut(output.pb_data, output.cb_data as usize) {
                std::ptr::write_volatile(b, 0);
            }
            local_free(output.pb_data as *mut c_void);
            Some(result)
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod win_dpapi {
    pub fn protect(_data: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn unprotect(_data: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

// =========================================================================
// RFC 4648 Base32 + RFC 6238 TOTP 2FA Code Generator
// =========================================================================

pub fn extract_totp_secret(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.to_ascii_lowercase().starts_with("otpauth://") {
        if let Some((_, query)) = trimmed.split_once('?') {
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k.eq_ignore_ascii_case("secret") {
                        let decoded = v
                            .replace("%3d", "=")
                            .replace("%3D", "=")
                            .replace("%20", "");
                        return decoded
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() && *c != '=')
                            .collect::<String>()
                            .to_ascii_uppercase();
                    }
                }
            }
        }
        return String::new();
    }
    trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() && *c != '=')
        .collect::<String>()
        .to_ascii_uppercase()
}

fn base32_decode(raw: &str) -> Option<Vec<u8>> {
    let clean = extract_totp_secret(raw);
    if clean.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() * 5) / 8);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in clean.bytes() {
        let v = match ch {
            b'A'..=b'Z' => (ch - b'A') as u32,
            b'2'..=b'7' => (ch - b'2' + 26) as u32,
            _ => return None,
        };
        buffer = (buffer << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpCode {
    pub code: String,
    pub seconds_remaining: u64,
    pub period: u64,
}

pub fn generate_totp_now(secret: &str) -> Option<TotpCode> {
    let key = base32_decode(secret)?;
    let now = now_unix();
    let period = 30u64;
    let counter = now / period;
    let hmac = hmac_sha1(&key, &counter.to_be_bytes());
    let offset = (hmac[19] & 0x0f) as usize;
    let bin = ((hmac[offset] as u32 & 0x7f) << 24)
        | ((hmac[offset + 1] as u32) << 16)
        | ((hmac[offset + 2] as u32) << 8)
        | (hmac[offset + 3] as u32);
    let code = format!("{:06}", bin % 1_000_000);
    Some(TotpCode {
        code,
        seconds_remaining: period - (now % period),
        period,
    })
}

// =========================================================================
// Origin Normalization & Strict Anti-Downgrade Matching
// =========================================================================

pub fn normalize_origin(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let (scheme, rest) = if let Some(r) = lower.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = lower.strip_prefix("http://") {
        ("http", r)
    } else {
        // Bare domain passed from UI form defaults to https://
        if !lower.contains("://") && lower.contains('.') && !lower.contains(' ') {
            ("https", lower.as_str())
        } else {
            return None;
        }
    };
    let authority = rest.split(&['/', '?', '#'][..]).next().unwrap_or("").trim();
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }
    let (host, port_opt) = if authority.starts_with('[') {
        if let Some(end) = authority.find(']') {
            let h = &authority[..=end];
            let p = authority[end + 1..].strip_prefix(':');
            (h, p)
        } else {
            return None;
        }
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() {
            (h, Some(p))
        } else {
            (authority, None)
        }
    } else {
        (authority, None)
    };
    if host.is_empty() || host.contains(' ') {
        return None;
    }
    let keep_port = match (scheme, port_opt) {
        ("https", Some("443")) | ("http", Some("80")) | (_, None) => None,
        (_, Some(p)) => Some(p),
    };
    Some(match keep_port {
        Some(p) => format!("{}://{}:{}", scheme, host, p),
        None => format!("{}://{}", scheme, host),
    })
}

pub fn origin_host(origin: &str) -> String {
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .unwrap_or(origin);
    let authority = rest.split(&['/', '?', '#'][..]).next().unwrap_or(rest);
    if authority.starts_with('[') {
        authority
            .find(']')
            .map(|e| authority[..=e].to_string())
            .unwrap_or_else(|| authority.to_string())
    } else {
        authority.split(':').next().unwrap_or(authority).to_string()
    }
}

pub fn is_localhost_origin(origin: &str) -> bool {
    let h = origin_host(origin).to_ascii_lowercase();
    h == "localhost" || h == "127.0.0.1" || h == "[::1]"
}

pub fn registrable_domain(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() || h == "localhost" || h.starts_with('[') || h.parse::<std::net::Ipv4Addr>().is_ok() {
        return h;
    }
    let parts: Vec<&str> = h.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        return h;
    }
    let last2 = format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    let multi_tld = matches!(
        last2.as_str(),
        "co.uk" | "org.uk" | "ac.uk" | "com.au" | "net.au" | "co.jp" | "co.in" | "com.br" | "com.bd" | "co.nz"
    );
    if multi_tld && parts.len() >= 3 {
        format!("{}.{}", parts[parts.len() - 3], last2)
    } else {
        last2
    }
}

/// Checks whether a stored credential origin is safe to auto-fill into `page_url`.
/// Strictly rejects HTTP downgrade attacks on public domains!
pub fn origin_matches_for_autofill(stored_origin: &str, page_url: &str) -> bool {
    let (Some(a), Some(b)) = (normalize_origin(stored_origin), normalize_origin(page_url)) else {
        return false;
    };
    if a == b {
        // Exact match: allow HTTPS everywhere, or HTTP only on localhost
        return a.starts_with("https://") || is_localhost_origin(&a);
    }
    false
}

/// Allows showing matching subdomain accounts in the user-initiated toolbar popover (HTTPS-only).
pub fn origin_matches_for_listing(stored_origin: &str, page_url: &str) -> bool {
    let (Some(a), Some(b)) = (normalize_origin(stored_origin), normalize_origin(page_url)) else {
        return false;
    };
    if a == b {
        return true;
    }
    if a.starts_with("https://") && b.starts_with("https://") {
        let ha = origin_host(&a);
        let hb = origin_host(&b);
        return registrable_domain(&ha) == registrable_domain(&hb);
    }
    false
}

// =========================================================================
// Password Generator & Health / Strength Audit Engine
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratorOptions {
    #[serde(default = "default_gen_mode")]
    pub mode: String, // "password" | "passphrase"
    #[serde(default = "default_gen_len")]
    pub length: usize,
    #[serde(default = "default_true")]
    pub uppercase: bool,
    #[serde(default = "default_true")]
    pub lowercase: bool,
    #[serde(default = "default_true")]
    pub digits: bool,
    #[serde(default = "default_true")]
    pub symbols: bool,
    #[serde(default)]
    pub exclude_ambiguous: bool,
    #[serde(default = "default_word_count")]
    pub word_count: usize,
    #[serde(default = "default_sep")]
    pub separator: String,
    #[serde(default = "default_true")]
    pub capitalize_words: bool,
    #[serde(default = "default_true")]
    pub include_number: bool,
}

fn default_gen_mode() -> String {
    "password".to_string()
}
fn default_gen_len() -> usize {
    20
}
fn default_true() -> bool {
    true
}
fn default_word_count() -> usize {
    4
}
fn default_sep() -> String {
    "-".to_string()
}

impl Default for GeneratorOptions {
    fn default() -> Self {
        Self {
            mode: default_gen_mode(),
            length: default_gen_len(),
            uppercase: true,
            lowercase: true,
            digits: true,
            symbols: true,
            exclude_ambiguous: false,
            word_count: default_word_count(),
            separator: default_sep(),
            capitalize_words: true,
            include_number: true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedPassword {
    pub value: String,
    pub entropy_bits: u32,
    pub score: u8,
    pub label: String,
}

fn rand_index(bound: usize) -> usize {
    if bound <= 1 {
        return 0;
    }
    let b = bound as u64;
    let limit = u64::MAX - (u64::MAX % b);
    loop {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(&Uuid::new_v4().as_bytes()[..8]);
        let v = u64::from_le_bytes(raw);
        if v < limit {
            return (v % b) as usize;
        }
    }
}

pub fn generate_password(opts: &GeneratorOptions) -> GeneratedPassword {
    let value = if opts.mode == "passphrase" {
        let wc = opts.word_count.clamp(3, 10);
        let sep = if opts.separator.is_empty() {
            "-"
        } else {
            &opts.separator[..opts.separator.len().min(2)]
        };
        let mut words: Vec<String> = Vec::with_capacity(wc);
        for _ in 0..wc {
            let mut w = PASSPHRASE_WORDS[rand_index(PASSPHRASE_WORDS.len())].to_string();
            if opts.capitalize_words {
                if let Some(first) = w.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
            }
            words.push(w);
        }
        let mut out = words.join(sep);
        if opts.include_number {
            out.push_str(sep);
            out.push_str(&(rand_index(90) + 10).to_string());
        }
        out
    } else {
        let len = opts.length.clamp(8, 64);
        let ambig = "O0oIl1|`'\"";
        let filter_set = |s: &str| -> Vec<char> {
            s.chars()
                .filter(|c| !opts.exclude_ambiguous || !ambig.contains(*c))
                .collect()
        };
        let mut sets: Vec<Vec<char>> = Vec::new();
        if opts.uppercase {
            sets.push(filter_set("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
        }
        if opts.lowercase {
            sets.push(filter_set("abcdefghijklmnopqrstuvwxyz"));
        }
        if opts.digits {
            sets.push(filter_set("0123456789"));
        }
        if opts.symbols {
            sets.push(filter_set("!@#$%^&*()-_=+[]{}?~"));
        }
        if sets.is_empty() {
            sets.push(filter_set("abcdefghijklmnopqrstuvwxyz"));
            sets.push(filter_set("0123456789"));
        }
        let mut pool: Vec<char> = Vec::new();
        let mut chars: Vec<char> = Vec::with_capacity(len);
        // Guarantee at least one char from each selected character class
        for set in &sets {
            if !set.is_empty() {
                chars.push(set[rand_index(set.len())]);
                pool.extend_from_slice(set);
            }
        }
        while chars.len() < len {
            chars.push(pool[rand_index(pool.len())]);
        }
        // Fisher-Yates shuffle
        for i in (1..chars.len()).rev() {
            let j = rand_index(i + 1);
            chars.swap(i, j);
        }
        chars.into_iter().collect()
    };

    let (score, entropy_bits, label) = evaluate_password_strength(&value);
    GeneratedPassword {
        value,
        entropy_bits,
        score,
        label,
    }
}

pub fn evaluate_password_strength(pw: &str) -> (u8, u32, String) {
    if pw.is_empty() {
        return (0, 0, "Empty".to_string());
    }
    let len = pw.chars().count();
    let lower_pw = pw.to_ascii_lowercase();
    let common = [
        "password", "123456", "12345678", "qwerty", "admin", "letmein", "welcome", "iloveyou",
        "abc123", "passw0rd", "monkey", "dragon", "football", "000000", "111111", "login",
    ];
    let is_common = common.iter().any(|c| lower_pw == *c || lower_pw.contains(c) && len <= c.len() + 2);

    let has_lower = pw.chars().any(|c| c.is_ascii_lowercase());
    let has_upper = pw.chars().any(|c| c.is_ascii_uppercase());
    let has_digit = pw.chars().any(|c| c.is_ascii_digit());
    let has_sym = pw.chars().any(|c| !c.is_ascii_alphanumeric());

    let mut charset = 0u32;
    if has_lower { charset += 26; }
    if has_upper { charset += 26; }
    if has_digit { charset += 10; }
    if has_sym { charset += 32; }
    if charset == 0 { charset = 26; }

    let entropy = ((len as f64) * (charset as f64).log2()).round() as u32;
    let unique_chars = {
        let mut seen: Vec<char> = pw.chars().collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    };

    let mut score = (entropy as f64 / 85.0 * 100.0).round() as i32;
    if len < 8 { score -= 35; }
    else if len < 10 { score -= 18; }
    else if len >= 16 { score += 8; }
    if unique_chars <= (len / 2).max(2) { score -= 22; }
    if is_common { score = score.min(18); }

    let score = score.clamp(5, 100) as u8;
    let label = match score {
        0..=29 => "Very Weak",
        30..=49 => "Weak",
        50..=69 => "Fair",
        70..=84 => "Strong",
        _ => "Excellent",
    }
    .to_string();
    (score, entropy, label)
}

// =========================================================================
// Data Structures & Encrypted Vault File Format
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordHistoryItem {
    pub password: String,
    pub replaced_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordEntry {
    pub id: String,
    pub title: String,
    pub origin: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub totp_secret: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub password_history: Vec<PasswordHistoryItem>,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
    #[serde(default)]
    pub last_used_unix: u64,
    #[serde(default)]
    pub use_count: u32,
}

fn default_category() -> String {
    "login".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultSettings {
    #[serde(default = "default_true")]
    pub autofill_enabled: bool,
    #[serde(default = "default_true")]
    pub offer_save_enabled: bool,
    #[serde(default = "default_auto_lock")]
    pub auto_lock_minutes: u32, // 0 = never
    #[serde(default)]
    pub never_save_origins: Vec<String>,
}

fn default_auto_lock() -> u32 {
    15
}

impl Default for VaultSettings {
    fn default() -> Self {
        Self {
            autofill_enabled: true,
            offer_save_enabled: true,
            auto_lock_minutes: default_auto_lock(),
            never_save_origins: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VaultPayload {
    entries: Vec<PasswordEntry>,
    #[serde(default)]
    settings: VaultSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VaultEnvelope {
    version: u32,
    key_mode: String, // "dpapi" | "master" | "local"
    salt_b64: String,
    iterations: u32,
    wrapped_key_b64: String,
    iv_b64: String,
    ciphertext_b64: String,
    mac_b64: String,
}

/// Public view of a saved login returned to UI / API (can redact password).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordEntryView {
    pub id: String,
    pub title: String,
    pub origin: String,
    pub domain: String,
    pub username: String,
    pub password: String,
    pub notes: String,
    pub has_totp: bool,
    pub totp_secret: String,
    pub totp: Option<TotpCode>,
    pub category: String,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub strength_score: u8,
    pub strength_label: String,
    pub is_reused: bool,
    pub is_weak: bool,
    pub is_stale: bool,
    pub is_insecure_http: bool,
    pub history_count: usize,
    pub password_history: Vec<PasswordHistoryItem>,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
    pub last_used_unix: u64,
    pub use_count: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditSummary {
    pub total_entries: usize,
    pub health_score: u8,
    pub weak_count: usize,
    pub reused_count: usize,
    pub stale_count: usize,
    pub insecure_http_count: usize,
    pub missing_totp_count: usize,
    pub totp_enabled_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub locked: bool,
    pub has_master_password: bool,
    pub key_mode: String,
    pub dpapi_active: bool,
    pub entry_count: usize,
    pub settings: VaultSettings,
}

/// Compact credential handed exclusively to CEF main-frame autofill injection.
#[derive(Debug, Clone, Serialize)]
pub struct AutofillMatch {
    pub id: String,
    pub username: String,
    pub password: String,
    pub totp: String,
}

/// Captured login submission pending user consent in Save/Update toast.
#[derive(Debug, Clone)]
pub struct PendingLoginCapture {
    pub tab_id: String,
    pub origin: String,
    pub username: String,
    pub password: String,
    pub existing_id: Option<String>,
    pub is_update: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertPasswordInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: String,
    pub origin: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub totp_secret: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub favorite: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub imported: usize,
    pub updated: usize,
    pub skipped: usize,
}

struct VaultInner {
    envelope: Option<VaultEnvelope>,
    master_key: Option<[u8; 32]>,
    payload: Option<VaultPayload>,
    settings_cache: VaultSettings,
    entry_count_cache: usize,
    key_mode: String,
    has_master_password: bool,
    last_activity_unix: u64,
}

pub struct PasswordStoreModule {
    storage_file: PathBuf,
    inner: RwLock<VaultInner>,
    write_lock: Mutex<()>,
    change_epoch: AtomicU64,
    csrf_token: String,
}

impl PasswordStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        let token = hex_encode(&random_bytes_32());
        Self {
            storage_file,
            inner: RwLock::new(VaultInner {
                envelope: None,
                master_key: None,
                payload: Some(VaultPayload::default()),
                settings_cache: VaultSettings::default(),
                entry_count_cache: 0,
                key_mode: if cfg!(target_os = "windows") { "dpapi" } else { "local" }.to_string(),
                has_master_password: false,
                last_activity_unix: now_unix(),
            }),
            write_lock: Mutex::new(()),
            change_epoch: AtomicU64::new(1),
            csrf_token: token,
        }
    }

    pub fn csrf_token(&self) -> &str {
        &self.csrf_token
    }

    pub fn verify_csrf(&self, provided: &str) -> bool {
        !provided.is_empty() && ct_eq(provided.as_bytes(), self.csrf_token.as_bytes())
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Relaxed)
    }

    #[inline]
    fn bump_epoch(&self) {
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
    }

    pub fn status(&self) -> VaultStatus {
        let Ok(st) = self.inner.read() else {
            return VaultStatus {
                locked: true,
                has_master_password: false,
                key_mode: "unknown".to_string(),
                dpapi_active: false,
                entry_count: 0,
                settings: VaultSettings::default(),
            };
        };
        VaultStatus {
            locked: st.payload.is_none(),
            has_master_password: st.has_master_password,
            key_mode: st.key_mode.clone(),
            dpapi_active: st.key_mode == "dpapi",
            entry_count: st.entry_count_cache,
            settings: st.settings_cache.clone(),
        }
    }

    pub fn is_locked(&self) -> bool {
        self.inner
            .read()
            .map(|st| st.payload.is_none())
            .unwrap_or(true)
    }

    pub fn settings(&self) -> VaultSettings {
        self.inner
            .read()
            .map(|st| st.settings_cache.clone())
            .unwrap_or_default()
    }

    pub fn is_origin_never_saved(&self, url_or_origin: &str) -> bool {
        let Some(norm) = normalize_origin(url_or_origin) else {
            return false;
        };
        self.inner
            .read()
            .map(|st| st.settings_cache.never_save_origins.iter().any(|o| o == &norm))
            .unwrap_or(false)
    }

    /// Auto-locks the vault if a master password is configured and idle timeout elapsed.
    pub fn check_auto_lock(&self) -> bool {
        let should_lock = {
            let Ok(st) = self.inner.read() else {
                return false;
            };
            if !st.has_master_password || st.payload.is_none() {
                false
            } else {
                let mins = st.settings_cache.auto_lock_minutes;
                mins > 0 && now_unix().saturating_sub(st.last_activity_unix) >= (mins as u64) * 60
            }
        };
        if should_lock {
            self.lock();
            true
        } else {
            false
        }
    }

    pub fn lock(&self) {
        if let Ok(mut st) = self.inner.write() {
            if !st.has_master_password {
                return;
            }
            if let Some(ref mut mk) = st.master_key {
                zeroize_bytes(mk);
            }
            st.master_key = None;
            st.payload = None;
            self.bump_epoch();
        }
    }

    pub fn unlock(&self, master_password: &str) -> Result<(), String> {
        let env = {
            let st = self.inner.read().map_err(|_| "Vault lock poisoned")?;
            if st.payload.is_some() {
                return Ok(());
            }
            st.envelope.clone().ok_or_else(|| "Vault file not initialized".to_string())?
        };
        if env.key_mode != "master" {
            return Err("Vault does not use a master password".to_string());
        }
        let salt = b64_decode(&env.salt_b64).ok_or_else(|| "Invalid vault salt".to_string())?;
        let iv = b64_decode(&env.iv_b64).ok_or_else(|| "Invalid vault IV".to_string())?;
        let ct = b64_decode(&env.ciphertext_b64).ok_or_else(|| "Invalid vault data".to_string())?;
        let mac = b64_decode(&env.mac_b64).ok_or_else(|| "Invalid vault MAC".to_string())?;

        let mut derived = pbkdf2_hmac_sha256_32(master_password.as_bytes(), &salt, env.iterations.max(10_000));
        let pt_res = decrypt_etm(&derived, &iv, &ct, &mac);
        let pt = match pt_res {
            Ok(p) => p,
            Err(e) => {
                zeroize_bytes(&mut derived);
                return Err(e);
            }
        };
        let payload: VaultPayload = serde_json::from_slice(&pt)
            .map_err(|_| "Corrupted vault contents".to_string())?;
        if let Ok(mut st) = self.inner.write() {
            st.master_key = Some(derived);
            st.entry_count_cache = payload.entries.len();
            st.settings_cache = payload.settings.clone();
            st.payload = Some(payload);
            st.last_activity_unix = now_unix();
        }
        self.bump_epoch();
        Ok(())
    }

    pub fn set_master_password(&self, current_pw: Option<&str>, new_pw: &str) -> Result<(), String> {
        let trimmed = new_pw.trim();
        if trimmed.len() < 8 {
            return Err("Master password must be at least 8 characters".to_string());
        }
        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        let (has_mp, is_locked) = {
            let st = self.inner.read().map_err(|_| "Vault lock poisoned")?;
            (st.has_master_password, st.payload.is_none())
        };
        if is_locked {
            return Err("Unlock vault first".to_string());
        }
        if has_mp {
            let cur = current_pw.unwrap_or("");
            self.verify_current_master_password(cur)?;
        }
        let salt = random_bytes_16();
        let new_key = pbkdf2_hmac_sha256_32(trimmed.as_bytes(), &salt, PBKDF2_ITERATIONS);
        let env = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.clone().ok_or_else(|| "Vault is locked".to_string())?;
            let plain = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let (iv, ct, mac) = encrypt_etm(&new_key, &plain);
            let env = VaultEnvelope {
                version: VAULT_FILE_VERSION,
                key_mode: "master".to_string(),
                salt_b64: b64_encode(&salt),
                iterations: PBKDF2_ITERATIONS,
                wrapped_key_b64: String::new(),
                iv_b64: b64_encode(&iv),
                ciphertext_b64: b64_encode(&ct),
                mac_b64: b64_encode(&mac),
            };
            st.master_key = Some(new_key);
            st.has_master_password = true;
            st.key_mode = "master".to_string();
            st.envelope = Some(env.clone());
            st.last_activity_unix = now_unix();
            env
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(())
    }

    pub fn remove_master_password(&self, current_pw: &str) -> Result<(), String> {
        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        {
            let st = self.inner.read().map_err(|_| "Vault lock poisoned")?;
            if st.payload.is_none() {
                return Err("Unlock vault first".to_string());
            }
            if !st.has_master_password {
                return Ok(());
            }
        }
        self.verify_current_master_password(current_pw)?;
        let new_key = random_bytes_32();
        let (key_mode, wrapped_key_b64) = wrap_device_key(&new_key);
        let env = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.clone().ok_or_else(|| "Vault is locked".to_string())?;
            let plain = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let (iv, ct, mac) = encrypt_etm(&new_key, &plain);
            let env = VaultEnvelope {
                version: VAULT_FILE_VERSION,
                key_mode: key_mode.clone(),
                salt_b64: String::new(),
                iterations: 0,
                wrapped_key_b64,
                iv_b64: b64_encode(&iv),
                ciphertext_b64: b64_encode(&ct),
                mac_b64: b64_encode(&mac),
            };
            st.master_key = Some(new_key);
            st.has_master_password = false;
            st.key_mode = key_mode;
            st.envelope = Some(env.clone());
            st.last_activity_unix = now_unix();
            env
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(())
    }

    fn verify_current_master_password(&self, pw: &str) -> Result<(), String> {
        let st = self.inner.read().map_err(|_| "Vault lock poisoned")?;
        let env = st.envelope.as_ref().ok_or_else(|| "Vault not initialized".to_string())?;
        let salt = b64_decode(&env.salt_b64).ok_or_else(|| "Invalid salt".to_string())?;
        let mut candidate = pbkdf2_hmac_sha256_32(pw.as_bytes(), &salt, env.iterations.max(10_000));
        let ok = st
            .master_key
            .as_ref()
            .map(|mk| ct_eq(mk, &candidate))
            .unwrap_or(false);
        zeroize_bytes(&mut candidate);
        if ok {
            Ok(())
        } else {
            Err("Current master password is incorrect".to_string())
        }
    }

    pub fn update_settings(&self, next: VaultSettings) -> Result<VaultSettings, String> {
        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        let mut clean = next;
        clean.never_save_origins = clean
            .never_save_origins
            .into_iter()
            .filter_map(|o| normalize_origin(&o))
            .collect();
        clean.never_save_origins.sort();
        clean.never_save_origins.dedup();
        clean.auto_lock_minutes = match clean.auto_lock_minutes {
            0 | 1 | 5 | 15 | 30 | 60 => clean.auto_lock_minutes,
            _ => 15,
        };
        let env = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            payload.settings = clean.clone();
            st.settings_cache = clean.clone();
            st.last_activity_unix = now_unix();
            self.seal_payload_locked(&mut st)?
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(clean)
    }

    pub fn add_never_save_origin(&self, raw_url: &str) -> Result<(), String> {
        let origin = normalize_origin(raw_url).ok_or_else(|| "Invalid URL".to_string())?;
        let mut s = self.settings();
        if !s.never_save_origins.contains(&origin) {
            s.never_save_origins.push(origin);
        }
        let _ = self.update_settings(s)?;
        Ok(())
    }

    pub fn remove_never_save_origin(&self, raw_url: &str) -> Result<(), String> {
        let origin = normalize_origin(raw_url).unwrap_or_else(|| raw_url.to_string());
        let mut s = self.settings();
        s.never_save_origins.retain(|o| o != &origin);
        let _ = self.update_settings(s)?;
        Ok(())
    }

    pub fn touch_activity(&self) {
        if let Ok(mut st) = self.inner.write() {
            if st.payload.is_some() {
                st.last_activity_unix = now_unix();
            }
        }
    }

    pub fn list_views(&self, include_secrets: bool, query: &str, filter: &str, site_url: Option<&str>) -> Result<(Vec<PasswordEntryView>, AuditSummary), String> {
        self.check_auto_lock();
        let st = self.inner.read().map_err(|_| "Vault lock poisoned")?;
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        let now = now_unix();

        let mut pw_counts: HashMap<&str, usize> = HashMap::new();
        for e in &payload.entries {
            if !e.password.is_empty() {
                *pw_counts.entry(e.password.as_str()).or_insert(0) += 1;
            }
        }

        let mut weak_count = 0usize;
        let mut reused_count = 0usize;
        let mut stale_count = 0usize;
        let mut insecure_http_count = 0usize;
        let mut totp_enabled_count = 0usize;

        let q = query.trim().to_ascii_lowercase();
        let mut views = Vec::with_capacity(payload.entries.len());

        for e in &payload.entries {
            let (strength_score, _, strength_label) = evaluate_password_strength(&e.password);
            let is_reused = pw_counts.get(e.password.as_str()).copied().unwrap_or(0) > 1;
            let is_weak = strength_score < 50;
            let is_stale = now.saturating_sub(e.updated_at_unix) > STALE_PASSWORD_SECS;
            let is_insecure_http = e.origin.starts_with("http://") && !is_localhost_origin(&e.origin);
            let has_totp = !e.totp_secret.trim().is_empty();

            if is_weak { weak_count += 1; }
            if is_reused { reused_count += 1; }
            if is_stale { stale_count += 1; }
            if is_insecure_http { insecure_http_count += 1; }
            if has_totp { totp_enabled_count += 1; }

            let match_filter = match filter {
                "favorites" => e.favorite,
                "weak" => is_weak,
                "reused" => is_reused,
                "stale" => is_stale,
                "totp" => has_totp,
                "insecure" => is_insecure_http,
                "site" => site_url
                    .map(|u| origin_matches_for_listing(&e.origin, u))
                    .unwrap_or(false),
                cat if !cat.is_empty() && cat != "all" => e.category.eq_ignore_ascii_case(cat),
                _ => true,
            };
            if !match_filter {
                continue;
            }
            if !q.is_empty() {
                let hay = format!(
                    "{} {} {} {} {} {}",
                    e.title,
                    e.origin,
                    e.username,
                    e.notes,
                    e.category,
                    e.tags.join(" ")
                )
                .to_ascii_lowercase();
                if !hay.contains(&q) {
                    continue;
                }
            }
            let domain = origin_host(&e.origin);
            let totp = if has_totp { generate_totp_now(&e.totp_secret) } else { None };
            views.push(PasswordEntryView {
                id: e.id.clone(),
                title: e.title.clone(),
                origin: e.origin.clone(),
                domain,
                username: e.username.clone(),
                password: if include_secrets { e.password.clone() } else { String::new() },
                notes: e.notes.clone(),
                has_totp,
                totp_secret: if include_secrets { e.totp_secret.clone() } else { String::new() },
                totp,
                category: e.category.clone(),
                tags: e.tags.clone(),
                favorite: e.favorite,
                strength_score,
                strength_label,
                is_reused,
                is_weak,
                is_stale,
                is_insecure_http,
                history_count: e.password_history.len(),
                password_history: if include_secrets {
                    e.password_history.clone()
                } else {
                    Vec::new()
                },
                created_at_unix: e.created_at_unix,
                updated_at_unix: e.updated_at_unix,
                last_used_unix: e.last_used_unix,
                use_count: e.use_count,
            });
        }

        views.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| b.last_used_unix.cmp(&a.last_used_unix))
                .then_with(|| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()))
        });

        let total = payload.entries.len();
        let health_score = if total == 0 {
            100
        } else {
            let penalty = (weak_count as f64 * 22.0
                + reused_count as f64 * 16.0
                + insecure_http_count as f64 * 12.0
                + stale_count as f64 * 6.0)
                / (total as f64);
            (100.0 - penalty).round().clamp(0.0, 100.0) as u8
        };

        let summary = AuditSummary {
            total_entries: total,
            health_score,
            weak_count,
            reused_count,
            stale_count,
            insecure_http_count,
            missing_totp_count: total.saturating_sub(totp_enabled_count),
            totp_enabled_count,
        };
        Ok((views, summary))
    }

    pub fn get_entry_secret(&self, id: &str) -> Result<PasswordEntry, String> {
        self.check_auto_lock();
        let st = self.inner.read().map_err(|_| "Vault lock poisoned")?;
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        payload
            .entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| "Password entry not found".to_string())
    }

    /// Strict exact-origin matches used ONLY by browser-side CEF autofill injection.
    pub fn matches_for_autofill(&self, page_url: &str) -> Vec<AutofillMatch> {
        self.check_auto_lock();
        let Ok(st) = self.inner.read() else {
            return Vec::new();
        };
        if !st.settings_cache.autofill_enabled {
            return Vec::new();
        }
        let Some(payload) = st.payload.as_ref() else {
            return Vec::new();
        };
        let mut out: Vec<(&PasswordEntry, AutofillMatch)> = payload
            .entries
            .iter()
            .filter(|e| origin_matches_for_autofill(&e.origin, page_url))
            .map(|e| {
                let totp = if !e.totp_secret.is_empty() {
                    generate_totp_now(&e.totp_secret)
                        .map(|t| t.code)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                (
                    e,
                    AutofillMatch {
                        id: e.id.clone(),
                        username: e.username.clone(),
                        password: e.password.clone(),
                        totp,
                    },
                )
            })
            .collect();
        out.sort_by(|a, b| {
            b.0.last_used_unix
                .cmp(&a.0.last_used_unix)
                .then_with(|| b.0.use_count.cmp(&a.0.use_count))
                .then_with(|| b.0.updated_at_unix.cmp(&a.0.updated_at_unix))
        });
        out.into_iter().map(|(_, m)| m).collect()
    }

    /// Listing matches for the toolbar popover (includes exact origin + same-site HTTPS subdomains).
    pub fn matches_for_site_popover(&self, page_url: &str) -> Vec<PasswordEntryView> {
        if self.is_locked() {
            return Vec::new();
        }
        self.list_views(false, "", "site", Some(page_url))
            .map(|(list, _)| list)
            .unwrap_or_default()
    }

    /// Evaluates a captured form submission and returns a Save/Update prompt if warranted.
    pub fn evaluate_login_capture(
        &self,
        tab_id: &str,
        page_url: &str,
        username: &str,
        password: &str,
    ) -> Option<PendingLoginCapture> {
        self.check_auto_lock();
        let origin = normalize_origin(page_url)?;
        let user = username.trim().to_string();
        if password.is_empty() || password.len() > 512 {
            return None;
        }
        let st = self.inner.read().ok()?;
        if !st.settings_cache.offer_save_enabled {
            return None;
        }
        if st.settings_cache.never_save_origins.iter().any(|o| o == &origin) {
            return None;
        }
        let payload = st.payload.as_ref()?;
        if let Some(existing) = payload
            .entries
            .iter()
            .find(|e| e.origin == origin && e.username.eq_ignore_ascii_case(&user))
        {
            if existing.password == password {
                return None; // Already saved identically
            }
            return Some(PendingLoginCapture {
                tab_id: tab_id.to_string(),
                origin,
                username: existing.username.clone(),
                password: password.to_string(),
                existing_id: Some(existing.id.clone()),
                is_update: true,
            });
        }
        Some(PendingLoginCapture {
            tab_id: tab_id.to_string(),
            origin,
            username: user,
            password: password.to_string(),
            existing_id: None,
            is_update: false,
        })
    }

    pub fn upsert_entry(&self, input: UpsertPasswordInput) -> Result<PasswordEntry, String> {
        let origin = normalize_origin(&input.origin)
            .ok_or_else(|| "Enter a valid http:// or https:// website URL".to_string())?;
        if input.password.is_empty() {
            return Err("Password cannot be empty".to_string());
        }
        let username = input.username.trim().to_string();
        let title = if input.title.trim().is_empty() {
            origin_host(&origin)
        } else {
            input.title.trim().to_string()
        };
        let totp_clean = extract_totp_secret(&input.totp_secret);
        if !totp_clean.is_empty() && base32_decode(&totp_clean).is_none() {
            return Err("Invalid 2FA TOTP secret (expected Base32)".to_string());
        }
        let category = match input.category.trim().to_ascii_lowercase().as_str() {
            "work" | "finance" | "social" | "dev" | "other" => input.category.trim().to_ascii_lowercase(),
            _ => "login".to_string(),
        };
        let tags: Vec<String> = input
            .tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .take(12)
            .collect();

        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        let (saved, env) = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let now = now_unix();

            let target_idx = if let Some(ref id) = input.id {
                if !id.trim().is_empty() {
                    payload.entries.iter().position(|e| e.id == *id)
                } else {
                    payload
                        .entries
                        .iter()
                        .position(|e| e.origin == origin && e.username.eq_ignore_ascii_case(&username))
                }
            } else {
                payload
                    .entries
                    .iter()
                    .position(|e| e.origin == origin && e.username.eq_ignore_ascii_case(&username))
            };

            let saved = if let Some(idx) = target_idx {
                let entry = &mut payload.entries[idx];
                if entry.password != input.password {
                    entry.password_history.insert(
                        0,
                        PasswordHistoryItem {
                            password: entry.password.clone(),
                            replaced_at_unix: now,
                        },
                    );
                    entry.password_history.truncate(MAX_PASSWORD_HISTORY);
                }
                entry.title = title;
                entry.origin = origin;
                entry.username = username;
                entry.password = input.password;
                entry.notes = input.notes;
                entry.totp_secret = totp_clean;
                entry.category = category;
                entry.tags = tags;
                entry.favorite = input.favorite;
                entry.updated_at_unix = now;
                entry.clone()
            } else {
                let entry = PasswordEntry {
                    id: Uuid::new_v4().to_string(),
                    title,
                    origin,
                    username,
                    password: input.password,
                    notes: input.notes,
                    totp_secret: totp_clean,
                    category,
                    tags,
                    favorite: input.favorite,
                    password_history: Vec::new(),
                    created_at_unix: now,
                    updated_at_unix: now,
                    last_used_unix: now,
                    use_count: 0,
                };
                payload.entries.push(entry.clone());
                entry
            };

            // Also remove from never-save list if user explicitly saves this origin
            payload.settings.never_save_origins.retain(|o| o != &saved.origin);
            let settings_cache = payload.settings.clone();
            let entry_count = payload.entries.len();
            st.settings_cache = settings_cache;
            st.entry_count_cache = entry_count;
            st.last_activity_unix = now;
            let env = self.seal_payload_locked(&mut st)?;
            (saved, env)
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(saved)
    }

    pub fn mark_used(&self, id: &str) {
        let Ok(_guard) = self.write_lock.try_lock() else {
            return;
        };
        let env_opt = {
            let Ok(mut st) = self.inner.write() else {
                return;
            };
            let Some(payload) = st.payload.as_mut() else {
                return;
            };
            let Some(entry) = payload.entries.iter_mut().find(|e| e.id == id) else {
                return;
            };
            entry.last_used_unix = now_unix();
            entry.use_count = entry.use_count.saturating_add(1);
            st.last_activity_unix = now_unix();
            self.seal_payload_locked(&mut st).ok()
        };
        if let Some(env) = env_opt {
            let _ = self.write_envelope(&env);
        }
    }

    pub fn delete_entry(&self, id: &str) -> Result<bool, String> {
        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        let (removed, env_opt) = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let before = payload.entries.len();
            payload.entries.retain(|e| e.id != id);
            let after = payload.entries.len();
            let removed = after != before;
            if removed {
                st.entry_count_cache = after;
                st.last_activity_unix = now_unix();
                (true, Some(self.seal_payload_locked(&mut st)?))
            } else {
                (false, None)
            }
        };
        if let Some(env) = env_opt {
            self.write_envelope(&env)?;
            self.bump_epoch();
        }
        Ok(removed)
    }

    /// Returns metadata-only credential counts per exact normalized host without exposing any secrets.
    /// Second tuple element indicates whether the vault is currently unlocked.
    pub fn list_host_counts(&self) -> (HashMap<String, usize>, bool) {
        self.check_auto_lock();
        let Ok(st) = self.inner.read() else {
            return (HashMap::new(), false);
        };
        let Some(payload) = st.payload.as_ref() else {
            return (HashMap::new(), false);
        };
        let mut counts: HashMap<String, usize> = HashMap::new();
        for entry in &payload.entries {
            if let Some(host) = normalize_site_host(&entry.origin) {
                *counts.entry(host).or_insert(0) += 1;
            }
        }
        (counts, true)
    }

    /// Removes all saved credentials whose origin host exactly matches one of `hosts`.
    /// Requires the vault to be unlocked; seals and persists atomically.
    pub fn delete_by_hosts(&self, hosts: &[String]) -> Result<usize, String> {
        let targets: std::collections::HashSet<String> = hosts
            .iter()
            .filter_map(|h| normalize_site_host(h))
            .collect();
        if targets.is_empty() {
            return Ok(0);
        }
        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        let (removed, env_opt) = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let before = payload.entries.len();
            payload.entries.retain(|e| !site_host_matches(&e.origin, &targets));
            let after = payload.entries.len();
            let removed = before.saturating_sub(after);
            if removed > 0 {
                st.entry_count_cache = after;
                st.last_activity_unix = now_unix();
                (removed, Some(self.seal_payload_locked(&mut st)?))
            } else {
                (0, None)
            }
        };
        if let Some(env) = env_opt {
            self.write_envelope(&env)?;
            self.bump_epoch();
        }
        Ok(removed)
    }

    pub fn toggle_favorite(&self, id: &str) -> Result<bool, String> {
        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        let (fav, env) = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let entry = payload
                .entries
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| "Entry not found".to_string())?;
            entry.favorite = !entry.favorite;
            let fav = entry.favorite;
            st.last_activity_unix = now_unix();
            (fav, self.seal_payload_locked(&mut st)?)
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(fav)
    }

    /// Exports Chrome/Edge/Brave/Firefox-compatible RFC 4180 CSV.
    pub fn export_csv(&self) -> Result<String, String> {
        self.check_auto_lock();
        let st = self.inner.read().map_err(|_| "Vault lock poisoned")?;
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        let mut out = String::from("name,url,username,password,note,totp\r\n");
        for e in &payload.entries {
            out.push_str(&csv_escape(&e.title));
            out.push(',');
            out.push_str(&csv_escape(&e.origin));
            out.push(',');
            out.push_str(&csv_escape(&e.username));
            out.push(',');
            out.push_str(&csv_escape(&e.password));
            out.push(',');
            out.push_str(&csv_escape(&e.notes));
            out.push(',');
            out.push_str(&csv_escape(&e.totp_secret));
            out.push_str("\r\n");
        }
        Ok(out)
    }

    /// Imports RFC 4180 CSV from Chrome / Edge / Brave / Firefox / Kestrel exports.
    pub fn import_csv(&self, csv_text: &str) -> Result<ImportResult, String> {
        let rows = parse_csv(csv_text);
        if rows.is_empty() {
            return Err("CSV file is empty".to_string());
        }
        let header: Vec<String> = rows[0]
            .iter()
            .map(|h| h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase())
            .collect();
        let idx_of = |names: &[&str]| -> Option<usize> {
            header.iter().position(|h| names.iter().any(|n| h == n))
        };
        let i_url = idx_of(&["url", "origin", "website", "uri", "hostname"]);
        let i_user = idx_of(&["username", "user", "email", "login_username"]);
        let i_pass = idx_of(&["password", "pass", "login_password"]);
        let i_name = idx_of(&["name", "title", "site"]);
        let i_note = idx_of(&["note", "notes", "comment"]);
        let i_totp = idx_of(&["totp", "otp", "totp_secret"]);

        let (Some(i_url), Some(i_pass)) = (i_url, i_pass) else {
            return Err("CSV must include url and password columns (Chrome/Edge/Firefox format)".to_string());
        };

        let _guard = self.write_lock.lock().map_err(|_| "Vault write lock poisoned")?;
        let (res, env) = {
            let mut st = self.inner.write().map_err(|_| "Vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let now = now_unix();
            let mut imported = 0usize;
            let mut updated = 0usize;
            let mut skipped = 0usize;

            for row in rows.iter().skip(1) {
                let raw_url = row.get(i_url).map(|s| s.as_str()).unwrap_or("");
                let pass = row.get(i_pass).map(|s| s.as_str()).unwrap_or("");
                let Some(origin) = normalize_origin(raw_url) else {
                    skipped += 1;
                    continue;
                };
                if pass.is_empty() {
                    skipped += 1;
                    continue;
                }
                let user = i_user
                    .and_then(|i| row.get(i))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let title = i_name
                    .and_then(|i| row.get(i))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| origin_host(&origin));
                let notes = i_note
                    .and_then(|i| row.get(i))
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let totp_secret = i_totp
                    .and_then(|i| row.get(i))
                    .map(|s| extract_totp_secret(s))
                    .filter(|s| s.is_empty() || base32_decode(s).is_some())
                    .unwrap_or_default();

                if let Some(existing) = payload
                    .entries
                    .iter_mut()
                    .find(|e| e.origin == origin && e.username.eq_ignore_ascii_case(&user))
                {
                    if existing.password != pass {
                        existing.password_history.insert(
                            0,
                            PasswordHistoryItem {
                                password: existing.password.clone(),
                                replaced_at_unix: now,
                            },
                        );
                        existing.password_history.truncate(MAX_PASSWORD_HISTORY);
                        existing.password = pass.to_string();
                        existing.updated_at_unix = now;
                        if !notes.is_empty() { existing.notes = notes; }
                        if !totp_secret.is_empty() { existing.totp_secret = totp_secret; }
                        updated += 1;
                    } else {
                        skipped += 1;
                    }
                } else {
                    payload.entries.push(PasswordEntry {
                        id: Uuid::new_v4().to_string(),
                        title,
                        origin,
                        username: user,
                        password: pass.to_string(),
                        notes,
                        totp_secret,
                        category: "login".to_string(),
                        tags: vec!["imported".to_string()],
                        favorite: false,
                        password_history: Vec::new(),
                        created_at_unix: now,
                        updated_at_unix: now,
                        last_used_unix: now,
                        use_count: 0,
                    });
                    imported += 1;
                }
            }

            let entry_count = payload.entries.len();
            st.entry_count_cache = entry_count;
            st.last_activity_unix = now;
            let env = self.seal_payload_locked(&mut st)?;
            (
                ImportResult {
                    imported,
                    updated,
                    skipped,
                },
                env,
            )
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(res)
    }

    fn seal_payload_locked(&self, st: &mut VaultInner) -> Result<VaultEnvelope, String> {
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        let mk = st.master_key.ok_or_else(|| "Vault key unavailable".to_string())?;
        let plain = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        let (iv, ct, mac) = encrypt_etm(&mk, &plain);
        let prev = st.envelope.as_ref();
        let env = VaultEnvelope {
            version: VAULT_FILE_VERSION,
            key_mode: st.key_mode.clone(),
            salt_b64: prev.map(|e| e.salt_b64.clone()).unwrap_or_default(),
            iterations: prev.map(|e| e.iterations).unwrap_or(0),
            wrapped_key_b64: prev.map(|e| e.wrapped_key_b64.clone()).unwrap_or_default(),
            iv_b64: b64_encode(&iv),
            ciphertext_b64: b64_encode(&ct),
            mac_b64: b64_encode(&mac),
        };
        st.envelope = Some(env.clone());
        Ok(env)
    }

    fn write_envelope(&self, env: &VaultEnvelope) -> Result<(), String> {
        if let Some(parent) = self.storage_file.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let json = serde_json::to_vec(env).map_err(|e| e.to_string())?;
        let tmp_path = self.storage_file.with_file_name(format!(
            "{}.tmp",
            self.storage_file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("passwords.vault")
        ));
        fs::write(&tmp_path, &json).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp_path, &self.storage_file).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            e.to_string()
        })
    }
}

pub(crate) fn wrap_device_key(key: &[u8; 32]) -> (String, String) {
    if let Some(protected) = win_dpapi::protect(key) {
        ("dpapi".to_string(), b64_encode(&protected))
    } else {
        ("local".to_string(), b64_encode(key))
    }
}

pub(crate) fn unwrap_device_key(key_mode: &str, wrapped_b64: &str) -> Option<[u8; 32]> {
    let raw = b64_decode(wrapped_b64)?;
    let bytes = if key_mode == "dpapi" {
        win_dpapi::unprotect(&raw)?
    } else if key_mode == "local" {
        raw
    } else {
        return None;
    };
    if bytes.len() != 32 {
        return None;
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&bytes);
    Some(k)
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    if !row.iter().all(|s| s.is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if !row.iter().all(|s| s.is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if !row.iter().all(|s| s.is_empty()) {
            rows.push(row);
        }
    }
    rows
}

impl BrowserModule for PasswordStoreModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.password_store",
            name: "Encrypted Password Vault & Autofill",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read(&self.storage_file) {
                if let Ok(env) = serde_json::from_slice::<VaultEnvelope>(&raw) {
                    if env.key_mode == "master" {
                        if let Ok(mut st) = self.inner.write() {
                            st.has_master_password = true;
                            st.key_mode = "master".to_string();
                            st.master_key = None;
                            st.payload = None;
                            st.envelope = Some(env);
                        }
                        self.bump_epoch();
                        return Ok(());
                    }
                    if let Some(mk) = unwrap_device_key(&env.key_mode, &env.wrapped_key_b64) {
                        if let (Some(iv), Some(ct), Some(mac)) = (
                            b64_decode(&env.iv_b64),
                            b64_decode(&env.ciphertext_b64),
                            b64_decode(&env.mac_b64),
                        ) {
                            if let Ok(pt) = decrypt_etm(&mk, &iv, &ct, &mac) {
                                if let Ok(payload) = serde_json::from_slice::<VaultPayload>(&pt) {
                                    if let Ok(mut st) = self.inner.write() {
                                        st.master_key = Some(mk);
                                        st.has_master_password = false;
                                        st.key_mode = env.key_mode.clone();
                                        st.entry_count_cache = payload.entries.len();
                                        st.settings_cache = payload.settings.clone();
                                        st.payload = Some(payload);
                                        st.envelope = Some(env);
                                        st.last_activity_unix = now_unix();
                                    }
                                    self.bump_epoch();
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            }
        }
        // Initialize fresh encrypted vault wrapped with Windows DPAPI (or local key on non-Windows)
        let mk = random_bytes_32();
        let (key_mode, wrapped_key_b64) = wrap_device_key(&mk);
        let default_payload = VaultPayload::default();
        let plain = serde_json::to_vec(&default_payload).unwrap_or_else(|_| b"{}".to_vec());
        let (iv, ct, mac) = encrypt_etm(&mk, &plain);
        let env = VaultEnvelope {
            version: VAULT_FILE_VERSION,
            key_mode: key_mode.clone(),
            salt_b64: String::new(),
            iterations: 0,
            wrapped_key_b64,
            iv_b64: b64_encode(&iv),
            ciphertext_b64: b64_encode(&ct),
            mac_b64: b64_encode(&mac),
        };
        if let Ok(mut st) = self.inner.write() {
            st.master_key = Some(mk);
            st.has_master_password = false;
            st.key_mode = key_mode;
            st.entry_count_cache = 0;
            st.settings_cache = default_payload.settings.clone();
            st.payload = Some(default_payload);
            st.envelope = Some(env.clone());
            st.last_activity_unix = now_unix();
        }
        let _ = self.write_envelope(&env);
        self.bump_epoch();
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
