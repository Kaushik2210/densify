//! A streaming ZIP of finished jobs' results, for "download all".
//!
//! Entries are stored, not deflated (the results are compressed already), so
//! the archive's length is known before its first byte and the browser shows
//! real progress. CRC-32s are computed while streaming and written after each
//! entry (a data descriptor) and in the central directory. ZIP64 records
//! appear only where sizes or offsets need them.

use std::path::PathBuf;

use axum::body::Bytes;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

/// One file in the archive.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Its name in the archive: unique, no folders.
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    /// Unix seconds, shown as the file's date.
    pub modified: i64,
}

const MAX32: u64 = 0xFFFF_FFFF;
const LOCAL: u32 = 0x0403_4b50;
const DESCRIPTOR: u32 = 0x0807_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END64: u32 = 0x0606_4b50;
const LOCATOR64: u32 = 0x0706_4b50;
const END: u32 = 0x0605_4b50;
/// A data descriptor follows the data; names are UTF-8.
const FLAGS: u16 = 0x0008 | 0x0800;

/// The archive's layout, worked out before anything is sent.
pub struct Plan {
    entries: Vec<Entry>,
    offsets: Vec<u64>,
    /// Every size and offset in ZIP64 form, so tests can reach that path
    /// without 4 GB files.
    force64: bool,
}

impl Plan {
    pub fn new(entries: Vec<Entry>) -> Plan {
        Plan::build(entries, false)
    }

    fn build(entries: Vec<Entry>, force64: bool) -> Plan {
        let mut plan = Plan {
            entries,
            offsets: Vec::new(),
            force64,
        };
        let mut at = 0;
        for e in &plan.entries {
            plan.offsets.push(at);
            at += plan.local_len(e) + e.size + plan.descriptor_len(e);
        }
        plan
    }

    fn big(&self, e: &Entry) -> bool {
        self.force64 || e.size >= MAX32
    }

    fn far(&self, offset: u64) -> bool {
        self.force64 || offset >= MAX32
    }

    fn local_len(&self, e: &Entry) -> u64 {
        30 + e.name.len() as u64 + if self.big(e) { 20 } else { 0 }
    }

    fn descriptor_len(&self, e: &Entry) -> u64 {
        if self.big(e) { 24 } else { 16 }
    }

    fn central_extra_len(&self, e: &Entry, offset: u64) -> u64 {
        let n = if self.big(e) { 16 } else { 0 } + if self.far(offset) { 8 } else { 0 };
        if n == 0 { 0 } else { 4 + n }
    }

    fn data_len(&self) -> u64 {
        self.entries
            .iter()
            .map(|e| self.local_len(e) + e.size + self.descriptor_len(e))
            .sum()
    }

    fn central_len(&self) -> u64 {
        self.entries
            .iter()
            .zip(&self.offsets)
            .map(|(e, &o)| 46 + e.name.len() as u64 + self.central_extra_len(e, o))
            .sum()
    }

    fn needs_end64(&self) -> bool {
        self.force64
            || self.entries.len() >= 0xFFFF
            || self.data_len() >= MAX32
            || self.central_len() >= MAX32
    }

    /// The archive's exact length in bytes.
    pub fn len(&self) -> u64 {
        self.data_len() + self.central_len() + if self.needs_end64() { 56 + 20 } else { 0 } + 22
    }

    fn local_header(&self, e: &Entry) -> Vec<u8> {
        let mut b = Vec::with_capacity(self.local_len(e) as usize);
        let big = self.big(e);
        let (time, date) = dos_time(e.modified);
        put32(&mut b, LOCAL);
        put16(&mut b, if big { 45 } else { 20 });
        put16(&mut b, FLAGS);
        put16(&mut b, 0); // stored
        put16(&mut b, time);
        put16(&mut b, date);
        put32(&mut b, 0); // CRC and sizes follow the data
        let size = if big { u32::MAX } else { 0 };
        put32(&mut b, size);
        put32(&mut b, size);
        put16(&mut b, e.name.len() as u16);
        put16(&mut b, if big { 20 } else { 0 });
        b.extend_from_slice(e.name.as_bytes());
        if big {
            put16(&mut b, 0x0001);
            put16(&mut b, 16);
            put64(&mut b, 0);
            put64(&mut b, 0);
        }
        b
    }

