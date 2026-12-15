//! Android Motion Photos: a JPEG with a short MP4 appended.
//!
//! Three descriptions of where the video is are understood, and when a file
//! has several they must agree:
//! - Google's Motion Photo format: an XMP `Container:Directory` listing the
//!   items after the JPEG with their lengths (`PXL_….MP.jpg`).
//! - Google's older MicroVideo format: XMP `GCamera:MicroVideoOffset`, the
//!   distance from the end of the file to the video (`MVIMG_….jpg`).
//! - Samsung's trailer: a `MotionPhoto_Data` block listed in the SEF
//!   directory at the end of the file.
//!
//! A rebuilt file keeps the JPEG byte for byte (only the numbers in its XMP
//! change, padded so the JPEG keeps its size, so offsets into it stay valid),
//! then the new video, then the trailer with its offsets updated.

use std::ops::Range;

use crate::bmff;
use crate::error::{PhoneError, Result, malformed};
use crate::xmpscan::{self, Value};

const CAMERA_NS: &str = "http://ns.google.com/photos/1.0/camera/";
const CONTAINER_NS: &str = "http://ns.google.com/photos/1.0/container/";
const ITEM_NS: &str = "http://ns.google.com/photos/1.0/container/item/";
const SAMSUNG_VIDEO: &[u8] = b"MotionPhoto_Data";

/// What a number in the file measures, so it can be recomputed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Measure {
    /// From the start of the video to the end of the file.
    VideoToEnd,
    /// The video's length.
    VideoLength,
    /// From the end of the video to the end of the file.
    AfterVideo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    /// The digits, as a range of the file.
    range: Range<usize>,
    measure: Measure,
}

/// Samsung's SEF directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SefEntry {
    /// Where the entry's offset and length fields are in the file.
    at: usize,
    block: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MotionPhoto<'a> {
    data: &'a [u8],
    /// Where the primary JPEG ends (after its EOI marker).
    pub image_end: usize,
    /// The embedded MP4.
    pub video: Range<usize>,
    xmp: Option<Range<usize>>,
    fields: Vec<Field>,
    sef: Option<(usize, Vec<SefEntry>)>,
    pub formats: Vec<&'static str>,
}

/// Whether a JPEG's XMP declares it a Motion Photo (cheap; reads the XMP only).
pub fn declared(jpeg: &[u8]) -> bool {
    let Some(r) = densify_image::jpeg::xmp_range(jpeg) else {
        return false;
    };
    let x = String::from_utf8_lossy(&jpeg[r]);
    ["MotionPhoto", "MicroVideo"]
        .iter()
        .any(|p| xmpscan::property(&x, CAMERA_NS, p).is_some_and(|v| v.text == "1"))
}

/// Whether the file ends with a Samsung trailer that holds a video.
pub fn samsung_tail(data: &[u8]) -> bool {
    sef_directory(data).is_some_and(|(_, entries)| {
        entries
            .iter()
            .any(|e| block_name(data, &e.block) == Some(SAMSUNG_VIDEO))
    })
}

/// Whether this looks like a Motion Photo at all (declared or by its trailer).
pub fn is_motion_photo(data: &[u8]) -> bool {
    data.starts_with(&[0xFF, 0xD8]) && (declared(data) || samsung_tail(data))
}

fn sef_directory(data: &[u8]) -> Option<(usize, Vec<SefEntry>)> {
    let n = data.len();
    (data.get(n.checked_sub(4)?..)? == b"SEFT").then_some(())?;
    let len = u32::from_le_bytes(data.get(n - 8..n - 4)?.try_into().ok()?) as usize;
    let dir = n.checked_sub(8)?.checked_sub(len)?;
    (data.get(dir..dir + 4)? == b"SEFH").then_some(())?;
    let count = u32::from_le_bytes(data.get(dir + 8..dir + 12)?.try_into().ok()?) as usize;
    let mut entries = Vec::new();
    for i in 0..count.min(256) {
        let at = dir + 12 + i * 12;
        let off = u32::from_le_bytes(data.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let size = u32::from_le_bytes(data.get(at + 8..at + 12)?.try_into().ok()?) as usize;
        let start = dir.checked_sub(off)?;
        (start + size <= dir).then_some(())?;
        entries.push(SefEntry {
            at,
            block: start..start + size,
        });
    }
    Some((dir, entries))
}

/// A SEF block's name: blocks start with two 16-bit fields, a 32-bit name
/// length and the name.
fn block_name<'a>(data: &'a [u8], block: &Range<usize>) -> Option<&'a [u8]> {
    let b = data.get(block.clone())?;
    let len = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    b.get(8..8 + len)
}

