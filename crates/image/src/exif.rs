//! In-place EXIF reads and edits. Edits never move or resize anything, so
//! offsets inside the block (and around it: maker notes, embedded videos,
//! multi-picture indexes) stay valid.

const ORIENTATION: u16 = 0x0112;
const EXIF_IFD: u16 = 0x8769;
const GPS_IFD: u16 = 0x8825;
const MAKER_NOTE: u16 = 0x927C;
const TYPE_SHORT: u16 = 3;
/// Apple's maker note tag for the Live Photo content identifier.
const APPLE_CONTENT_ID: u16 = 0x0011;
const APPLE_HEADER: &[u8] = b"Apple iOS\0";

/// A TIFF-structured EXIF block, with or without an "Exif\0\0" prefix.
struct Tiff<'a> {
    data: &'a [u8],
    /// Where the TIFF header starts in `data`.
    base: usize,
    le: bool,
}

/// One IFD entry: tag, type, count and the absolute offset of its value field.
#[derive(Debug, Clone, Copy)]
struct Field {
    tag: u16,
    kind: u16,
    count: u32,
    /// Absolute offset (in `data`) of the 4-byte value/offset field.
    value_at: usize,
}

impl<'a> Tiff<'a> {
    fn new(data: &'a [u8]) -> Option<Self> {
        let base = if data.starts_with(b"Exif\0\0") { 6 } else { 0 };
        let le = match data.get(base..base + 2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let t = Self { data, base, le };
        (t.u16(base + 2)? == 42).then_some(t)
    }

    fn u16(&self, at: usize) -> Option<u16> {
        read_u16(self.data, at, self.le)
    }

    fn u32(&self, at: usize) -> Option<u32> {
        read_u32(self.data, at, self.le)
    }

    /// Absolute offset of IFD0.
    fn ifd0(&self) -> Option<usize> {
        Some(self.base + self.u32(self.base + 4)? as usize)
    }

    fn fields(&self, ifd: usize) -> Option<Vec<Field>> {
        let count = self.u16(ifd)? as usize;
        // An IFD can't hold more entries than the block has room for.
        if ifd + 2 + count * 12 + 4 > self.data.len() {
            return None;
        }
        (0..count)
            .map(|i| {
                let e = ifd + 2 + i * 12;
                Some(Field {
                    tag: self.u16(e)?,
                    kind: self.u16(e + 2)?,
                    count: self.u32(e + 4)?,
                    value_at: e + 8,
                })
            })
            .collect()
    }

    fn find(&self, ifd: usize, tag: u16) -> Option<Field> {
        self.fields(ifd)?.into_iter().find(|f| f.tag == tag)
    }

    /// The IFD a pointer tag (Exif, GPS) points at.
    fn sub_ifd(&self, ifd: usize, tag: u16) -> Option<usize> {
        let f = self.find(ifd, tag)?;
        Some(self.base + self.u32(f.value_at)? as usize)
    }

    /// Byte range of a field's value: inline (≤ 4 bytes) or at its offset.
    fn value_range(&self, f: Field) -> Option<std::ops::Range<usize>> {
        let size = type_size(f.kind)?.checked_mul(f.count as usize)?;
        let start = if size <= 4 {
            f.value_at
        } else {
            self.base + self.u32(f.value_at)? as usize
        };
        let end = start.checked_add(size)?;
        (end <= self.data.len()).then_some(start..end)
    }
}

fn type_size(kind: u16) -> Option<usize> {
    Some(match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

/// Read the orientation tag (1–8) from IFD0.
pub fn orientation(exif: &[u8]) -> Option<u16> {
    let t = Tiff::new(exif)?;
    let f = t.find(t.ifd0()?, ORIENTATION)?;
    (f.kind == TYPE_SHORT && f.count == 1)
        .then(|| t.u16(f.value_at))
        .flatten()
}

/// Set the orientation tag to 1 ("as stored") if present. Returns whether it changed.
pub fn reset_orientation(exif: &mut [u8]) -> bool {
    let Some((le, pos)) = (|| {
        let t = Tiff::new(exif)?;
        let f = t.find(t.ifd0()?, ORIENTATION)?;
        (f.kind == TYPE_SHORT && f.count == 1).then_some((t.le, f.value_at))
    })() else {
        return false;
    };
    let bytes = if le {
        1u16.to_le_bytes()
    } else {
        1u16.to_be_bytes()
    };
    let changed = exif[pos..pos + 2] != bytes;
    exif[pos..pos + 2].copy_from_slice(&bytes);
    changed
}

/// Whether the block has a GPS IFD with any entries.
pub fn has_gps(exif: &[u8]) -> bool {
    (|| {
        let t = Tiff::new(exif)?;
        let gps = t.sub_ifd(t.ifd0()?, GPS_IFD)?;
        Some(t.u16(gps)? > 0)
    })()
    .unwrap_or(false)
}

/// Remove the GPS location: unlink the GPS IFD from IFD0 and overwrite it and
/// every value it points to with zeros. Nothing moves, so the block keeps its
/// size and every other offset. Returns whether there was anything to remove.
pub fn strip_gps(exif: &mut [u8]) -> bool {
    let Some((le, ifd0, entry, wipe)) = (|| {
        let t = Tiff::new(exif)?;
        let ifd0 = t.ifd0()?;
        let fields = t.fields(ifd0)?;
        let index = fields.iter().position(|f| f.tag == GPS_IFD)?;
        let gps = t.base + t.u32(fields[index].value_at)? as usize;
        // Everything the GPS IFD owns: its entries, next-IFD link and values.
        let mut wipe = Vec::new();
        if let Some(gps_fields) = t.fields(gps) {
            wipe.push(gps..gps + 2 + gps_fields.len() * 12 + 4);
            wipe.extend(gps_fields.iter().filter_map(|&f| {
                let r = t.value_range(f)?;
                (r.start >= gps + 2 + gps_fields.len() * 12 + 4 || r.end <= gps).then_some(r)
            }));
        }
        Some((t.le, ifd0, index, wipe))
    })() else {
        return false;
    };
    // Drop the GPS pointer from IFD0: shift later entries and the next-IFD
    // link up by one, then zero the freed 12 bytes.
    let count = read_u16(exif, ifd0, le).unwrap_or(0) as usize;
    let from = ifd0 + 2 + (entry + 1) * 12;
    let end = ifd0 + 2 + count * 12 + 4;
    exif.copy_within(from..end, from - 12);
    exif[end - 12..end].fill(0);
    let n = (count - 1) as u16;
    exif[ifd0..ifd0 + 2].copy_from_slice(&if le { n.to_le_bytes() } else { n.to_be_bytes() });
    for r in wipe {
        if r.end <= exif.len() {
            exif[r].fill(0);
        }
    }
    true
}

/// The Live Photo content identifier from an Apple maker note, if present.
pub fn apple_content_identifier(exif: &[u8]) -> Option<String> {
    let t = Tiff::new(exif)?;
    let exif_ifd = t.sub_ifd(t.ifd0()?, EXIF_IFD)?;
    let note = t.value_range(t.find(exif_ifd, MAKER_NOTE)?)?;
    let note = &exif[note];
    if !note.starts_with(APPLE_HEADER) {
        return None;
    }
    // "Apple iOS\0", version (2 bytes), byte order ("MM"), then an IFD whose
    // offsets count from the start of the maker note.
    let le = match note.get(12..14)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let count = read_u16(note, 14, le)? as usize;
    for i in 0..count.min(512) {
        let e = 16 + i * 12;
        if read_u16(note, e, le)? != APPLE_CONTENT_ID || read_u16(note, e + 2, le)? != 2 {
            continue;
        }
        let len = read_u32(note, e + 4, le)? as usize;
        let start = if len <= 4 {
            e + 8
        } else {
            read_u32(note, e + 8, le)? as usize
        };
        let text = note.get(start..start.checked_add(len)?)?;
        let text = String::from_utf8_lossy(text)
            .trim_end_matches('\0')
            .to_string();
        return (!text.is_empty()).then_some(text);
    }
    None
}

/// Every field an independent parser (kamadak-exif) finds, as comparable
/// strings, with GPS fields listed separately. Used to check edits: stripping
/// must remove the GPS fields and leave every other field as it was.
pub fn describe(exif: &[u8]) -> Option<(Vec<String>, Vec<String>)> {
    let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif).to_vec();
    let parsed = ::exif::Reader::new().read_raw(tiff).ok()?;
    let (mut gps, mut other) = (Vec::new(), Vec::new());
    for f in parsed.fields() {
        let line = format!(
            "{:?}/{}/{}",
            f.ifd_num,
            f.tag,
            f.display_value().with_unit(&parsed)
        );
        if f.tag.context() == ::exif::Context::Gps {
            gps.push(line);
        } else {
            other.push(line);
        }
    }
    Some((gps, other))
}

fn read_u16(b: &[u8], at: usize, le: bool) -> Option<u16> {
    let s: [u8; 2] = b.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(s)
    } else {
        u16::from_be_bytes(s)
    })
}

