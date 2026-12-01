//! Streaming MD5, SHA-1 and SHA-256, computed in a single pass over the file.
//!
//! Deliberately dependency-free: the published build is four binaries plus
//! assets, and a properties-window convenience feature must not pull a new
//! crate (or a network fetch) into `Cargo.lock`. All three digests are fed
//! from the same 64 KiB read, so hashing a large file costs one I/O pass.
//!
//! Only the classic definitions are implemented (RFC 1321 / FIPS 180-4).
//! They are identification checksums: matching a hash proves the bytes equal
//! the supplied reference, NOT that the file is free of malware.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digests {
    pub md5: String,
    pub sha1: String,
    pub sha256: String,
}

/// What a background hash job ended up producing. `Cancelled` is kept
/// distinct from `Failed` so closing the dialog never leaves a red error
/// behind for the next file.
#[derive(Clone, Debug)]
pub enum Outcome {
    Done(Digests),
    Cancelled,
    Failed(String),
}

/// MD5 publishes its state words LITTLE-endian, SHA-1 BIG-endian. Formatting
/// both with `{:08x}` silently byte-swaps every MD5 word.
fn hex_le(state: &[u32]) -> String {
    let mut s = String::with_capacity(state.len() * 8);
    for w in state {
        for b in w.to_le_bytes() { s.push_str(&format!("{b:02x}")); }
    }
    s
}

fn hex_be(state: &[u32]) -> String {
    let mut s = String::with_capacity(state.len() * 8);
    for w in state { s.push_str(&format!("{w:08x}")); }
    s
}

// ---------------------------------------------------------------------------
// MD5 (RFC 1321)
// ---------------------------------------------------------------------------

/// T[i] = floor(abs(sin(i + 1)) * 2^32).
const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee,
    0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be,
    0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa,
    0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
    0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
    0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05,
    0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039,
    0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1,
    0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