    fn descriptor(&self, e: &Entry, crc: u32) -> Vec<u8> {
        let mut b = Vec::with_capacity(24);
        put32(&mut b, DESCRIPTOR);
        put32(&mut b, crc);
        if self.big(e) {
            put64(&mut b, e.size);
            put64(&mut b, e.size);
        } else {
            put32(&mut b, e.size as u32);
            put32(&mut b, e.size as u32);
        }
        b
    }

    fn central_directory(&self, crcs: &[u32]) -> Vec<u8> {
        let mut b = Vec::with_capacity(self.central_len() as usize);
        for ((e, &offset), &crc) in self.entries.iter().zip(&self.offsets).zip(crcs) {
            let (big, far) = (self.big(e), self.far(offset));
            let (time, date) = dos_time(e.modified);
            put32(&mut b, CENTRAL);
            put16(&mut b, 45); // made by: MS-DOS, ZIP 4.5
            put16(&mut b, if big || far { 45 } else { 20 });
            put16(&mut b, FLAGS);
            put16(&mut b, 0);
            put16(&mut b, time);
            put16(&mut b, date);
            put32(&mut b, crc);
            let size = if big { u32::MAX } else { e.size as u32 };
            put32(&mut b, size);
            put32(&mut b, size);
            put16(&mut b, e.name.len() as u16);
            put16(&mut b, self.central_extra_len(e, offset) as u16);
            put16(&mut b, 0); // comment
            put16(&mut b, 0); // disk
            put16(&mut b, 0); // internal attributes
            put32(&mut b, 0); // external attributes
            put32(&mut b, if far { u32::MAX } else { offset as u32 });
            b.extend_from_slice(e.name.as_bytes());
            if big || far {
                put16(&mut b, 0x0001);
                put16(&mut b, (self.central_extra_len(e, offset) - 4) as u16);
                if big {
                    put64(&mut b, e.size);
                    put64(&mut b, e.size);
                }
                if far {
                    put64(&mut b, offset);
                }
            }
        }
        b
    }

    fn end(&self) -> Vec<u8> {
        let (count, cd_offset, cd_len) = (
            self.entries.len() as u64,
            self.data_len(),
            self.central_len(),
        );
        let mut b = Vec::with_capacity(98);
        if self.needs_end64() {
            put32(&mut b, END64);
            put64(&mut b, 44);
            put16(&mut b, 45);
            put16(&mut b, 45);
            put32(&mut b, 0);
            put32(&mut b, 0);
            put64(&mut b, count);
            put64(&mut b, count);
            put64(&mut b, cd_len);
            put64(&mut b, cd_offset);
            put32(&mut b, LOCATOR64);
            put32(&mut b, 0);
            put64(&mut b, cd_offset + cd_len);
            put32(&mut b, 1);
        }
        put32(&mut b, END);
        put16(&mut b, 0);
        put16(&mut b, 0);
        put16(&mut b, count.min(0xFFFF) as u16);
        put16(&mut b, count.min(0xFFFF) as u16);
        put32(&mut b, cd_len.min(MAX32) as u32);
        put32(&mut b, cd_offset.min(MAX32) as u32);
        put16(&mut b, 0);
        b
    }

    /// Send the archive down `tx`. True if all of it was sent; false if the
    /// client went away. An entry that's shorter or longer than planned (it
    /// changed on disk) ends the stream with an error.
    pub async fn send(&self, tx: &mpsc::Sender<std::io::Result<Bytes>>) -> bool {
        let mut crcs = Vec::with_capacity(self.entries.len());
        let mut buf = vec![0u8; 256 << 10];
        for e in &self.entries {
            if tx.send(Ok(self.local_header(e).into())).await.is_err() {
                return false;
            }
            let mut file = match tokio::fs::File::open(&e.path).await {
                Ok(f) => f,
                Err(err) => {
                    let _ = tx.send(Err(err)).await;
                    return false;
                }
            };
            let (mut crc, mut sent) = (Crc::new(), 0u64);
            loop {
                let n = match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        return false;
                    }
                };
                sent += n as u64;
                if sent > e.size {
                    break;
                }
                crc.update(&buf[..n]);
                if tx
                    .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            if sent != e.size {
                let err = std::io::Error::other(format!("{} changed while zipping", e.name));
                let _ = tx.send(Err(err)).await;
                return false;
            }
            let crc = crc.finish();
            crcs.push(crc);
            if tx.send(Ok(self.descriptor(e, crc).into())).await.is_err() {
                return false;
            }
        }
        let mut tail = self.central_directory(&crcs);
        tail.extend(self.end());
        tx.send(Ok(tail.into())).await.is_ok()
    }
}