fn read_u32(b: &[u8], at: usize, le: bool) -> Option<u32> {
    let s: [u8; 4] = b.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(s)
    } else {
        u32::from_be_bytes(s)
    })
}

/// Builds TIFF/EXIF blocks for tests, here and in the crates that use this one.
pub mod build {
    use super::*;

    /// A value for [`exif`]: tag, type and raw (already byte-ordered) bytes.
    pub struct Tag {
        pub tag: u16,
        pub kind: u16,
        pub count: u32,
        pub bytes: Vec<u8>,
    }

    impl Tag {
        pub fn ascii(tag: u16, text: &str) -> Self {
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            Self {
                tag,
                kind: 2,
                count: bytes.len() as u32,
                bytes,
            }
        }

        pub fn short(tag: u16, v: u16, le: bool) -> Self {
            Self {
                tag,
                kind: TYPE_SHORT,
                count: 1,
                bytes: if le { v.to_le_bytes() } else { v.to_be_bytes() }.to_vec(),
            }
        }

        pub fn rationals(tag: u16, values: &[(u32, u32)], le: bool) -> Self {
            let w = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
            Self {
                tag,
                kind: 5,
                count: values.len() as u32,
                bytes: values
                    .iter()
                    .flat_map(|&(n, d)| [w(n), w(d)])
                    .flatten()
                    .collect(),
            }
        }

