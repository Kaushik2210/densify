//! QuickTime metadata in MOV and MP4 files: Apple's `mdta` keys (the Live
//! Photo content identifier, location, camera) and timed metadata tracks
//! (`mebx` sample entries, such as the Live Photo still-image time).
//!
//! [`carry`] copies both from a camera original into a re-encoded file, since
//! ffmpeg can't write metadata tracks into MP4.

use std::ops::Range;

use crate::bmff::{self, BoxRef, Reader, children, find, make, make_full};
use crate::error::{PhoneError, Result, malformed};

pub const CONTENT_ID: &str = "com.apple.quicktime.content.identifier";
pub const STILL_IMAGE_TIME: &str = "com.apple.quicktime.still-image-time";
const LOCATION_PREFIX: &str = "com.apple.quicktime.location";

/// One `mdta` metadata item: its key and the item's boxes (`data` and such).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub key: String,
    pub boxes: Vec<u8>,
}

impl Item {
    /// The value, if it is UTF-8 text (well-known type 1).
    pub fn text(&self) -> Option<String> {
        let data = children(&self.boxes, 0..self.boxes.len()).ok()?;
        let d = find(&data, b"data")?;
        let body = &self.boxes[d.body_range()];
        let kind = u32::from_be_bytes(body.get(..4)?.try_into().ok()?);
        (kind == 1).then(|| String::from_utf8_lossy(&body[8..]).into_owned())
    }

    pub fn is_location(&self) -> bool {
        self.key.starts_with(LOCATION_PREFIX)
    }
}

/// An `mdta` metadata box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mdta {
    /// QuickTime writes `meta` as a plain box, ISO as a full box.
    full_box: bool,
    hdlr: Vec<u8>,
    pub items: Vec<Item>,
}

impl Mdta {
    pub fn get(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.key == key)
    }

    /// The `meta` box.
    pub fn to_box(&self) -> Vec<u8> {
        let mut keys = Vec::new();
        keys.extend((self.items.len() as u32).to_be_bytes());
        let mut ilst = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            keys.extend(((item.key.len() + 8) as u32).to_be_bytes());
            keys.extend(b"mdta");
            keys.extend(item.key.as_bytes());
            ilst.extend(make(&(i as u32 + 1).to_be_bytes(), &item.boxes));
        }
        let mut body = if self.full_box {
            vec![0; 4]
        } else {
            Vec::new()
        };
        body.extend(&self.hdlr);
        body.extend(make_full(b"keys", 0, 0, &keys));
        body.extend(make(b"ilst", &ilst));
        make(b"meta", &body)
    }
}

/// The children of a `meta` box, and whether it is a full box.
fn meta_children(data: &[u8], meta: BoxRef) -> Result<(bool, Vec<BoxRef>)> {
    let body = &data[meta.body_range()];
    let full = body.get(4..8) != Some(b"hdlr") && body.get(8..12) == Some(b"hdlr");
    let start = meta.body + if full { 4 } else { 0 };
    Ok((full, children(data, start..meta.end)?))
}

fn read_mdta(data: &[u8], meta: BoxRef) -> Result<Option<Mdta>> {
    let (full_box, kids) = meta_children(data, meta)?;
    let Some(hdlr) = find(&kids, b"hdlr") else {
        return Ok(None);
    };
    if data.get(hdlr.body + 8..hdlr.body + 12) != Some(b"mdta") {
        return Ok(None);
    }
    let keys = find(&kids, b"keys").ok_or_else(|| malformed("mdta metadata without keys"))?;
    let mut r = Reader::new(&data[keys.body_range()]);
    r.full_box()?;
    let count = r.u32()? as usize;
    let mut names = Vec::new();
    for _ in 0..count.min(4096) {
        let size = r.u32()? as usize;
        let _namespace = r.fourcc()?;
        let name = r.bytes(
            size.checked_sub(8)
                .ok_or_else(|| malformed("bad key size"))?,
        )?;
        names.push(String::from_utf8_lossy(name).into_owned());
    }
    let mut items = Vec::new();
    if let Some(ilst) = find(&kids, b"ilst") {
        for item in children(data, ilst.body_range())? {
            let index = u32::from_be_bytes(item.kind) as usize;
            if let Some(key) = index.checked_sub(1).and_then(|i| names.get(i)) {
                items.push(Item {
                    key: key.clone(),
                    boxes: data[item.body_range()].to_vec(),
                });
            }
        }
    }
    Ok(Some(Mdta {
        full_box,
        hdlr: data[hdlr.range()].to_vec(),
        items,
    }))
}

fn moov(data: &[u8]) -> Result<BoxRef> {
    let top = bmff::top_level(data)?;
    let mut moovs = top.iter().filter(|b| &b.kind == b"moov");
    let m = moovs
        .next()
        .copied()
        .ok_or_else(|| malformed("no moov box"))?;
    if moovs.next().is_some() {
        return Err(PhoneError::Unsupported("more than one moov box".into()));
    }
    Ok(m)
}

/// The `mdta` metadata: `moov/meta` (where Apple writes it), else
/// `moov/udta/meta` (where ffmpeg does).
pub fn mdta(data: &[u8]) -> Result<Option<Mdta>> {
    let m = moov(data)?;
    let kids = children(data, m.body_range())?;
    if let Some(meta) = find(&kids, b"meta")
        && let Some(md) = read_mdta(data, meta)?
    {
        return Ok(Some(md));
    }
    if let Some(udta) = find(&kids, b"udta") {
        for meta in children(data, udta.body_range())?
            .into_iter()
            .filter(|b| &b.kind == b"meta")
        {
            if let Some(md) = read_mdta(data, meta)? {
                return Ok(Some(md));
            }
        }
    }
    Ok(None)
}

/// The Live Photo content identifier of a MOV, if it has one.
pub fn content_identifier(data: &[u8]) -> Result<Option<String>> {
    Ok(mdta(data)?.and_then(|m| m.get(CONTENT_ID).and_then(Item::text)))
}

/// A track and what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub trak: BoxRef,
    pub id: u32,
    pub handler: [u8; 4],
    pub sample_entry: [u8; 4],
    /// For `mebx` tracks: the keys its samples carry.
    pub keys: Vec<String>,
}

impl Track {
    pub fn is_timed_metadata(&self) -> bool {
        &self.handler == b"meta" && &self.sample_entry == b"mebx"
    }
}