/// `name`, or `name (2).ext`... if an earlier entry has it (any case).
pub fn unique(name: &str, taken: &mut std::collections::HashSet<String>) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let mut candidate = name.to_owned();
    let mut n = 2;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = format!("{stem} ({n}){ext}");
        n += 1;
    }
    candidate
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// MS-DOS time and date (UTC; the format has no zone), from 1980 on.
fn dos_time(unix: i64) -> (u16, u16) {
    let (y, mo, d, h, mi, s) = crate::util::civil(unix);
    if y < 1980 {
        return (0, (1 << 5) | 1);
    }
    let time = (h << 11) | (mi << 5) | (s / 2);
    let date = ((y.min(2107) - 1980) << 9) | (mo << 5) | d;
    (time as u16, date as u16)
}

/// CRC-32 (IEEE), eight bytes at a time.
pub struct Crc(u32);

const TABLES: [[u32; 256]; 8] = {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut i = 0;
    while i < 256 {
        let mut s = 1;
        while s < 8 {
            t[s][i] = (t[s - 1][i] >> 8) ^ t[0][(t[s - 1][i] & 0xFF) as usize];
            s += 1;
        }
        i += 1;
    }
    t
};

impl Crc {
    pub fn new() -> Crc {
        Crc(!0)
    }