        pub fn undefined(tag: u16, bytes: Vec<u8>) -> Self {
            Self {
                tag,
                kind: 7,
                count: bytes.len() as u32,
                bytes,
            }
        }
    }

    /// Serialise one IFD at `at` (absolute in the block), its out-of-line values
    /// following it. Returns the bytes; `base` is subtracted from offsets.
    fn ifd(
        tags: &[Tag],
        at: usize,
        base: usize,
        le: bool,
        w32: &dyn Fn(u32) -> [u8; 4],
    ) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut head = w16(tags.len() as u16).to_vec();
        let mut extra = Vec::new();
        let extra_at = at + 2 + tags.len() * 12 + 4;
        for t in tags {
            head.extend_from_slice(&w16(t.tag));
            head.extend_from_slice(&w16(t.kind));
            head.extend_from_slice(&w32(t.count));
            if t.bytes.len() <= 4 {
                let mut v = t.bytes.clone();
                v.resize(4, 0);
                head.extend_from_slice(&v);
            } else {
                head.extend_from_slice(&w32((extra_at + extra.len() - base) as u32));
                extra.extend_from_slice(&t.bytes);
                if extra.len() % 2 == 1 {
                    extra.push(0);
                }
            }
        }
        head.extend_from_slice(&[0; 4]);
        head.extend(extra);
        head
    }

    /// A TIFF block with IFD0 tags, plus an Exif IFD and a GPS IFD when given.
    /// Pointer tags are added automatically.
    pub fn exif(ifd0: Vec<Tag>, exif_ifd: Vec<Tag>, gps: Vec<Tag>, le: bool) -> Vec<u8> {
        let w32 = move |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut ifd0 = ifd0;
        let pointer = |tag| Tag {
            tag,
            kind: 4,
            count: 1,
            bytes: vec![0; 4],
        };
        if !exif_ifd.is_empty() {
            ifd0.push(pointer(EXIF_IFD));
        }
        if !gps.is_empty() {
            ifd0.push(pointer(GPS_IFD));
        }
        ifd0.sort_by_key(|t| t.tag);
        // Lay out IFD0 once to learn its size, then the sub-IFDs after it.
        let size0 = ifd(&ifd0, 8, 0, le, &w32).len();
        let exif_at = 8 + size0;
        let size_exif = ifd(&exif_ifd, exif_at, 0, le, &w32).len();
        let gps_at = exif_at + if exif_ifd.is_empty() { 0 } else { size_exif };
        for t in &mut ifd0 {
            if t.tag == EXIF_IFD {
                t.bytes = w32(exif_at as u32).to_vec();
            }
            if t.tag == GPS_IFD {
                t.bytes = w32(gps_at as u32).to_vec();
            }
        }
        let mut b = Vec::new();
        b.extend_from_slice(if le { b"II" } else { b"MM" });
        b.extend_from_slice(&if le {
            42u16.to_le_bytes()
        } else {
            42u16.to_be_bytes()
        });
        b.extend_from_slice(&w32(8));
        b.extend(ifd(&ifd0, 8, 0, le, &w32));
        if !exif_ifd.is_empty() {
            b.extend(ifd(&exif_ifd, exif_at, 0, le, &w32));
        }
        if !gps.is_empty() {
            b.extend(ifd(&gps, gps_at, 0, le, &w32));
        }
        b
    }

    /// An Apple maker note holding a Live Photo content identifier.
    pub fn apple_maker_note(content_id: &str) -> Vec<u8> {
        let w32 = |v: u32| v.to_be_bytes();
        let mut note = APPLE_HEADER.to_vec();
        note.extend_from_slice(&[0, 1]);
        note.extend_from_slice(b"MM");
        let tags = [
            Tag {
                tag: 0x0001,
                kind: 9,
                count: 1,
                bytes: 14i32.to_be_bytes().to_vec(),
            },
            Tag::ascii(APPLE_CONTENT_ID, content_id),
        ];
        // Offsets in Apple maker notes count from the maker note's start.
        note.extend(ifd(&tags, 14, 0, false, &w32));
        note
    }

    /// The usual set of camera tags plus a location, as a phone writes them.
    pub fn camera_exif(orientation: u16, content_id: Option<&str>, gps: bool, le: bool) -> Vec<u8> {
        let ifd0 = vec![
            Tag::ascii(0x010F, "Apple"),
            Tag::ascii(0x0110, "iPhone 15"),
            Tag::short(ORIENTATION, orientation, le),
            Tag::ascii(0x0132, "2024:06:01 12:00:00"),
        ];
        let mut exif_ifd = vec![Tag::ascii(0x9003, "2024:06:01 12:00:00")];
        if let Some(id) = content_id {
            exif_ifd.push(Tag::undefined(MAKER_NOTE, apple_maker_note(id)));
        }
        let gps = if gps {
            vec![
                Tag::ascii(0x0001, "N"),
                Tag::rationals(0x0002, &[(37, 1), (46, 1), (2994, 100)], le),
                Tag::ascii(0x0003, "W"),
                Tag::rationals(0x0004, &[(122, 1), (25, 1), (984, 100)], le),
            ]
        } else {
            Vec::new()
        };
        exif(ifd0, exif_ifd, gps, le)
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;

    #[test]
    fn reads_and_resets_orientation_both_endians() {
        for le in [true, false] {
            let mut e = camera_exif(6, None, false, le);
            assert_eq!(orientation(&e), Some(6));
            assert!(reset_orientation(&mut e));
            assert_eq!(orientation(&e), Some(1));
            assert!(!reset_orientation(&mut e));
        }
    }

    #[test]
    fn tolerates_exif_header_prefix() {
        let mut e = b"Exif\0\0".to_vec();
        e.extend(camera_exif(8, None, false, true));
        assert_eq!(orientation(&e), Some(8));
        assert!(reset_orientation(&mut e));
        assert_eq!(orientation(&e), Some(1));
    }

    #[test]
    fn garbage_is_ignored() {
        assert_eq!(orientation(b"nonsense"), None);
        assert_eq!(orientation(b"II*\0\xff\xff\xff\xff"), None);
        let mut short = b"MM".to_vec();
        assert!(!reset_orientation(&mut short));
        assert!(!strip_gps(&mut short));
        assert!(!has_gps(b"II*\0\x08\0\0\0\xff\xff"));
    }

    #[test]
    fn strips_gps_in_place_and_keeps_everything_else() {
        for le in [true, false] {
            let original = camera_exif(6, Some("ABC-123"), true, le);
            let (gps, other) = describe(&original).unwrap();
            assert_eq!(gps.len(), 4, "{gps:?}");
            assert!(has_gps(&original));

            let mut e = original.clone();
            assert!(strip_gps(&mut e));
            assert_eq!(e.len(), original.len());
            assert!(!has_gps(&e));
            let (gps_after, other_after) = describe(&e).unwrap();
            assert!(gps_after.is_empty(), "{gps_after:?}");
            // Only the GPS pointer itself is gone from IFD0.
            let pointer = |l: &String| l.contains("GPSInfoIFDPointer");
            let expected: Vec<_> = other.iter().filter(|l| !pointer(l)).cloned().collect();
            assert_eq!(other_after, expected);
            // The coordinates themselves are gone, not just unlinked.
            let deg = if le {
                37u32.to_le_bytes()
            } else {
                37u32.to_be_bytes()
            };
            let lat = [
                deg,
                if le {
                    1u32.to_le_bytes()
                } else {
                    1u32.to_be_bytes()
                },
            ]
            .concat();
            assert!(original.windows(8).any(|w| w == lat));
            assert!(!e.windows(8).any(|w| w == lat));
            assert_eq!(apple_content_identifier(&e).as_deref(), Some("ABC-123"));
            assert!(!strip_gps(&mut e));
        }
    }

    #[test]
    fn reads_the_live_photo_content_identifier() {
        let id = "8A2C1F2E-6D0B-4E1A-9F3C-0123456789AB";
        let e = camera_exif(1, Some(id), false, true);
        assert_eq!(apple_content_identifier(&e).as_deref(), Some(id));
        let mut prefixed = b"Exif\0\0".to_vec();
        prefixed.extend(&e);
        assert_eq!(apple_content_identifier(&prefixed).as_deref(), Some(id));
        assert_eq!(
            apple_content_identifier(&camera_exif(1, None, true, true)),
            None
        );
    }
}