/// Where a run of ISO-BMFF boxes starting at `start` ends.
fn boxes_end(data: &[u8], start: usize, limit: usize) -> Option<usize> {
    let boxes = bmff::children(data, start..limit)
        .ok()
        .filter(|b| !b.is_empty())?;
    (&boxes[0].kind == b"ftyp").then_some(())?;
    Some(boxes.last()?.end)
}

/// The longest prefix of boxes from `start` that parse (ignores what follows).
fn leading_boxes_end(data: &[u8], start: usize, limit: usize) -> Option<usize> {
    let mut pos = start;
    let mut first = true;
    while pos + 8 <= limit {
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &data[pos + 4..pos + 8];
        if first && kind != b"ftyp" {
            return None;
        }
        let size = match size {
            1 => usize::try_from(u64::from_be_bytes(
                data.get(pos + 8..pos + 16)?.try_into().ok()?,
            ))
            .ok()?,
            0 => limit - pos,
            n => n,
        };
        if size < 8
            || pos + size > limit
            || !kind
                .iter()
                .all(|c| c.is_ascii_graphic() || *c == b' ' || *c == 0xA9)
        {
            break;
        }
        pos += size;
        first = false;
    }
    (!first).then_some(pos)
}

impl<'a> MotionPhoto<'a> {
    /// Find the video. Fails when this isn't a Motion Photo, or when its
    /// descriptions disagree or don't lead to an MP4.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if !data.starts_with(&[0xFF, 0xD8]) {
            return Err(PhoneError::Unsupported("not a JPEG".into()));
        }
        let image_end = densify_image::jpeg::image_end(data, 0)
            .ok_or_else(|| malformed("JPEG without an end"))?;
        let xmp = densify_image::jpeg::xmp_range(data);
        let text = xmp
            .clone()
            .map(|r| String::from_utf8_lossy(&data[r]).into_owned());
        let base = xmp.as_ref().map_or(0, |r| r.start);
        let n = data.len();
        let mut starts: Vec<(usize, &'static str)> = Vec::new();
        let mut formats = Vec::new();
        // Numbers and what they measure are worked out once the video is known.
        let mut container_lengths: Vec<(Value, Option<Value>)> = Vec::new();
        let mut micro: Option<Value> = None;

        if let Some(x) = &text {
            let flag = |p: &str| xmpscan::property(x, CAMERA_NS, p).is_some_and(|v| v.text == "1");
            if flag("MicroVideo")
                && let Some(off) = xmpscan::property(x, CAMERA_NS, "MicroVideoOffset")
            {
                let o: usize = off
                    .text
                    .parse()
                    .map_err(|_| malformed("MicroVideoOffset isn't a number"))?;
                starts.push((
                    n.checked_sub(o)
                        .ok_or_else(|| malformed("MicroVideoOffset past the start"))?,
                    "MicroVideo",
                ));
                formats.push("Google MicroVideo");
                micro = Some(off);
            }
            if let Some(items) = container_items(x) {
                // Walk from the end: each item is followed by its padding.
                let mut end = n;
                let mut video = None;
                for (mime, length, padding) in items.iter().skip(1).rev() {
                    let pad: usize = padding
                        .as_ref()
                        .map_or(Ok(0), |p| p.text.parse())
                        .map_err(|_| malformed("bad Item:Padding"))?;
                    let len: usize = length
                        .as_ref()
                        .ok_or_else(|| malformed("Container item without Item:Length"))?
                        .text
                        .parse()
                        .map_err(|_| malformed("bad Item:Length"))?;
                    end = end
                        .checked_sub(pad)
                        .and_then(|e| e.checked_sub(len))
                        .ok_or_else(|| malformed("Container items longer than the file"))?;
                    if mime.starts_with("video/") && video.is_none() {
                        video = Some(end);
                        if let Some(l) = length {
                            container_lengths.push((l.clone(), padding.clone()));
                        }
                    }
                }
                if let Some(v) = video {
                    starts.push((v, "Container"));
                    formats.push("Google Motion Photo");
                }
                if flag("MotionPhoto") && video.is_none() {
                    return Err(malformed("Motion Photo whose directory lists no video"));
                }
            }
        }
        let sef = sef_directory(data);
        if let Some((_, entries)) = &sef
            && let Some(e) = entries
                .iter()
                .find(|e| block_name(data, &e.block) == Some(SAMSUNG_VIDEO))
        {
            starts.push((e.block.start + 8 + SAMSUNG_VIDEO.len(), "Samsung"));
            formats.push("Samsung Motion Photo");
        }
        let Some(&(start, _)) = starts.first() else {
            return Err(PhoneError::Unsupported("not a Motion Photo".into()));
        };
        if let Some((_, who)) = starts.iter().find(|(s, _)| *s != start) {
            return Err(PhoneError::Unsupported(format!(
                "its descriptions of where the video starts disagree ({who})"
            )));
        }
        if start < image_end {
            return Err(malformed("the video would start inside the photo"));
        }
        let limit = sef.as_ref().map_or(n, |(dir, entries)| {
            entries
                .iter()
                .find(|e| block_name(data, &e.block) == Some(SAMSUNG_VIDEO))
                .map_or(*dir, |e| e.block.end)
        });
        let video_end = boxes_end(data, start, limit)
            .or_else(|| leading_boxes_end(data, start, limit))
            .ok_or_else(|| PhoneError::Unsupported("no MP4 where its video should be".into()))?;
        let video = start..video_end;

        let measure = |value: usize| -> Option<Measure> {
            if value == n - video.start {
                Some(Measure::VideoToEnd)
            } else if value == video.len() {
                Some(Measure::VideoLength)
            } else if value == n - video.end {
                Some(Measure::AfterVideo)
            } else {
                None
            }
        };
        let mut fields = Vec::new();
        let mut field = |v: &Value, what: &str| -> Result<()> {
            let num: usize = v
                .text
                .parse()
                .map_err(|_| malformed(format!("bad {what}")))?;
            // A padding of 0 with nothing after the video needs no update.
            let m = measure(num).ok_or_else(|| {
                PhoneError::Unsupported(format!("can't tell what its {what} of {num} measures"))
            })?;
            fields.push(Field {
                range: base + v.range.start..base + v.range.end,
                measure: m,
            });
            Ok(())
        };
        if let Some(off) = &micro {
            field(off, "MicroVideoOffset")?;
        }
        for (len, pad) in &container_lengths {
            field(len, "Item:Length")?;
            if let Some(p) = pad {
                field(p, "Item:Padding")?;
            }
        }
        Ok(Self {
            data,
            image_end,
            video,
            xmp,
            fields,
            sef,
            formats,
        })
    }

    pub fn video_bytes(&self) -> &'a [u8] {
        &self.data[self.video.clone()]
    }

    /// The photo without the video: the JPEG and anything between it and the
    /// video (such as an Ultra HDR gain map image).
    pub fn still_bytes(&self) -> &'a [u8] {
        let end = match &self.sef {
            // A Samsung block header sits just before the video.
            Some((_, entries)) => entries
                .iter()
                .find(|e| block_name(self.data, &e.block) == Some(SAMSUNG_VIDEO))
                .map_or(self.video.start, |e| e.block.start),
            None => self.video.start,
        };
        &self.data[..end]
    }

    /// The same Motion Photo with `video` in place of its own.
    pub fn rebuild(&self, video: &[u8]) -> Result<Vec<u8>> {
        if video.len() > u32::MAX as usize {
            return Err(PhoneError::Unsupported("video too large".into()));
        }
        let n = self.data.len();
        let new_n = n - self.video.len() + video.len();
        let shift = video.len() as i64 - self.video.len() as i64;
        let new_video = self.video.start..self.video.start + video.len();
        let value = |m: Measure| match m {
            Measure::VideoToEnd => new_n - new_video.start,
            Measure::VideoLength => video.len(),
            Measure::AfterVideo => new_n - new_video.end,
        };
        let mut head = self.data[..self.video.start].to_vec();
        if let Some(xr) = &self.xmp {
            let edits: Vec<(Range<usize>, String)> = self
                .fields
                .iter()
                .map(|f| {
                    (
                        f.range.start - xr.start..f.range.end - xr.start,
                        value(f.measure).to_string(),
                    )
                })
                .collect();
            let patched =
                xmpscan::patch_same_length(&self.data[xr.clone()], &edits).ok_or_else(|| {
                    PhoneError::Unsupported("no room in its XMP for the new video's offsets".into())
                })?;
            head[xr.clone()].copy_from_slice(&patched);
        }
        let mut out = head;
        out.extend_from_slice(video);
        out.extend_from_slice(&self.data[self.video.end..]);
        if let Some((_, entries)) = &self.sef {
            // Offsets count back from the directory, which moved by `shift`;
            // blocks before the video stayed put, the video's block resized.
            for e in entries {
                let new_at = if e.at >= self.video.end {
                    (e.at as i64 + shift) as usize
                } else {
                    e.at
                };
                let (mut off, mut size) = (
                    i64::from(u32::from_le_bytes(
                        out[new_at + 4..new_at + 8].try_into().unwrap_or_default(),
                    )),
                    i64::from(u32::from_le_bytes(
                        out[new_at + 8..new_at + 12].try_into().unwrap_or_default(),
                    )),
                );
                if e.block.start < self.video.start {
                    off += shift;
                }
                if e.block.start < self.video.start && e.block.end >= self.video.end {
                    size += shift;
                }
                out[new_at + 4..new_at + 8].copy_from_slice(&(off as u32).to_le_bytes());
                out[new_at + 8..new_at + 12].copy_from_slice(&(size as u32).to_le_bytes());
            }
        }
        debug_assert_eq!(out.len(), new_n);

        // Read it back: the video must be found exactly where it was put,
        // and everything else must be as before.
        let check = MotionPhoto::parse(&out).map_err(|e| {
            PhoneError::Verification(format!("rebuilt Motion Photo doesn't parse: {e}"))
        })?;
        if check.video != new_video || check.video_bytes() != video {
            return Err(PhoneError::Verification(
                "rebuilt Motion Photo points at the wrong bytes".into(),
            ));
        }
        if check.image_end != self.image_end
            || densify_image::jpeg::mpf_images(&out) != densify_image::jpeg::mpf_images(self.data)
        {
            return Err(PhoneError::Verification(
                "rebuilt photo's structure changed".into(),
            ));
        }
        Ok(out)
    }
}