fn stbl(data: &[u8], trak: BoxRef) -> Result<BoxRef> {
    bmff::path(data, trak.body_range(), &[b"mdia", b"minf", b"stbl"])?
        .ok_or_else(|| malformed("track without a sample table"))
}

fn stsd(data: &[u8], trak: BoxRef) -> Result<BoxRef> {
    let s = stbl(data, trak)?;
    find(&children(data, s.body_range())?, b"stsd").ok_or_else(|| malformed("track without stsd"))
}

fn track(data: &[u8], trak: BoxRef) -> Result<Track> {
    let kids = children(data, trak.body_range())?;
    let tkhd = find(&kids, b"tkhd").ok_or_else(|| malformed("track without tkhd"))?;
    let body = &data[tkhd.body_range()];
    let at = if body.first() == Some(&1) { 20 } else { 12 };
    let id = u32::from_be_bytes(
        body.get(at..at + 4)
            .ok_or_else(|| malformed("short tkhd"))?
            .try_into()
            .unwrap_or_default(),
    );
    let hdlr = bmff::path(data, trak.body_range(), &[b"mdia", b"hdlr"])?
        .ok_or_else(|| malformed("track without hdlr"))?;
    let handler: [u8; 4] = data
        .get(hdlr.body + 8..hdlr.body + 12)
        .ok_or_else(|| malformed("short hdlr"))?
        .try_into()
        .unwrap_or_default();
    let stbl = stbl(data, trak)?;
    let stsd =
        find(&children(data, stbl.body_range())?, b"stsd").ok_or_else(|| malformed("no stsd"))?;
    let entries = children(data, stsd.body + 8..stsd.end)?;
    let entry = entries
        .first()
        .copied()
        .ok_or_else(|| malformed("empty stsd"))?;
    let mut keys = Vec::new();
    if &entry.kind == b"mebx" {
        // Sample entry header: 6 reserved bytes, data reference index.
        let inner = children(data, entry.body + 8..entry.end)?;
        if let Some(k) = find(&inner, b"keys") {
            for local in children(data, k.body_range())? {
                if let Some(keyd) = find(&children(data, local.body_range())?, b"keyd") {
                    keys.push(String::from_utf8_lossy(&data[keyd.body + 4..keyd.end]).into_owned());
                }
            }
        }
    }
    Ok(Track {
        trak,
        id,
        handler,
        sample_entry: entry.kind,
        keys,
    })
}

pub fn tracks(data: &[u8]) -> Result<Vec<Track>> {
    let m = moov(data)?;
    children(data, m.body_range())?
        .into_iter()
        .filter(|b| &b.kind == b"trak")
        .map(|t| track(data, t))
        .collect()
}

/// What the analyze step needs to know about a video, from its `moov` box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoSummary {
    /// The video track's sample entry, e.g. `avc1`, `hvc1`, `av01`.
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Milliseconds.
    pub duration_ms: u64,
}

/// A summary of the first video track. `data` is the file, or just its
/// `moov` box.
pub fn video_summary(data: &[u8]) -> Result<Option<VideoSummary>> {
    let m = moov(data)?;
    let (timescale, mvhd) = timescale(data, m)?;
    let b = &data[mvhd.body_range()];
    let duration = if b.first() == Some(&1) {
        b.get(24..32)
            .and_then(|d| d.try_into().ok())
            .map(u64::from_be_bytes)
    } else {
        b.get(16..20)
            .and_then(|d| d.try_into().ok())
            .map(|d| u64::from(u32::from_be_bytes(d)))
    }
    .unwrap_or(0);
    let Some(video) = tracks(data)?.into_iter().find(|t| &t.handler == b"vide") else {
        return Ok(None);
    };
    // Visual sample entry: 8 bytes of header fields, 16 of pre-defined and
    // reserved, then width and height.
    let s = stsd(data, video.trak)?;
    let entry = children(data, s.body + 8..s.end)?
        .first()
        .copied()
        .ok_or_else(|| malformed("empty stsd"))?;
    let dim = |at: usize| {
        data.get(entry.body + at..entry.body + at + 2)
            .map_or(0, |d| u32::from(u16::from_be_bytes([d[0], d[1]])))
    };
    Ok(Some(VideoSummary {
        codec: String::from_utf8_lossy(&video.sample_entry).into_owned(),
        width: dim(24),
        height: dim(26),
        duration_ms: rescale(duration, timescale, 1000),
    }))
}

/// Where each chunk of a track's samples is in the file.
pub fn chunks(data: &[u8], trak: BoxRef) -> Result<Vec<Range<usize>>> {
    let kids = children(data, stbl(data, trak)?.body_range())?;
    let body = |kind: &[u8; 4]| find(&kids, kind).map(|b| &data[b.body_range()]);
    let mut sizes = Reader::new(body(b"stsz").ok_or_else(|| {
        PhoneError::Unsupported("no stsz (compact sample sizes aren't supported)".into())
    })?);
    sizes.full_box()?;
    let fixed = sizes.u32()?;
    let count = sizes.u32()? as usize;
    let size_of = |sizes: &mut Reader, _i: usize| -> Result<usize> {
        Ok(if fixed != 0 {
            fixed as usize
        } else {
            sizes.u32()? as usize
        })
    };
    let mut stsc = Reader::new(body(b"stsc").ok_or_else(|| malformed("no stsc"))?);
    stsc.full_box()?;
    let runs: Vec<(u32, u32)> = (0..stsc.u32()?.min(1 << 20))
        .map(|_| {
            let first = stsc.u32()?;
            let per = stsc.u32()?;
            stsc.u32()?;
            Ok((first, per))
        })
        .collect::<Result<_>>()?;
    let offsets: Vec<u64> = if let Some(b) = body(b"stco") {
        let mut r = Reader::new(b);
        r.full_box()?;
        (0..r.u32()?.min(1 << 24))
            .map(|_| r.u32().map(u64::from))
            .collect::<Result<_>>()?
    } else {
        let mut r = Reader::new(body(b"co64").ok_or_else(|| malformed("no chunk offsets"))?);
        r.full_box()?;
        (0..r.u32()?.min(1 << 24))
            .map(|_| r.u64())
            .collect::<Result<_>>()?
    };
    let mut out = Vec::with_capacity(offsets.len());
    let mut sample = 0;
    for (i, &off) in offsets.iter().enumerate() {
        let chunk = i as u32 + 1;
        let per = runs
            .iter()
            .rev()
            .find(|(first, _)| *first <= chunk)
            .map_or(0, |r| r.1) as usize;
        let mut len = 0usize;
        for _ in 0..per.min(count - sample.min(count)) {
            len += size_of(&mut sizes, sample)?;
            sample += 1;
        }
        let start = usize::try_from(off).map_err(|_| malformed("chunk offset too large"))?;
        let end = start
            .checked_add(len)
            .filter(|&e| e <= data.len())
            .ok_or_else(|| malformed("chunk past the end of the file"))?;
        out.push(start..end);
    }
    if sample != count {
        return Err(malformed(
            "sample table lists more samples than chunks hold",
        ));
    }
    Ok(out)
}