    pub fn update(&mut self, data: &[u8]) {
        let t = &TABLES;
        let mut c = self.0;
        let (chunks, rest) = data.as_chunks::<8>();
        for b in chunks {
            let lo = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) ^ c;
            c = t[7][(lo & 0xFF) as usize]
                ^ t[6][((lo >> 8) & 0xFF) as usize]
                ^ t[5][((lo >> 16) & 0xFF) as usize]
                ^ t[4][(lo >> 24) as usize]
                ^ t[3][b[4] as usize]
                ^ t[2][b[5] as usize]
                ^ t[1][b[6] as usize]
                ^ t[0][b[7] as usize];
        }
        for &b in rest {
            c = t[0][((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
        }
        self.0 = c;
    }

    pub fn finish(&self) -> u32 {
        !self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc(data: &[u8]) -> u32 {
        let mut c = Crc::new();
        c.update(data);
        c.finish()
    }

    #[test]
    fn crc32_matches_the_standard_check_values() {
        assert_eq!(crc(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc(b""), 0);
        let long: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut split = Crc::new();
        split.update(&long[..333]);
        split.update(&long[333..]);
        assert_eq!(split.finish(), crc(&long));
    }

    #[test]
    fn duplicate_names_get_numbered() {
        let mut taken = std::collections::HashSet::new();
        assert_eq!(unique("IMG_1.jxl", &mut taken), "IMG_1.jxl");
        assert_eq!(unique("img_1.JXL", &mut taken), "img_1 (2).JXL");
        assert_eq!(unique("IMG_1.jxl", &mut taken), "IMG_1 (3).jxl");
        assert_eq!(unique("README", &mut taken), "README");
        assert_eq!(unique("README", &mut taken), "README (2)");
    }

    /// A minimal reader: the central directory (ZIP64 aware), then each
    /// entry's data and CRC against it.
    pub fn read(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
        let u16_at = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]) as u64;
        let u32_at = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap()) as u64;
        let u64_at = |at: usize| u64::from_le_bytes(zip[at..at + 8].try_into().unwrap());
        let end = zip.len() - 22;
        assert_eq!(u32_at(end), u64::from(END));
        let (mut count, mut cd) = (u16_at(end + 10), u32_at(end + 16));
        if end >= 20 && u32_at(end - 20) == u64::from(LOCATOR64) {
            let e64 = u64_at(end - 20 + 8) as usize;
            assert_eq!(u32_at(e64), u64::from(END64));
            count = u64_at(e64 + 32);
            cd = u64_at(e64 + 48);
        }
        let mut at = cd as usize;
        let mut out = Vec::new();
        for _ in 0..count {
            assert_eq!(u32_at(at), u64::from(CENTRAL));
            let crc = u32_at(at + 16) as u32;
            let (mut size, mut offset) = (u32_at(at + 24), u32_at(at + 42));
            let (nlen, xlen) = (u16_at(at + 28) as usize, u16_at(at + 30) as usize);
            let name = String::from_utf8(zip[at + 46..at + 46 + nlen].to_vec()).unwrap();
            let mut x = at + 46 + nlen;
            if xlen > 0 {
                assert_eq!(u16_at(x), 1);
                x += 4;
                if size == MAX32 {
                    size = u64_at(x);
                    x += 16;
                }
                if offset == MAX32 {
                    offset = u64_at(x);
                }
            }
            let o = offset as usize;
            assert_eq!(u32_at(o), u64::from(LOCAL));
            let data_at = o + 30 + u16_at(o + 26) as usize + u16_at(o + 28) as usize;
            let data = zip[data_at..data_at + size as usize].to_vec();
            assert_eq!(crc32(&data), crc, "{name}");
            assert_eq!(u32_at(data_at + size as usize), u64::from(DESCRIPTOR));
            out.push((name, data));
            at += 46 + nlen + xlen;
        }
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        crc(data)
    }

    async fn zip(entries: Vec<Entry>, force64: bool) -> (u64, Vec<u8>) {
        let plan = Plan::build(entries, force64);
        let (tx, mut rx) = mpsc::channel(4);
        let sending = tokio::spawn(async move {
            let len = plan.len();
            assert!(plan.send(&tx).await);
            len
        });
        let mut body = Vec::new();
        while let Some(chunk) = rx.recv().await {
            body.extend_from_slice(&chunk.unwrap());
        }
        (sending.await.unwrap(), body)
    }

    #[tokio::test]
    async fn archives_are_exactly_as_long_as_planned_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<(&str, Vec<u8>)> = vec![
            ("a.jxl", (0..300_000u32).map(|i| (i % 253) as u8).collect()),
            ("empty.mp4", Vec::new()),
            ("Ünïcode café.jpg", b"hello".to_vec()),
        ];
        let entries: Vec<Entry> = files
            .iter()
            .map(|(name, data)| {
                let path = dir.path().join(name);
                std::fs::write(&path, data).unwrap();
                Entry {
                    name: (*name).into(),
                    path,
                    size: data.len() as u64,
                    modified: 1_700_000_000,
                }
            })
            .collect();
        for force64 in [false, true] {
            let (len, body) = zip(entries.clone(), force64).await;
            assert_eq!(len, body.len() as u64, "force64 {force64}");
            let back = read(&body);
            assert_eq!(back.len(), 3);
            for ((name, data), (n, d)) in files.iter().zip(&back) {
                assert_eq!((*name, data), (n.as_str(), d));
            }
        }
        // 2023-11-14 22:13:20 UTC.
        let (time, date) = dos_time(1_700_000_000);
        assert_eq!(date, ((2023 - 1980) << 9) | (11 << 5) | 14);
        assert_eq!(time, (22 << 11) | (13 << 5) | 10);
    }

    #[tokio::test]
    async fn a_file_that_changed_size_ends_the_stream_with_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, [1, 2, 3]).unwrap();
        let plan = Plan::new(vec![Entry {
            name: "a.bin".into(),
            path,
            size: 10,
            modified: 0,
        }]);
        let (tx, mut rx) = mpsc::channel(8);
        let sent = tokio::spawn(async move { plan.send(&tx).await });
        let mut errored = false;
        while let Some(chunk) = rx.recv().await {
            errored |= chunk.is_err();
        }
        assert!(errored);
        assert!(!sent.await.unwrap());
    }
}