/// The Container directory's items: (mime, length, padding).
type Items = Vec<(String, Option<Value>, Option<Value>)>;

fn container_items(x: &str) -> Option<Items> {
    let cp = xmpscan::prefixes(x, CONTAINER_NS);
    let ip = xmpscan::prefixes(x, ITEM_NS);
    let (cp, ip) = (cp.first()?, ip.first()?);
    let items: Items = xmpscan::tags(x, cp, "Item")
        .into_iter()
        .map(|t| {
            let get = |k: &str| xmpscan::attribute(x, t.clone(), &format!("{ip}:{k}"));
            (
                get("Mime").map(|v| v.text).unwrap_or_default(),
                get("Length"),
                get("Padding"),
            )
        })
        .collect();
    (!items.is_empty()).then_some(items)
}

/// Builders for synthetic Motion Photos, for tests.
pub mod build {
    /// XMP for a Google Motion Photo whose video is `video_len` bytes.
    pub fn container_xmp(video_len: usize, micro_offset: Option<usize>) -> String {
        let micro = micro_offset.map_or(String::new(), |o| {
            format!(r#" GCamera:MicroVideo="1" GCamera:MicroVideoVersion="1" GCamera:MicroVideoOffset="{o}""#)
        });
        format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:GCamera="http://ns.google.com/photos/1.0/camera/"
    xmlns:Container="http://ns.google.com/photos/1.0/container/"
    xmlns:Item="http://ns.google.com/photos/1.0/container/item/"
    GCamera:MotionPhoto="1" GCamera:MotionPhotoVersion="1"
    GCamera:MotionPhotoPresentationTimestampUs="500000"{micro}>
   <Container:Directory>
    <rdf:Seq>
     <rdf:li rdf:parseType="Resource">
      <Container:Item Item:Mime="image/jpeg" Item:Semantic="Primary" Item:Length="0" Item:Padding="0"/>
     </rdf:li>
     <rdf:li rdf:parseType="Resource">
      <Container:Item Item:Mime="video/mp4" Item:Semantic="MotionPhoto" Item:Length="{video_len}" Item:Padding="0"/>
     </rdf:li>
    </rdf:Seq>
   </Container:Directory>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
{pad}
<?xpacket end="w"?>"#,
            pad = " ".repeat(200)
        )
    }