fn timescale(data: &[u8], moov: BoxRef) -> Result<(u32, BoxRef)> {
    let mvhd =
        find(&children(data, moov.body_range())?, b"mvhd").ok_or_else(|| malformed("no mvhd"))?;
    let b = &data[mvhd.body_range()];
    let at = if b.first() == Some(&1) { 20 } else { 12 };
    let ts = u32::from_be_bytes(
        b.get(at..at + 4)
            .ok_or_else(|| malformed("short mvhd"))?
            .try_into()
            .unwrap_or_default(),
    );
    Ok((ts.max(1), mvhd))
}

fn rescale(v: u64, from: u32, to: u32) -> u64 {
    (u128::from(v) * u128::from(to) / u128::from(from.max(1))) as u64
}

/// What [`carry`] put into the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    pub data: Vec<u8>,
    /// Keys of the `mdta` metadata written to `moov/meta`.
    pub keys: Vec<String>,
    /// Timed metadata tracks copied, by their keys.
    pub tracks: Vec<Vec<String>>,
    /// Location keys left out.
    pub dropped_location: bool,
}

/// Copy `source`'s `mdta` metadata and timed metadata tracks into `dest`
/// (a re-encode of it). Location items are dropped when `strip_location`.
/// Every track already in `dest` is checked to read back the same samples.
pub fn carry(source: &[u8], dest: &[u8], strip_location: bool) -> Result<Carried> {
    let src_moov = moov(source)?;
    let (src_ts, _) = timescale(source, src_moov)?;
    // One mdta key table only: readers (ffmpeg among them) resolve every
    // item list against the first table they meet. So the camera's items
    // and the encoder's go together into moov/meta, where Apple keeps them.
    let mut md = match (mdta(source)?, mdta(dest)?) {
        (Some(mut s), d) => {
            for item in d.map(|d| d.items).unwrap_or_default() {
                if s.get(&item.key).is_none() {
                    s.items.push(item);
                }
            }
            Some(s)
        }
        (None, d) => d,
    };
    let mut dropped_location = false;
    if let Some(m) = &mut md
        && strip_location
    {
        let before = m.items.len();
        m.items.retain(|i| !i.is_location());
        dropped_location = m.items.len() != before;
    }
    let src_tracks = tracks(source)?;
    let dst_tracks = tracks(dest)?;
    // A remux may have copied some already.
    let carried: Vec<&Track> = src_tracks
        .iter()
        .filter(|t| {
            t.is_timed_metadata()
                && !dst_tracks
                    .iter()
                    .any(|d| d.is_timed_metadata() && d.keys == t.keys)
        })
        .collect();
    let id_map: Vec<(u32, u32)> = [b"vide", b"soun"]
        .iter()
        .filter_map(|h| {
            let s = src_tracks.iter().find(|t| &t.handler == *h)?;
            let d = dst_tracks.iter().find(|t| &t.handler == *h)?;
            Some((s.id, d.id))
        })
        .collect();
    let edit = Edit {
        mdta: md.clone(),
        udta_drop: if strip_location {
            vec![*b"\xA9xyz", *b"loci"]
        } else {
            Vec::new()
        },
        traks: carried.iter().map(|t| (source, t.trak, src_ts)).collect(),
        id_map,
        ..Edit::default()
    };
    let out = apply(dest, &edit)?;
    let keys = match (&md, mdta(&out)?) {
        (Some(want), Some(got)) if got.items == want.items => {
            got.items.iter().map(|i| i.key.clone()).collect()
        }
        (None, _) => Vec::new(),
        _ => {
            return Err(PhoneError::Verification(
                "QuickTime metadata didn't carry over".into(),
            ));
        }
    };
    Ok(Carried {
        data: out,
        keys,
        tracks: carried.iter().map(|t| t.keys.clone()).collect(),
        dropped_location,
    })
}

