//! ISO base media file format boxes: the structure of HEIF, MP4 and MOV files.

use std::ops::Range;

use crate::error::{Result, malformed};

/// A box inside some buffer; offsets are absolute in that buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoxRef {
    pub kind: [u8; 4],
    pub start: usize,
    /// Where the body starts (after the size, type and any 64-bit size).
    pub body: usize,
    pub end: usize,
}

impl BoxRef {
    pub fn body_range(&self) -> Range<usize> {
        self.body..self.end
    }

    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }

    /// Whether the header used a 64-bit size field.
    pub fn large(&self) -> bool {
        self.body - self.start == 16
    }
}

/// The boxes in `data[range]`, in order. A box running past the range is an
/// error; a size of 0 means "to the end of the range".
pub fn children(data: &[u8], range: Range<usize>) -> Result<Vec<BoxRef>> {
    let mut out = Vec::new();
    let mut pos = range.start;
    let end = range.end.min(data.len());
    while pos < end {
        if end - pos < 8 {
            // Trailing padding shorter than a box header.
            if data[pos..end].iter().all(|&b| b == 0) {
                break;
            }
            return Err(malformed("truncated box header"));
        }
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap_or_default());
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap_or_default();
        let (body, box_end) = match size {
            0 => (pos + 8, end),
            1 => {
                let large = data
                    .get(pos + 8..pos + 16)
                    .ok_or_else(|| malformed("truncated 64-bit box size"))?;
                let large = u64::from_be_bytes(large.try_into().unwrap_or_default());
                let large = usize::try_from(large).map_err(|_| malformed("box too large"))?;
                (
                    pos + 16,
                    pos.checked_add(large)
                        .ok_or_else(|| malformed("box too large"))?,
                )
            }
            n => (pos + 8, pos + n as usize),
        };
        if box_end < body || box_end > end {
            return Err(malformed(format!(
                "'{}' box runs past its container",
                fourcc(&kind)
            )));
        }
        out.push(BoxRef {
            kind,
            start: pos,
            body,
            end: box_end,
        });
        pos = box_end;
    }
    Ok(out)
}

/// The top-level boxes of a file.
pub fn top_level(data: &[u8]) -> Result<Vec<BoxRef>> {
    children(data, 0..data.len())
}

/// The first child of `kind`.
pub fn find(boxes: &[BoxRef], kind: &[u8; 4]) -> Option<BoxRef> {
    boxes.iter().copied().find(|b| &b.kind == kind)
}

/// Follow a path of box types from `range`, taking the first match at each level.
pub fn path(data: &[u8], range: Range<usize>, kinds: &[&[u8; 4]]) -> Result<Option<BoxRef>> {
    let mut current = None;
    let mut range = range;
    for kind in kinds {
        let Some(b) = find(&children(data, range)?, kind) else {
            return Ok(None);
        };
        range = b.body_range();
        current = Some(b);
    }
    Ok(current)
}

pub fn fourcc(kind: &[u8]) -> String {
    kind.iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '?'
            }
        })
        .collect()
}

/// Reads big-endian fields from a box body.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| malformed("field too long"))?;
        let b = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| malformed("box ends in the middle of a field"))?;
        self.pos = end;
        Ok(b)
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let b = self.data.get(self.pos..).unwrap_or_default();
        self.pos = self.data.len();
        b
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(
            self.bytes(2)?.try_into().unwrap_or_default(),
        ))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(
            self.bytes(4)?.try_into().unwrap_or_default(),
        ))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(
            self.bytes(8)?.try_into().unwrap_or_default(),
        ))
    }

    /// An unsigned integer of 0, 1, 2, 4 or 8 bytes.
    pub fn uint(&mut self, size: usize) -> Result<u64> {
        Ok(match size {
            0 => 0,
            1 => u64::from(self.u8()?),
            2 => u64::from(self.u16()?),
            4 => u64::from(self.u32()?),
            8 => self.u64()?,
            n => return Err(malformed(format!("unsupported field size {n}"))),
        })
    }

    pub fn fourcc(&mut self) -> Result<[u8; 4]> {
        Ok(self.bytes(4)?.try_into().unwrap_or_default())
    }

    /// Version and flags of a full box.
    pub fn full_box(&mut self) -> Result<(u8, u32)> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0x00FF_FFFF))
    }

    /// A NUL-terminated string (or the rest, if unterminated).
    pub fn cstring(&mut self) -> Result<String> {
        let rest = &self.data[self.pos.min(self.data.len())..];
        let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let s = String::from_utf8_lossy(&rest[..len]).into_owned();
        self.pos += (len + 1).min(rest.len());
        Ok(s)
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.bytes(n).map(|_| ())
    }
}

/// A box with `body` as its contents.
pub fn make(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// A full box (version and flags, then `body`).
pub fn make_full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = ((u32::from(version) << 24) | (flags & 0x00FF_FFFF))
        .to_be_bytes()
        .to_vec();
    b.extend_from_slice(body);
    make(kind, &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_nested_boxes() {
        let inner = make(b"abcd", b"xyz");
        let mut outer_body = inner.clone();
        outer_body.extend(make_full(b"full", 1, 3, &[9, 9]));
        let mut file = make(b"ftyp", b"heic\0\0\0\0");
        file.extend(make(b"meta", &outer_body));
        let top = top_level(&file).unwrap();
        assert_eq!(top.len(), 2);
        let meta = find(&top, b"meta").unwrap();
        let kids = children(&file, meta.body_range()).unwrap();
        assert_eq!(&file[kids[0].body_range()], b"xyz");
        let full = path(&file, 0..file.len(), &[b"meta", b"full"])
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&file[full.body_range()]);
        assert_eq!(r.full_box().unwrap(), (1, 3));
        assert_eq!(r.u16().unwrap(), 0x0909);
        assert!(r.u8().is_err());
        assert!(
            path(&file, 0..file.len(), &[b"meta", b"none"])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_boxes_that_overrun() {
        let mut file = make(b"ftyp", b"heic");
        file[3] = 200;
        assert!(top_level(&file).is_err());
        // Zero padding at the end is tolerated.
        let mut padded = make(b"ftyp", b"heic");
        padded.extend([0, 0, 0]);
        assert_eq!(top_level(&padded).unwrap().len(), 1);
    }
}