fn md5_block(state: &mut [u32; 4], block: &[u8]) {
    let mut m = [0u32; 16];
    for (i, w) in m.iter_mut().enumerate() {
        let j = i * 4;
        *w = u32::from_le_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let (f, g) = match i {
            0..=15 => ((b & c) | (!b & d), i),
            16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let sum = a
            .wrapping_add(f)
            .wrapping_add(MD5_K[i])
            .wrapping_add(m[g]);
        let nb = b.wrapping_add(sum.rotate_left(MD5_S[i]));
        a = d;
        d = c;
        c = b;
        b = nb;
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}

pub struct Md5 {
    state: [u32; 4],
    buf: Vec<u8>,
    len: u64,
}

impl Md5 {
    pub fn new() -> Self {
        Self { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476], buf: Vec::with_capacity(64), len: 0 }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        let mut at = 0;
        while at < data.len() {
            let take = (64 - self.buf.len()).min(data.len() - at);
            self.buf.extend_from_slice(&data[at..at + take]);
            at += take;
            if self.buf.len() == 64 {
                let block = std::mem::take(&mut self.buf);
                md5_block(&mut self.state, &block);
                self.buf = Vec::with_capacity(64);
            }
        }
    }

    pub fn finish_hex(mut self) -> String {
        let bits = self.len.wrapping_mul(8);
        self.buf.push(0x80);
        while self.buf.len() % 64 != 56 { self.buf.push(0); }
        self.buf.extend_from_slice(&bits.to_le_bytes());
        for chunk in self.buf.chunks(64) { md5_block(&mut self.state, chunk); }
        hex_le(&self.state)
    }
}

// ---------------------------------------------------------------------------
// SHA-1 (FIPS 180-4)
// ---------------------------------------------------------------------------

fn sha1_block(state: &mut [u32; 5], block: &[u8]) {
    let mut w = [0u32; 80];
    for (i, v) in w.iter_mut().take(16).enumerate() {
        let j = i * 4;
        *v = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
    }
    for t in 16..80 {
        w[t] = (w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (t, &wt) in w.iter().enumerate() {
        let (f, k) = match t {
            0..=19 => ((b & c) | (!b & d), 0x5a827999u32),
            20..=39 => (b ^ c ^ d, 0x6ed9eba1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6),
        };
        let temp = a.rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(wt);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = temp;
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
}

pub struct Sha1 {
    state: [u32; 5],
    buf: Vec<u8>,
    len: u64,
}

impl Sha1 {
    pub fn new() -> Self {
        Self { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0], buf: Vec::with_capacity(64), len: 0 }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        let mut at = 0;
        while at < data.len() {
            let take = (64 - self.buf.len()).min(data.len() - at);
            self.buf.extend_from_slice(&data[at..at + take]);
            at += take;
            if self.buf.len() == 64 {
                let block = std::mem::take(&mut self.buf);
                sha1_block(&mut self.state, &block);
                self.buf = Vec::with_capacity(64);
            }
        }
    }

    pub fn finish_hex(mut self) -> String {
        let bits = self.len.wrapping_mul(8);
        self.buf.push(0x80);
        while self.buf.len() % 64 != 56 { self.buf.push(0); }
        self.buf.extend_from_slice(&bits.to_be_bytes());
        for chunk in self.buf.chunks(64) { sha1_block(&mut self.state, chunk); }
        hex_be(&self.state)
    }
}

// ---------------------------------------------------------------------------
// SHA-256 (FIPS 180-4)
// ---------------------------------------------------------------------------

/// Round constants: first 32 bits of the fractional parts of the cube roots
/// of the first 64 primes. Generated, not transcribed.
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5,
    0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
    0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
    0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_block(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for (i, v) in w.iter_mut().take(16).enumerate() {
        let j = i * 4;
        *v = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
    }
    for t in 16..64 {
        let x = w[t - 15];
        let y = w[t - 2];
        let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
        w[t] = w[t - 16].wrapping_add(s0).wrapping_add(w[t - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for t in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let t1 = h.wrapping_add(s1).wrapping_add(ch)
            .wrapping_add(SHA256_K[t]).wrapping_add(w[t]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        h = g; g = f; f = e; e = d.wrapping_add(t1);
        d = c; c = b; b = a; a = t1.wrapping_add(t2);
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *s = s.wrapping_add(v);
    }
}

pub struct Sha256 {
    state: [u32; 8],
    buf: Vec<u8>,
    len: u64,
}

impl Sha256 {
    pub fn new() -> Self {
        Self { state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], buf: Vec::with_capacity(64), len: 0 }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        let mut at = 0;
        while at < data.len() {
            let take = (64 - self.buf.len()).min(data.len() - at);
            self.buf.extend_from_slice(&data[at..at + take]);
            at += take;
            if self.buf.len() == 64 {
                let block = std::mem::take(&mut self.buf);
                sha256_block(&mut self.state, &block);
                self.buf = Vec::with_capacity(64);
            }
        }
    }

    pub fn finish_hex(mut self) -> String {
        let bits = self.len.wrapping_mul(8);
        self.buf.push(0x80);
        while self.buf.len() % 64 != 56 { self.buf.push(0); }
        self.buf.extend_from_slice(&bits.to_be_bytes());
        for chunk in self.buf.chunks(64) { sha256_block(&mut self.state, chunk); }
        hex_be(&self.state)
    }
}

// ---------------------------------------------------------------------------
// Reference checksums and verdict
// ---------------------------------------------------------------------------

/// Hashes extracted from a checksum manifest (`.sha256`, `.md5`, `.sfv`,
/// `Get-FileHash` output, or a plain pasted hash).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Expected {
    pub md5: Option<String>,
    pub sha1: Option<String>,
    pub sha256: Option<String>,
    /// Human-readable origin, e.g. `校验文件：ubuntu.iso.sha256`.
    pub source: String,
    /// True when the chosen entry explicitly names the target file.
    pub matched_name: bool,
}

impl Expected {
    pub fn is_empty(&self) -> bool {
        self.md5.is_none() && self.sha1.is_none() && self.sha256.is_none()
    }
    pub fn count(&self) -> usize {
        [&self.md5, &self.sha1, &self.sha256].iter()
            .filter(|x| x.is_some()).count()
    }
}

/// Strip separators / whitespace and return a lowercase digest plus its
/// algorithm length. Rejects anything that is not exactly 32, 40 or 64 hex
/// digits so a truncated checksum can never produce a false "safe" verdict.
pub fn normalize_hash(input: &str) -> Option<(usize, String)> {
    let clean: String = input.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match clean.len() {
        32 | 40 | 64 => Some((clean.len(), clean)),
        _ => None,
    }
}

/// Longest contiguous hex run in a line. Labels such as `SHA256` only yield
/// short runs (`256`) and are therefore ignored automatically.
fn hex_runs(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in line.chars() {
        if c.is_ascii_hexdigit() {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() { out.push(cur); }
    out
}

/// Parse a checksum manifest. Lines naming `target` (basename, case
/// insensitive) win over anonymous hashes, so a multi-line `.sha256` file
/// picks the right entry. SHA-512 / BLAKE3 lines are skipped: their 64-hex
/// digests are NOT SHA-256 and must never be compared against it.
pub fn parse_expected(text: &str, target: &str) -> Expected {
    let needle = target.to_ascii_lowercase();
    let mut found: Vec<(bool, usize, String)> = Vec::new();
    for line in text.lines().take(4096) {
        let low = line.to_ascii_lowercase();
        if low.contains("sha512") || low.contains("sha-512")
            || low.contains("sha384") || low.contains("blake")
            || low.contains("crc32") || low.contains("crc-32") {
            continue;
        }
        let name_match = !needle.is_empty() && low.contains(&needle);
        for run in hex_runs(&low) {
            let n = run.len();
            if n != 32 && n != 40 && n != 64 { continue; }
            // A 64-hex digest on an MD5/SHA-1 labelled line is a truncated
            // or unrelated value; skip rather than mislabel it.
            if n == 64 && (low.contains("md5") || low.contains("sha1") || low.contains("sha-1")) {
                continue;
            }
            if n == 40 && low.contains("md5") { continue; }
            if n == 32 && (low.contains("sha256") || low.contains("sha-256")) { continue; }
            found.push((name_match, n, run));
        }
    }
    // Prefer entries that name the target file, then stronger algorithms.
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut out = Expected {
        matched_name: found.first().map(|f| f.0).unwrap_or(false),
        ..Default::default()
    };
    for (_, n, hex) in found {
        match n {
            32 => if out.md5.is_none() { out.md5 = Some(hex); },
            40 => if out.sha1.is_none() { out.sha1 = Some(hex); },
            64 if out.sha256.is_none() => { out.sha256 = Some(hex); },
            _ => {}
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row { Match, Mismatch, Missing }

/// Safe = SHA-256 matches. Weak = only MD5 / SHA-1 match (still identical
/// bytes, but those algorithms are collision-prone). Unsafe = any mismatch.
/// Unknown = no reference supplied at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict { Safe, Weak, Unsafe, Unknown }

#[derive(Clone, Debug)]
pub struct Comparison {
    pub md5: Row,
    pub sha1: Row,
    pub sha256: Row,
    pub verdict: Verdict,
    pub matched: usize,
    pub mismatched: usize,
}

fn row(actual: &str, expected: &Option<String>) -> Row {
    match expected {
        None => Row::Missing,
        Some(e) if e.eq_ignore_ascii_case(actual) => Row::Match,
        Some(_) => Row::Mismatch,
    }
}

/// Pure comparison: no I/O, no UI, easy to regression-test.
pub fn compare(d: &Digests, e: &Expected) -> Comparison {
    let md5 = row(&d.md5, &e.md5);
    let sha1 = row(&d.sha1, &e.sha1);
    let sha256 = row(&d.sha256, &e.sha256);
    let rows = [md5, sha1, sha256];
    let matched = rows.iter().filter(|r| **r == Row::Match).count();
    let mismatched = rows.iter().filter(|r| **r == Row::Mismatch).count();
    let verdict = if mismatched > 0 { Verdict::Unsafe }
        else if sha256 == Row::Match { Verdict::Safe }
        else if matched > 0 { Verdict::Weak }
        else { Verdict::Unknown };
    Comparison { md5, sha1, sha256, verdict, matched, mismatched }
}

// ---------------------------------------------------------------------------
// File pass
// ---------------------------------------------------------------------------

const CHUNK: usize = 64 * 1024;

/// Hashes a regular file once, reporting bytes read so the properties window
/// can show a live percentage. A cancellation flag lets a closed dialog stop
/// a long job instead of leaving a worker running over a huge file.
pub fn compute_file(
    path: &Path,
    read: &AtomicU64,
    cancel: &AtomicBool,
) -> Outcome {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Outcome::Failed(format!("无法读取文件：{e}")),
    };
    if meta.is_dir() { return Outcome::Failed("文件夹不支持校验值".into()); }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return Outcome::Failed(format!("无法打开文件：{e}")),
    };
    let mut src = BufReader::with_capacity(CHUNK, file);
    let mut md5 = Md5::new();
    let mut sha1 = Sha1::new();
    let mut sha256 = Sha256::new();
    let mut buf = [0u8; CHUNK];
    loop {
        if cancel.load(Ordering::Relaxed) { return Outcome::Cancelled; }
        let n = match src.read(&mut buf) {
            Ok(n) => n,
            Err(e) => return Outcome::Failed(format!("读取中断：{e}")),
        };
        if n == 0 { break; }
        md5.update(&buf[..n]);
        sha1.update(&buf[..n]);
        sha256.update(&buf[..n]);
        read.fetch_add(n as u64, Ordering::Relaxed);
    }
    Outcome::Done(Digests {
        md5: md5.finish_hex(),
        sha1: sha1.finish_hex(),
        sha256: sha256.finish_hex(),
    })
}

pub fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md5_of(s: &str) -> String {
        let mut h = Md5::new();
        h.update(s.as_bytes());
        h.finish_hex()
    }
    fn sha1_of(s: &str) -> String {
        let mut h = Sha1::new();
        h.update(s.as_bytes());
        h.finish_hex()
    }

    #[test]
    fn md5_standard_vectors() {
        assert_eq!(md5_of(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_of("a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_of("abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_of("message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(md5_of("abcdefghijklmnopqrstuvwxyz"), "c3fcd3d76192e4007dfb496cca67e13b");
        assert_eq!(md5_of("1234567890".repeat(8).as_str()), "57edf4a22be3c955ac49da2e2107b67a");
    }

    #[test]
    fn sha1_standard_vectors() {
        assert_eq!(sha1_of(""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_of("abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_of("The quick brown fox jumps over the lazy dog"),
                   "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12");
        assert_eq!(sha1_of(&"a".repeat(1_000_000)),
                   "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    #[test]
    fn block_boundaries_are_correct() {
        // 55/56/64/65 bytes straddle the padding boundary for both algorithms.
        for n in [55usize, 56, 63, 64, 65, 119, 120, 128] {
            let s = (0..n).map(|i| (b'a' + (i % 26) as u8) as char).collect::<String>();
            // Compare the incremental (streaming) path against a one-shot feed.
            let mut m = Md5::new();
            for ch in s.as_bytes().chunks(7) { m.update(ch); }
            assert_eq!(m.finish_hex(), md5_of(&s), "md5 streaming mismatch at {n}");
            let mut h = Sha1::new();
            for ch in s.as_bytes().chunks(11) { h.update(ch); }
            assert_eq!(h.finish_hex(), sha1_of(&s), "sha1 streaming mismatch at {n}");
        }
    }

    #[test]
    fn file_pass_computes_both_digests() {
        let dir = std::env::temp_dir().join("zf-hash-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("abc.txt");
        std::fs::write(&p, b"abc").unwrap();
        let read = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);
        match compute_file(&p, &read, &cancel) {
            Outcome::Done(d) => {
                assert_eq!(d.md5, "900150983cd24fb0d6963f7d28e17f72");
                assert_eq!(d.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
                assert_eq!(read.load(Ordering::Relaxed), 3);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let _ = std::fs::remove_file(&p);
        assert_eq!(file_len(&p), 0);
    }

    #[test]
    fn cancelled_job_never_reports_an_error() {
        let dir = std::env::temp_dir().join("zf-hash-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("cancel.bin");
        std::fs::write(&p, vec![0u8; 8]).unwrap();
        let read = AtomicU64::new(0);
        let cancel = AtomicBool::new(true);
        assert!(matches!(compute_file(&p, &read, &cancel), Outcome::Cancelled));
        let _ = std::fs::remove_file(&p);
    }
    fn sha256_of(s: &str) -> String {
        let mut h = Sha256::new();
        h.update(s.as_bytes());
        h.finish_hex()
    }

    #[test]
    fn sha256_standard_vectors() {
        assert_eq!(sha256_of(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_of("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256_of("The quick brown fox jumps over the lazy dog"),
            "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592");
        assert_eq!(sha256_of("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }

    #[test]
    fn sha256_streaming_matches_oneshot_at_block_boundaries() {
        for n in [55usize, 56, 63, 64, 65, 119, 120, 128, 1000] {
            let s = (0..n).map(|i| (b'a' + (i % 26) as u8) as char).collect::<String>();
            let mut h = Sha256::new();
            for ch in s.as_bytes().chunks(13) { h.update(ch); }
            assert_eq!(h.finish_hex(), sha256_of(&s), "sha256 streaming mismatch at {n}");
        }
    }

    #[test]
    fn file_pass_computes_sha256_too() {
        let dir = std::env::temp_dir().join("zf-hash-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("abc256.txt");
        std::fs::write(&p, b"abc").unwrap();
        let read = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);
        match compute_file(&p, &read, &cancel) {
            Outcome::Done(d) => assert_eq!(d.sha256,
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            other => panic!("unexpected outcome: {other:?}"),
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn normalize_hash_rejects_truncated_or_formatted_garbage() {
        assert_eq!(normalize_hash("BA78 16BF 8F01"), None);
        assert_eq!(normalize_hash("abc"), None);
        let full = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(normalize_hash(full).unwrap().0, 64);
        let spaced = format!("{} {}", &full[..32], &full[32..]);
        let (n, h) = normalize_hash(&spaced).unwrap();
        assert_eq!(n, 64);
        assert_eq!(h, full);
        assert_eq!(normalize_hash(&full.to_uppercase()).unwrap().1, full);
    }

    #[test]
    fn parses_common_checksum_manifest_formats() {
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let md5 = "900150983cd24fb0d6963f7d28e17f72";
        // GNU sha256sum
        let e = parse_expected(&format!("{sha}  abc.txt\n"), "abc.txt");
        assert_eq!(e.sha256.as_deref(), Some(sha));
        assert!(e.matched_name);
        // BSD / PowerShell style
        let e = parse_expected(&format!("SHA256 (abc.txt) = {sha}\n"), "abc.txt");
        assert_eq!(e.sha256.as_deref(), Some(sha));
        // Multi-line: pick the line naming the target
        let other = "1111111111111111111111111111111111111111111111111111111111111111";
        let e = parse_expected(&format!("{other}  other.iso\n{sha} *abc.txt\n"), "abc.txt");
        assert_eq!(e.sha256.as_deref(), Some(sha));
        // MD5 manifest and mixed algorithms
        let e = parse_expected(&format!("MD5 (abc.txt) = {md5}\n{sha}  abc.txt\n"), "abc.txt");
        assert_eq!(e.md5.as_deref(), Some(md5));
        assert_eq!(e.sha256.as_deref(), Some(sha));
        // SHA-512 / BLAKE3 must not be mistaken for SHA-256
        let e = parse_expected(&format!("SHA512 (abc.txt) = {}\n", "a".repeat(128)), "abc.txt");
        assert!(e.is_empty());
        // A bare pasted hash is valid too
        let e = parse_expected(sha, "");
        assert_eq!(e.sha256.as_deref(), Some(sha));
        assert_eq!(e.count(), 1);
    }

    fn digests() -> Digests {
        Digests {
            md5: "900150983cd24fb0d6963f7d28e17f72".into(),
            sha1: "a9993e364706816aba3e25717850c26c9cd0d89d".into(),
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        }
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn verdict_covers_all_four_outcomes() {
        let d = digests();
        assert_eq!(compare(&d, &Expected::default()).verdict, Verdict::Unknown);

        let mut e = Expected::default();
        e.sha256 = Some(d.sha256.clone());
        let c = compare(&d, &e);
        assert_eq!(c.verdict, Verdict::Safe);
        assert_eq!(c.sha256, Row::Match);
        assert_eq!(c.md5, Row::Missing);

        let mut e = Expected::default();
        e.md5 = Some(d.md5.clone());
        assert_eq!(compare(&d, &e).verdict, Verdict::Weak);

        let mut e = Expected::default();
        e.sha256 = Some("0".repeat(64));
        e.sha1 = Some(d.sha1.clone());
        let c = compare(&d, &e);
        assert_eq!(c.verdict, Verdict::Unsafe);
        assert_eq!(c.mismatched, 1);
        assert_eq!(c.matched, 1);

        // Case-insensitive comparison, uppercase manifests are common.
        let mut e = Expected::default();
        e.sha256 = Some(d.sha256.to_uppercase());
        assert_eq!(compare(&d, &e).verdict, Verdict::Safe);
    }

    /// The exact path the UI takes: read a .sha256 manifest, pick the entry
    /// naming the target, compare against compute_file(), show a verdict.
    #[test]
    fn checksum_file_end_to_end_reports_safe_and_unsafe() {
        let dir = std::env::temp_dir().join("zf-hash-e2e");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("demo.iso");
        std::fs::write(&file, b"ZenFile verification payload").unwrap();
        let read = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);
        let d = match compute_file(&file, &read, &cancel) {
            Outcome::Done(d) => d,
            other => panic!("unexpected outcome: {other:?}"),
        };

        // Correct manifest, GNU sha256sum style.
        let good = format!("{}  demo.iso
", d.sha256);
        let e = parse_expected(&good, "demo.iso");
        assert!(e.matched_name);
        assert_eq!(e.sha256.as_deref(), Some(d.sha256.as_str()));
        assert_eq!(compare(&d, &e).verdict, Verdict::Safe);

        // Wrong manifest must be Unsafe, even when other lines are correct.
        let bad = format!("{}  other.iso
{}  demo.iso
", d.sha256, "0".repeat(64));
        let e = parse_expected(&bad, "demo.iso");
        assert_eq!(compare(&d, &e).verdict, Verdict::Unsafe);

        // Uppercase + MD5-only manifest resolves to the weaker verdict.
        let md5 = format!("MD5 (demo.iso) = {}
", d.md5.to_uppercase());
        let e = parse_expected(&md5, "demo.iso");
        assert_eq!(compare(&d, &e).verdict, Verdict::Weak);

        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
    }

}