/// Whether any video track declares Dolby Vision: a Dolby sample entry, or a
/// Dolby configuration box in its sample entry. Works on a whole file or on
/// its moov box alone.
pub fn dolby_vision(data: &[u8]) -> Result<bool> {
    for t in tracks(data)? {
        if &t.handler != b"vide" {
            continue;
        }
        if matches!(
            &t.sample_entry,
            b"dvh1" | b"dvhe" | b"dva1" | b"dvav" | b"dav1"
        ) {
            return Ok(true);
        }
        let stsd = stsd(data, t.trak)?;
        for entry in children(data, stsd.body + 8..stsd.end)? {
            // A visual sample entry's own fields take 78 bytes; boxes follow.
            let Some(start) = entry.body.checked_add(78).filter(|s| *s <= entry.end) else {
                continue;
            };
            if children(data, start..entry.end)
                .unwrap_or_default()
                .iter()
                .any(|b| matches!(&b.kind, b"dvcC" | b"dvvC" | b"dvwC"))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// A location in ISO 6709 form: Apple's mdta key, else a `©xyz` user-data box.
pub fn location(data: &[u8]) -> Result<Option<String>> {
    if let Some(l) = mdta(data)?.and_then(|m| {
        m.get("com.apple.quicktime.location.ISO6709")
            .and_then(Item::text)
    }) {
        return Ok(Some(l));
    }
    xyz_location(data)
}

/// The `©xyz` user-data location (what Android writes and reads).
pub fn xyz_location(data: &[u8]) -> Result<Option<String>> {
    let m = moov(data)?;
    let Some(udta) = find(&children(data, m.body_range())?, b"udta") else {
        return Ok(None);
    };
    Ok(
        find(&children(data, udta.body_range())?, b"\xA9xyz").and_then(|x| {
            let body = &data[x.body_range()];
            let len = usize::from(u16::from_be_bytes(body.get(..2)?.try_into().ok()?));
            Some(String::from_utf8_lossy(body.get(4..4 + len)?).into_owned())
        }),
    )
}

/// `data` with a `©xyz` location box (what Android and Google Photos read
/// in MP4), replacing any there.
pub fn with_xyz(data: &[u8], iso6709: &str) -> Result<Vec<u8>> {
    let mut body = (iso6709.len() as u16).to_be_bytes().to_vec();
    body.extend(0x15C7u16.to_be_bytes()); // language: undetermined
    body.extend(iso6709.as_bytes());
    let edit = Edit {
        udta_drop: vec![*b"\xA9xyz"],
        udta_add: vec![make(b"\xA9xyz", &body)],
        ..Edit::default()
    };
    let out = apply(data, &edit)?;
    if xyz_location(&out)?.as_deref() != Some(iso6709) {
        return Err(PhoneError::Verification(
            "the location didn't read back".into(),
        ));
    }
    Ok(out)
}

/// Changes to a file's `moov`.
#[derive(Debug, Clone, Default)]
struct Edit<'a> {
    /// Metadata to write to `moov/meta`, replacing every mdta table (in
    /// `udta` too). `None` leaves them.
    mdta: Option<Mdta>,
    udta_drop: Vec<[u8; 4]>,
    udta_add: Vec<Vec<u8>>,
    /// Tracks to copy in: (their file, the track, that file's movie timescale).
    traks: Vec<(&'a [u8], BoxRef, u32)>,
    /// Track ids in the copied tracks' file to ids here, for references.
    id_map: Vec<(u32, u32)>,
}

/// A new moov for a file whose moov is `moov_box` (the whole box), ending at
/// `moov_end` in a file of `file_len` bytes. Returns the box, how far data
/// after it moves, and the id of the first copied track. Copied tracks'
/// samples go in an mdat appended after the file's end.
fn rebuild_moov(
    moov_box: &[u8],
    moov_end: u64,
    file_len: u64,
    edit: &Edit,
) -> Result<(Vec<u8>, i64, u32)> {
    let old_moov = moov(moov_box)?;
    let (dst_ts, mvhd) = timescale(moov_box, old_moov)?;
    let dst_tracks = tracks(moov_box)?;
    let mut next_id = dst_tracks.iter().map(|t| t.id).max().unwrap_or(0) + 1;

    let mut layouts = Vec::new();
    let mut payload_len = 0u64;
    for (src, trak, _) in &edit.traks {
        let mut rel = Vec::new();
        for r in chunks(src, *trak)? {
            rel.push(payload_len);
            payload_len += r.len() as u64;
        }
        layouts.push(rel);
    }
    let build_traks = |base: u64, next_id: &mut u32| -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for ((src, trak, src_ts), rel) in edit.traks.iter().zip(&layouts) {
            let offsets: Vec<u64> = rel.iter().map(|o| base + o).collect();
            out.extend(rewrite_trak(
                src,
                *trak,
                *next_id,
                *src_ts,
                dst_ts,
                &edit.id_map,
                &offsets,
            )?);
            *next_id += 1;
        }
        Ok(out)
    };

    let kids = children(moov_box, old_moov.body_range())?;
    let is_mdta =
        |b: BoxRef| -> Result<bool> { Ok(&b.kind == b"meta" && read_mdta(moov_box, b)?.is_some()) };
    let assemble = |traks: &[u8], next_id: u32| -> Result<Vec<u8>> {
        let mut body = Vec::new();
        let last_trak = kids.iter().rposition(|b| &b.kind == b"trak");
        let last_udta = kids.iter().rposition(|b| &b.kind == b"udta");
        let mut wrote_meta = false;
        for (i, b) in kids.iter().enumerate() {
            if edit.mdta.is_some() && is_mdta(*b)? {
                if !wrote_meta {
                    body.extend(edit.mdta.as_ref().map(Mdta::to_box).unwrap_or_default());
                    wrote_meta = true;
                }
            } else if &b.kind == b"udta" {
                let mut inner = Vec::new();
                for c in children(moov_box, b.body_range())? {
                    let moved = edit.mdta.is_some() && is_mdta(c)?;
                    if !moved && !edit.udta_drop.contains(&c.kind) {
                        inner.extend_from_slice(&moov_box[c.range()]);
                    }
                }
                if Some(i) == last_udta {
                    inner.extend(edit.udta_add.concat());
                }
                if !inner.is_empty() {
                    body.extend(make(b"udta", &inner));
                }
            } else if b.range() == mvhd.range() {
                let mut m = moov_box[b.range()].to_vec();
                let v1 = moov_box[b.body] == 1;
                let at = (b.body - b.start) + if v1 { 108 } else { 96 };
                m.get_mut(at..at + 4)
                    .ok_or_else(|| malformed("short mvhd"))?
                    .copy_from_slice(&next_id.to_be_bytes());
                body.extend(m);
            } else {
                body.extend_from_slice(&moov_box[b.range()]);
            }
            if Some(i) == last_trak {
                body.extend_from_slice(traks);
            }
        }
        if last_udta.is_none() && !edit.udta_add.is_empty() {
            body.extend(make(b"udta", &edit.udta_add.concat()));
        }
        if !wrote_meta && let Some(m) = &edit.mdta {
            body.extend(m.to_box());
        }
        Ok(header(b"moov", body))
    };
    // First pass for the moov size, which fixes where the payload lands.
    let mut probe_id = next_id;
    let trial = assemble(&build_traks(0, &mut probe_id)?, probe_id)?;
    let delta = trial.len() as i64 - old_moov.range().len() as i64;
    let payload_header: u64 = if payload_len + 8 > u64::from(u32::MAX) {
        16
    } else {
        8
    };
    let base = (file_len as i64 + delta) as u64 + payload_header;
    let first_new = next_id;
    let traks = build_traks(base, &mut next_id)?;
    let mut new_moov = assemble(&traks, next_id)?;
    debug_assert_eq!(new_moov.len(), trial.len());
    // Existing chunk offsets after the old moov move by `delta`.
    let shift = |o: u64| -> Option<u64> {
        if o >= moov_end {
            o.checked_add_signed(delta)
        } else {
            Some(o)
        }
    };
    shift_offsets(&mut new_moov, first_new, &shift)?;
    Ok((new_moov, delta, first_new))
}

/// Rewrite `dest`'s moov, moving chunk offsets as needed, then check every
/// track reads back the samples it had (and copied tracks, their source's).
fn apply(dest: &[u8], edit: &Edit) -> Result<Vec<u8>> {
    let old_moov = moov(dest)?;
    let dst_tracks = tracks(dest)?;
    let samples = |data: &[u8], trak: BoxRef| -> Result<Vec<u8>> {
        Ok(chunks(data, trak)?
            .into_iter()
            .flat_map(|r| data[r].to_vec())
            .collect())
    };
    let before: Vec<Vec<u8>> = dst_tracks
        .iter()
        .map(|t| samples(dest, t.trak))
        .collect::<Result<_>>()?;
    let (new_moov, _, first_new) = rebuild_moov(
        &dest[old_moov.range()],
        old_moov.end as u64,
        dest.len() as u64,
        edit,
    )?;
    let mut payload = Vec::new();
    for (src, trak, _) in &edit.traks {
        for r in chunks(src, *trak)? {
            payload.extend_from_slice(&src[r]);
        }
    }
    let mut out = Vec::with_capacity(dest.len() + new_moov.len() + payload.len() + 16);
    out.extend_from_slice(&dest[..old_moov.start]);
    out.extend_from_slice(&new_moov);
    out.extend_from_slice(&dest[old_moov.end..]);
    if !payload.is_empty() {
        out.extend(header(b"mdat", payload));
    }

    // Read it back.
    let after = tracks(&out)?;
    for (t, want) in dst_tracks.iter().zip(&before) {
        let a = after
            .iter()
            .find(|a| a.id == t.id)
            .ok_or_else(|| PhoneError::Verification("a track went missing".into()))?;
        if &samples(&out, a.trak)? != want {
            return Err(PhoneError::Verification(format!(
                "track {} reads back different samples",
                t.id
            )));
        }
    }
    for (k, (src, trak, _)) in edit.traks.iter().enumerate() {
        let a = after
            .iter()
            .find(|a| a.id == first_new + k as u32)
            .ok_or_else(|| PhoneError::Verification("a copied track went missing".into()))?;
        if samples(&out, a.trak)? != samples(src, *trak)? {
            return Err(PhoneError::Verification(
                "a copied track's samples changed".into(),
            ));
        }
    }
    Ok(out)
}

/// A file's top-level moov, read without reading the rest: (the box, where
/// it starts, where it ends, the file's length).
pub fn read_moov(path: &std::path::Path) -> Result<(Vec<u8>, u64, u64, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut pos = 0u64;
    let mut found = None;
    while pos + 8 <= len {
        let mut h = [0u8; 16];
        f.seek(SeekFrom::Start(pos))?;
        let n = if pos + 16 <= len { 16 } else { 8 };
        f.read_exact(&mut h[..n])?;
        let size = match u32::from_be_bytes(h[..4].try_into().unwrap_or_default()) {
            0 => len - pos,
            1 if n == 16 => u64::from_be_bytes(h[8..16].try_into().unwrap_or_default()),
            1 => return Err(malformed("truncated 64-bit box size")),
            s => u64::from(s),
        };
        if size < 8 || pos + size > len {
            return Err(malformed("a top-level box runs past the end of the file"));
        }
        if &h[4..8] == b"moov" {
            if found.is_some() {
                return Err(PhoneError::Unsupported("more than one moov box".into()));
            }
            found = Some((pos, size));
        }
        pos += size;
    }
    let (start, size) = found.ok_or_else(|| malformed("no moov box"))?;
    let size = usize::try_from(size).map_err(|_| malformed("moov too large"))?;
    if size > 512 << 20 {
        return Err(PhoneError::Unsupported("moov box too large".into()));
    }
    let mut moov_box = vec![0; size];
    f.seek(SeekFrom::Start(start))?;
    f.read_exact(&mut moov_box)?;
    Ok((moov_box, start, start + size as u64, len))
}

/// Chunk offsets of every track, from a moov box alone.
fn offsets(moov_box: &[u8]) -> Result<Vec<(u32, Vec<u64>)>> {
    tracks(moov_box)?
        .into_iter()
        .map(|t| {
            let kids = children(moov_box, stbl(moov_box, t.trak)?.body_range())?;
            let mut list = Vec::new();
            for c in kids {
                let wide = match &c.kind {
                    b"stco" => false,
                    b"co64" => true,
                    _ => continue,
                };
                let mut r = Reader::new(&moov_box[c.body_range()]);
                r.full_box()?;
                for _ in 0..r.u32()? {
                    list.push(if wide { r.u64()? } else { u64::from(r.u32()?) });
                }
            }
            Ok((t.id, list))
        })
        .collect()
}

/// Write `input` to `output` with a `©xyz` location box (see [`with_xyz`]),
/// streaming everything but the moov. Checked by re-reading the new moov:
/// every chunk offset moved by exactly the moov's growth, and each track's
/// first and last chunk start with the same bytes as before.
pub fn add_xyz_to_file(
    input: &std::path::Path,
    output: &std::path::Path,
    iso6709: &str,
) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let (moov_box, start, end, len) = read_moov(input)?;
    let mut body = (iso6709.len() as u16).to_be_bytes().to_vec();
    body.extend(0x15C7u16.to_be_bytes());
    body.extend(iso6709.as_bytes());
    let edit = Edit {
        udta_drop: vec![*b"\xA9xyz"],
        udta_add: vec![make(b"\xA9xyz", &body)],
        ..Edit::default()
    };
    let (new_moov, delta, _) = rebuild_moov(&moov_box, end, len, &edit)?;
    {
        let mut src = std::fs::File::open(input)?;
        let mut dst = std::io::BufWriter::new(std::fs::File::create(output)?);
        std::io::copy(&mut (&mut src).take(start), &mut dst)?;
        dst.write_all(&new_moov)?;
        src.seek(SeekFrom::Start(end))?;
        std::io::copy(&mut src, &mut dst)?;
        dst.flush()?;
    }
    let (check, _, new_end, new_len) = read_moov(output)?;
    if new_len as i64 != len as i64 + delta || new_end as i64 != end as i64 + delta {
        return Err(PhoneError::Verification(
            "the rewritten file has the wrong length".into(),
        ));
    }
    let moved = |o: u64| {
        if o >= end {
            (o as i64 + delta) as u64
        } else {
            o
        }
    };
    let (old, new) = (offsets(&moov_box)?, offsets(&check)?);
    if old.len() != new.len()
        || old
            .iter()
            .zip(&new)
            .any(|((a, x), (b, y))| a != b || x.iter().map(|&o| moved(o)).ne(y.iter().copied()))
    {
        return Err(PhoneError::Verification(
            "chunk offsets didn't move with the moov".into(),
        ));
    }
    let mut a = std::fs::File::open(input)?;
    let mut b = std::fs::File::open(output)?;
    for (_, list) in &old {
        for &o in [list.first(), list.last()].into_iter().flatten() {
            let (mut x, mut y) = ([0u8; 64], [0u8; 64]);
            let n = 64.min(len.saturating_sub(o)) as usize;
            a.seek(SeekFrom::Start(o))?;
            a.read_exact(&mut x[..n])?;
            b.seek(SeekFrom::Start(moved(o)))?;
            b.read_exact(&mut y[..n])?;
            if x[..n] != y[..n] {
                return Err(PhoneError::Verification(
                    "samples moved under the rewritten moov".into(),
                ));
            }
        }
    }
    if xyz_location(&check)?.as_deref() != Some(iso6709) {
        return Err(PhoneError::Verification(
            "the location didn't read back".into(),
        ));
    }
    Ok(())
}

/// A box header that switches to a 64-bit size when needed.
fn header(kind: &[u8; 4], body: Vec<u8>) -> Vec<u8> {
    if body.len() + 8 <= u32::MAX as usize {
        make(kind, &body)
    } else {
        let mut out = Vec::with_capacity(body.len() + 16);
        out.extend(1u32.to_be_bytes());
        out.extend(kind);
        out.extend(((body.len() + 16) as u64).to_be_bytes());
        out.extend(body);
        out
    }
}

/// A source track rewritten for the destination: new id, durations in the
/// destination's movie timescale, references remapped, and chunk offsets
/// (as `co64`) pointing at `offsets`.
fn rewrite_trak(
    data: &[u8],
    trak: BoxRef,
    id: u32,
    src_ts: u32,
    dst_ts: u32,
    id_map: &[(u32, u32)],
    offsets: &[u64],
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    for b in children(data, trak.body_range())? {
        let raw = &data[b.range()];
        match &b.kind {
            b"tkhd" => {
                let mut t = raw.to_vec();
                let h = b.body - b.start;
                let v1 = data[b.body] == 1;
                let (id_at, dur_at, dur_len) = if v1 {
                    (h + 20, h + 28, 8)
                } else {
                    (h + 12, h + 20, 4)
                };
                t.get_mut(id_at..id_at + 4)
                    .ok_or_else(|| malformed("short tkhd"))?
                    .copy_from_slice(&id.to_be_bytes());
                scale_field(&mut t, dur_at, dur_len, src_ts, dst_ts)?;
                body.extend(t);
            }
            b"edts" => {
                let mut e = raw.to_vec();
                for elst in children(data, b.body_range())?
                    .into_iter()
                    .filter(|c| &c.kind == b"elst")
                {
                    let at = elst.body - b.start;
                    let v1 = data[elst.body] == 1;
                    let count = u32::from_be_bytes(
                        data[elst.body + 4..elst.body + 8]
                            .try_into()
                            .unwrap_or_default(),
                    ) as usize;
                    let (entry, len) = if v1 { (20, 8) } else { (12, 4) };
                    for i in 0..count {
                        scale_field(&mut e, at + 8 + i * entry, len, src_ts, dst_ts)?;
                    }
                }
                body.extend(e);
            }
            b"tref" => {
                let mut refs = Vec::new();
                for r in children(data, b.body_range())? {
                    let ids: Vec<u8> = data[r.body_range()]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter_map(|c| {
                            let old = u32::from_be_bytes(*c);
                            id_map
                                .iter()
                                .find(|(s, _)| *s == old)
                                .map(|(_, d)| d.to_be_bytes())
                        })
                        .flatten()
                        .collect();
                    if !ids.is_empty() {
                        refs.extend(make(&r.kind, &ids));
                    }
                }
                if !refs.is_empty() {
                    body.extend(make(b"tref", &refs));
                }
            }
            b"mdia" => body.extend(rewrite_path(data, b, &[b"minf", b"stbl"], &|stbl_kids| {
                let mut out = Vec::new();
                for c in stbl_kids {
                    if &c.kind == b"stco" || &c.kind == b"co64" {
                        let mut entries = (offsets.len() as u32).to_be_bytes().to_vec();
                        for o in offsets {
                            entries.extend(o.to_be_bytes());
                        }
                        out.extend(make_full(b"co64", 0, 0, &entries));
                    } else {
                        out.extend_from_slice(&data[c.range()]);
                    }
                }
                out
            })?),
            _ => body.extend_from_slice(raw),
        }
    }
    Ok(make(b"trak", &body))
}

/// Rebuild box `b`, descending through `path` and replacing the children of
/// the innermost box with `f`'s output.
fn rewrite_path(
    data: &[u8],
    b: BoxRef,
    path: &[&[u8; 4]],
    f: &dyn Fn(&[BoxRef]) -> Vec<u8>,
) -> Result<Vec<u8>> {
    let kids = children(data, b.body_range())?;
    let body = match path.split_first() {
        None => f(&kids),
        Some((next, rest)) => {
            let mut out = Vec::new();
            for c in kids {
                if &c.kind == *next {
                    out.extend(rewrite_path(data, c, rest, f)?);
                } else {
                    out.extend_from_slice(&data[c.range()]);
                }
            }
            out
        }
    };
    Ok(make(&b.kind, &body))
}

fn scale_field(buf: &mut [u8], at: usize, len: usize, from: u32, to: u32) -> Result<()> {
    let f = buf
        .get_mut(at..at + len)
        .ok_or_else(|| malformed("short field"))?;
    if len == 8 {
        let v = u64::from_be_bytes(f.try_into().unwrap_or_default());
        if v != u64::MAX {
            f.copy_from_slice(&rescale(v, from, to).to_be_bytes());
        }
    } else {
        let v = u32::from_be_bytes(f.try_into().unwrap_or_default());
        if v != u32::MAX {
            let s = u32::try_from(rescale(u64::from(v), from, to))
                .map_err(|_| PhoneError::Unsupported("duration overflows".into()))?;
            f.copy_from_slice(&s.to_be_bytes());
        }
    }
    Ok(())
}

/// Apply `shift` to the chunk offsets of every track in `moov` whose id is
/// below `first_new` (the carried tracks already point at the right place).
fn shift_offsets(
    moov: &mut [u8],
    first_new: u32,
    shift: &dyn Fn(u64) -> Option<u64>,
) -> Result<()> {
    let snapshot = moov.to_vec();
    for t in tracks(&snapshot)?.into_iter().filter(|t| t.id < first_new) {
        let stbl = stbl(&snapshot, t.trak)?;
        for c in children(&snapshot, stbl.body_range())? {
            let wide = match &c.kind {
                b"stco" => false,
                b"co64" => true,
                _ => continue,
            };
            let count = u32::from_be_bytes(
                snapshot[c.body + 4..c.body + 8]
                    .try_into()
                    .unwrap_or_default(),
            ) as usize;
            let w = if wide { 8 } else { 4 };
            for i in 0..count {
                let at = c.body + 8 + i * w;
                let f = moov
                    .get_mut(at..at + w)
                    .ok_or_else(|| malformed("short chunk offset table"))?;
                if wide {
                    let o = u64::from_be_bytes(f.try_into().unwrap_or_default());
                    let n = shift(o).ok_or_else(|| malformed("chunk offset out of range"))?;
                    f.copy_from_slice(&n.to_be_bytes());
                } else {
                    let o = u64::from(u32::from_be_bytes(f.try_into().unwrap_or_default()));
                    let n = shift(o)
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| {
                            PhoneError::Unsupported(
                                "the file would outgrow 32-bit chunk offsets".into(),
                            )
                        })?;
                    f.copy_from_slice(&n.to_be_bytes());
                }
            }
        }
    }
    Ok(())
}