    /// A Samsung-style trailer: a `MotionPhoto_Data` block holding `video`,
    /// then the SEF directory. Returns (block, directory+tail).
    pub fn samsung(video: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let name = super::SAMSUNG_VIDEO;
        let mut block = vec![0, 0, 0x30, 0x0a];
        block.extend((name.len() as u32).to_le_bytes());
        block.extend_from_slice(name);
        block.extend_from_slice(video);
        let mut dir = b"SEFH".to_vec();
        dir.extend(106u32.to_le_bytes());
        dir.extend(1u32.to_le_bytes());
        dir.extend([0, 0, 0x30, 0x0a]);
        dir.extend((block.len() as u32).to_le_bytes()); // offset back from SEFH
        dir.extend((block.len() as u32).to_le_bytes());
        let len = dir.len() as u32;
        dir.extend(len.to_le_bytes());
        dir.extend(b"SEFT");
        (block, dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(xmp: Option<&str>) -> Vec<u8> {
        let exif = densify_image::exif::build::camera_exif(1, None, true, false);
        densify_image::jpeg::build::jpeg_with(Some(&exif), xmp.map(str::as_bytes))
    }

    /// A tiny but well-formed MP4 box sequence.
    fn mp4(len: usize) -> Vec<u8> {
        let mut v = bmff::make(b"ftyp", b"isom\0\0\0\0isomiso2mp41");
        v.extend(bmff::make(b"mdat", &vec![7; len]));
        v
    }

    fn google(video: &[u8], with_micro: bool) -> Vec<u8> {
        // The video is last, so MicroVideoOffset (end of file to video) is its length.
        let x = build::container_xmp(video.len(), with_micro.then_some(video.len()));
        let mut f = jpeg(Some(&x));
        f.extend_from_slice(video);
        f
    }

    #[test]
    fn finds_and_replaces_a_google_motion_photo_video() {
        let video = mp4(500);
        let file = google(&video, true);
        assert!(declared(&file) && is_motion_photo(&file));
        let mp = MotionPhoto::parse(&file).unwrap();
        assert_eq!(mp.video_bytes(), &video[..]);
        assert_eq!(mp.formats, vec!["Google MicroVideo", "Google Motion Photo"]);
        assert_eq!(mp.still_bytes().len(), mp.image_end);

        let smaller = mp4(120);
        let rebuilt = mp.rebuild(&smaller).unwrap();
        assert_eq!(rebuilt.len(), file.len() - video.len() + smaller.len());
        let again = MotionPhoto::parse(&rebuilt).unwrap();
        assert_eq!(again.video_bytes(), &smaller[..]);
        // The photo is untouched apart from the numbers in its XMP.
        assert_eq!(rebuilt[..again.image_end].len(), file[..mp.image_end].len());
        let differing = rebuilt[..mp.image_end]
            .iter()
            .zip(&file[..mp.image_end])
            .filter(|(a, b)| a != b)
            .count();
        assert!(differing < 40, "{differing} bytes changed");
        assert!(densify_image::decode(&rebuilt, false).is_ok());
        // Larger replacements work too, as long as the XMP has room.
        let larger = mp4(900);
        assert_eq!(
            MotionPhoto::parse(&mp.rebuild(&larger).unwrap())
                .unwrap()
                .video_bytes(),
            &larger[..]
        );
    }

    #[test]
    fn samsung_trailer_offsets_are_updated() {
        let video = mp4(300);
        let (block, dir) = build::samsung(&video);
        let mut file = jpeg(None);
        file.extend(&block);
        file.extend(&dir);
        assert!(!declared(&file) && samsung_tail(&file));
        let mp = MotionPhoto::parse(&file).unwrap();
        assert_eq!(mp.video_bytes(), &video[..]);
        assert_eq!(mp.formats, vec!["Samsung Motion Photo"]);
        assert_eq!(mp.still_bytes().len(), file.len() - block.len() - dir.len());
        let smaller = mp4(50);
        let rebuilt = mp.rebuild(&smaller).unwrap();
        assert_eq!(
            MotionPhoto::parse(&rebuilt).unwrap().video_bytes(),
            &smaller[..]
        );
    }

    #[test]
    fn disagreement_and_garbage_are_refused() {
        let video = mp4(200);
        // MicroVideoOffset pointing somewhere else than the directory says.
        let x = build::container_xmp(video.len(), Some(video.len() + 3));
        let mut f = jpeg(Some(&x));
        f.extend_from_slice(&video);
        assert!(
            matches!(MotionPhoto::parse(&f), Err(PhoneError::Unsupported(m)) if m.contains("disagree"))
        );
        // Declared, but there is no MP4 at the end.
        let x = build::container_xmp(100, None);
        let mut f = jpeg(Some(&x));
        f.extend([9u8; 100]);
        assert!(MotionPhoto::parse(&f).is_err());
        // A plain JPEG.
        assert!(matches!(
            MotionPhoto::parse(&jpeg(None)),
            Err(PhoneError::Unsupported(_))
        ));
        assert!(!is_motion_photo(&jpeg(None)));
    }
}