/// Builders for QuickTime metadata, for tests.
pub mod build {
    use crate::bmff::{make, make_full};

    /// A UTF-8 `data` box.
    pub fn text(value: &str) -> Vec<u8> {
        let mut body = 1u32.to_be_bytes().to_vec();
        body.extend(0u32.to_be_bytes());
        body.extend(value.as_bytes());
        make(b"data", &body)
    }

    /// An Apple-style (plain box) `moov/meta` with text items.
    pub fn apple_meta(items: &[(&str, &str)]) -> Vec<u8> {
        let mut hdlr = vec![0; 4];
        hdlr.extend(b"mdta");
        hdlr.extend([0; 12]);
        hdlr.push(0);
        let mut keys = (items.len() as u32).to_be_bytes().to_vec();
        let mut ilst = Vec::new();
        for (i, (k, v)) in items.iter().enumerate() {
            keys.extend(((k.len() + 8) as u32).to_be_bytes());
            keys.extend(b"mdta");
            keys.extend(k.as_bytes());
            ilst.extend(make(&(i as u32 + 1).to_be_bytes(), &text(v)));
        }
        let mut body = make_full(b"hdlr", 0, 0, &hdlr);
        body.extend(make_full(b"keys", 0, 0, &keys));
        body.extend(make(b"ilst", &ilst));
        make(b"meta", &body)
    }

    /// A track with handler `handler` and sample entry `entry` (a whole
    /// box), one sample per chunk at `offsets`; times in `timescale`.
    #[allow(clippy::too_many_arguments)]
    pub fn trak(
        id: u32,
        handler: &[u8; 4],
        entry: &[u8],
        sizes: &[u32],
        offsets: &[u32],
        duration: u32,
        timescale: u32,
    ) -> Vec<u8> {
        let mut tkhd = vec![0; 8]; // creation, modification
        tkhd.extend(id.to_be_bytes());
        tkhd.extend([0; 4]);
        tkhd.extend(duration.to_be_bytes());
        tkhd.extend([0; 8 + 2 + 2 + 2 + 2]);
        for m in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
            tkhd.extend(m.to_be_bytes());
        }
        tkhd.extend([0; 8]);
        let mut mdhd = vec![0; 8];
        mdhd.extend(timescale.to_be_bytes());
        mdhd.extend(duration.to_be_bytes());
        mdhd.extend([0x55, 0xC4, 0, 0]);
        let mut hdlr = b"mhlr".to_vec();
        hdlr.extend(handler);
        hdlr.extend([0; 12]);
        hdlr.extend(b"\0");
        let mut stsd = 1u32.to_be_bytes().to_vec();
        stsd.extend(entry);
        let n = sizes.len() as u32;
        let mut stts = 1u32.to_be_bytes().to_vec();
        stts.extend(n.to_be_bytes());
        stts.extend((duration / n.max(1)).to_be_bytes());
        let mut stsc = 1u32.to_be_bytes().to_vec();
        stsc.extend([1u32, 1, 1].iter().flat_map(|v| v.to_be_bytes()));
        let mut stsz = 0u32.to_be_bytes().to_vec();
        stsz.extend(n.to_be_bytes());
        stsz.extend(sizes.iter().flat_map(|s| s.to_be_bytes()));
        let mut stco = (offsets.len() as u32).to_be_bytes().to_vec();
        stco.extend(offsets.iter().flat_map(|o| o.to_be_bytes()));
        let mut stbl = make_full(b"stsd", 0, 0, &stsd);
        stbl.extend(make_full(b"stts", 0, 0, &stts));
        stbl.extend(make_full(b"stsc", 0, 0, &stsc));
        stbl.extend(make_full(b"stsz", 0, 0, &stsz));
        stbl.extend(make_full(b"stco", 0, 0, &stco));
        let dref = {
            let mut d = 1u32.to_be_bytes().to_vec();
            d.extend(make_full(b"url ", 0, 1, &[]));
            make(b"dinf", &make_full(b"dref", 0, 0, &d))
        };
        let mut minf = make_full(b"nmhd", 0, 0, &[]);
        minf.extend(dref);
        minf.extend(make(b"stbl", &stbl));
        let mut mdia = make_full(b"mdhd", 0, 0, &mdhd);
        mdia.extend(make_full(b"hdlr", 0, 0, &hdlr));
        mdia.extend(make(b"minf", &minf));
        let mut trak = make_full(b"tkhd", 0, 0, &tkhd);
        trak.extend(make(b"mdia", &mdia));
        make(b"trak", &trak)
    }

    /// A `mebx` sample entry declaring one key of well-known type `kind`.
    pub fn mebx_entry(key: &str, kind: u32) -> Vec<u8> {
        let mut keyd = b"mdta".to_vec();
        keyd.extend(key.as_bytes());
        let mut dtyp = 0u32.to_be_bytes().to_vec();
        dtyp.extend(kind.to_be_bytes());
        let mut local = make(b"keyd", &keyd);
        local.extend(make(b"dtyp", &dtyp));
        let keys = make(b"keys", &make(&1u32.to_be_bytes(), &local));
        let mut mebx = vec![0; 6];
        mebx.extend(1u16.to_be_bytes());
        mebx.extend(keys);
        make(b"mebx", &mebx)
    }

    /// A timed metadata track (`mebx`) with one sample of `len` bytes at
    /// `offset`, for a key of well-known type `kind`.
    pub fn mebx_trak(
        id: u32,
        key: &str,
        kind: u32,
        len: usize,
        offset: u32,
        duration: u32,
        timescale: u32,
    ) -> Vec<u8> {
        trak(
            id,
            b"meta",
            &mebx_entry(key, kind),
            &[len as u32],
            &[offset],
            duration,
            timescale,
        )
    }

    /// One `mebx` sample: item boxes keyed by local key id 1.
    pub fn mebx_sample(value: &[u8]) -> Vec<u8> {
        make(&1u32.to_be_bytes(), value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mvhd(timescale: u32, duration: u32, next: u32) -> Vec<u8> {
        let mut b = vec![0; 8];
        b.extend(timescale.to_be_bytes());
        b.extend(duration.to_be_bytes());
        b.extend([0; 76]);
        b.extend(next.to_be_bytes());
        make_full(b"mvhd", 0, 0, &b)
    }

    /// A minimal faststart file: ftyp, moov with one video track, mdat.
    fn faststart(samples: &[&[u8]]) -> Vec<u8> {
        let ftyp = make(b"ftyp", b"isom\0\0\0\0isom");
        let avc1 = make(b"avc1", &[0, 0, 0, 0, 0, 0, 0, 1]);
        let sizes: Vec<u32> = samples.iter().map(|s| s.len() as u32).collect();
        let moov_for = |first: u32| {
            let mut offsets = Vec::new();
            let mut o = first;
            for s in &sizes {
                offsets.push(o);
                o += s;
            }
            let mut body = mvhd(1000, 2000, 9);
            body.extend(build::trak(1, b"vide", &avc1, &sizes, &offsets, 2000, 1000));
            make(b"moov", &body)
        };
        let first = (ftyp.len() + moov_for(0).len() + 8) as u32;
        let mut out = ftyp;
        out.extend(moov_for(first));
        out.extend(make(b"mdat", &samples.concat()));
        out
    }

    #[test]
    fn writes_and_reads_an_android_location() {
        let dest = faststart(&[b"abc", b"defg"]);
        assert_eq!(location(&dest).unwrap(), None);
        let out = with_xyz(&dest, "+37.3349-122.0090/").unwrap();
        assert_eq!(
            location(&out).unwrap().as_deref(),
            Some("+37.3349-122.0090/")
        );
        let again = with_xyz(&out, "+01.0000+002.0000/").unwrap();
        assert_eq!(
            location(&again).unwrap().as_deref(),
            Some("+01.0000+002.0000/")
        );
        assert_eq!(again.len(), out.len());
    }

    #[test]
    fn carries_metadata_and_tracks_and_keeps_samples_in_place() {
        let id = "8F2B1C3A-0000-4000-8000-1234567890AB";
        let meta = build::apple_meta(&[
            (CONTENT_ID, id),
            (
                "com.apple.quicktime.location.ISO6709",
                "+37.3349-122.0090+030.000/",
            ),
            ("com.apple.quicktime.make", "Apple"),
        ]);
        // The camera file: moov at the end, with a still-image-time track
        // whose sample sits in its own mdat.
        let sample = build::mebx_sample(&[0xFF]);
        let src = {
            let ftyp = make(b"ftyp", b"qt  \0\0\0\0qt  ");
            let mdat = make(b"mdat", &[1, 2, 3, 4, 5, 6]);
            let at = (ftyp.len() + mdat.len() + 8) as u32;
            let mut f = ftyp;
            f.extend(mdat);
            f.extend(make(b"mdat", &sample));
            let trak = build::mebx_trak(2, STILL_IMAGE_TIME, 65, sample.len(), at, 600, 600);
            let mut body = mvhd(600, 1200, 3);
            body.extend(trak);
            body.extend(&meta);
            f.extend(make(b"moov", &body));
            f
        };
        assert_eq!(content_identifier(&src).unwrap().as_deref(), Some(id));
        let ts = tracks(&src).unwrap();
        assert!(ts[0].is_timed_metadata() && ts[0].keys == [STILL_IMAGE_TIME]);

        let dest = faststart(&[b"frame-one", b"frame-two!"]);
        assert_eq!(content_identifier(&dest).unwrap(), None);
        let out = carry(&src, &dest, false).unwrap();
        assert_eq!(out.tracks, vec![vec![STILL_IMAGE_TIME.to_string()]]);
        assert_eq!(content_identifier(&out.data).unwrap().as_deref(), Some(id));
        let after = tracks(&out.data).unwrap();
        assert_eq!(after.len(), 2);
        assert_eq!((after[0].id, after[1].id), (1, 2));
        let frames: Vec<u8> = chunks(&out.data, after[0].trak)
            .unwrap()
            .into_iter()
            .flat_map(|r| out.data[r].to_vec())
            .collect();
        assert_eq!(frames, b"frame-oneframe-two!");
        let carried: Vec<u8> = chunks(&out.data, after[1].trak)
            .unwrap()
            .into_iter()
            .flat_map(|r| out.data[r].to_vec())
            .collect();
        assert_eq!(carried, sample);
        // The track's duration moved to the destination's movie timescale.
        let tkhd = find(
            &children(&out.data, after[1].trak.body_range()).unwrap(),
            b"tkhd",
        )
        .unwrap();
        assert_eq!(
            u32::from_be_bytes(out.data[tkhd.body + 20..tkhd.body + 24].try_into().unwrap()),
            1000
        );

        // Stripping location drops just those keys.
        let stripped = carry(&src, &dest, true).unwrap();
        assert!(stripped.dropped_location);
        let md = mdta(&stripped.data).unwrap().unwrap();
        assert!(md.get("com.apple.quicktime.location.ISO6709").is_none());
        assert_eq!(md.get(CONTENT_ID).and_then(Item::text).as_deref(), Some(id));
    }
}
