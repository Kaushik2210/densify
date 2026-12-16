//! HEIF structure: the items of a HEIC file (image tiles, grids, auxiliary
//! images, EXIF, XMP), their properties and where their data is.
//!
//! Only reads; nothing here decodes pixels.

use std::ops::Range;

use crate::bmff::{self, BoxRef, Reader, fourcc};
use crate::error::{PhoneError, Result, malformed};

/// Brands that mark a file as HEIF still images coded with HEVC.
const HEVC_BRANDS: [&[u8; 4]; 4] = [b"heic", b"heix", b"heim", b"heis"];

#[derive(Debug, Clone, PartialEq)]
pub enum Colour {
    /// Coding-independent code points (ITU-T H.273).
    Nclx {
        primaries: u16,
        transfer: u16,
        matrix: u16,
        full_range: bool,
    },
    /// An ICC profile, as a range of the file.
    Icc(Range<usize>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Property {
    /// HEVC decoder configuration (body range in the file).
    Hvcc(Range<usize>),
    /// Image spatial extents.
    Ispe {
        width: u32,
        height: u32,
    },
    Colr(Colour),
    /// Rotation anticlockwise, in quarter turns.
    Irot(u8),
    /// Mirroring: 0 flips about a vertical axis (left-right), 1 about a
    /// horizontal axis (top-bottom).
    Imir(u8),
    /// Clean aperture: a centred crop.
    Clap {
        width: (u32, u32),
        height: (u32, u32),
        horiz_off: (i32, u32),
        vert_off: (i32, u32),
    },
    /// Bits per channel.
    Pixi(Vec<u8>),
    /// What an auxiliary image is (alpha, depth, an HDR gain map…).
    AuxC(String),
    Other([u8; 4]),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: u32,
    pub kind: [u8; 4],
    /// MIME type of a `mime` item.
    pub content_type: String,
    pub hidden: bool,
    /// Indexes (from 1) into the property list, with "essential" flags, in
    /// the order they apply.
    pub props: Vec<(u16, bool)>,
    construction: u8,
    extents: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reference {
    kind: [u8; 4],
    from: u32,
    to: Vec<u32>,
}

/// A grid of equally sized tiles making up one image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub rows: u32,
    pub columns: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct Heif<'a> {
    data: &'a [u8],
    pub primary: u32,
    pub items: Vec<Item>,
    properties: Vec<Property>,
    refs: Vec<Reference>,
    idat: Option<Range<usize>>,
}

/// Whether a file's brands say it is an HEVC-coded HEIF image.
pub fn is_heic(data: &[u8]) -> bool {
    brands(data).is_some_and(|b| b.iter().any(|x| HEVC_BRANDS.contains(&x)))
}

fn brands(data: &[u8]) -> Option<Vec<[u8; 4]>> {
    let ftyp = *bmff::top_level(data).ok()?.first()?;
    (&ftyp.kind == b"ftyp").then_some(())?;
    let body = &data[ftyp.body_range()];
    let mut out = vec![body.get(0..4)?.try_into().ok()?];
    out.extend(body.get(8..)?.as_chunks::<4>().0.iter().copied());
    Some(out)
}

impl<'a> Heif<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if !is_heic(data) {
            return Err(PhoneError::Unsupported(
                "not an HEVC-coded HEIF image".into(),
            ));
        }
        let top = bmff::top_level(data)?;
        let meta = bmff::find(&top, b"meta").ok_or_else(|| malformed("HEIF without a meta box"))?;
        // meta is a full box: its children start after version and flags.
        let boxes = bmff::children(data, meta.body + 4..meta.end)?;
        let get = |k: &[u8; 4]| bmff::find(&boxes, k);

        let hdlr = get(b"hdlr").ok_or_else(|| malformed("HEIF without a handler"))?;
        let mut r = Reader::new(&data[hdlr.body_range()]);
        r.full_box()?;
        r.u32()?;
        if &r.fourcc()? != b"pict" {
            return Err(malformed("HEIF meta box isn't for pictures"));
        }

        let pitm = get(b"pitm").ok_or_else(|| malformed("HEIF without a primary item"))?;
        let mut r = Reader::new(&data[pitm.body_range()]);
        let (v, _) = r.full_box()?;
        let primary = if v == 0 {
            u32::from(r.u16()?)
        } else {
            r.u32()?
        };

        let mut items = parse_iinf(
            data,
            get(b"iinf").ok_or_else(|| malformed("HEIF without items"))?,
        )?;
        if let Some(iloc) = get(b"iloc") {
            parse_iloc(&data[iloc.body_range()], &mut items)?;
        }
        let refs = match get(b"iref") {
            Some(b) => parse_iref(&data[b.body_range()])?,
            None => Vec::new(),
        };
        let mut properties = Vec::new();
        if let Some(iprp) = get(b"iprp") {
            let kids = bmff::children(data, iprp.body_range())?;
            if let Some(ipco) = bmff::find(&kids, b"ipco") {
                for p in bmff::children(data, ipco.body_range())? {
                    properties.push(parse_property(data, p)?);
                }
            }
            for ipma in kids.iter().filter(|b| &b.kind == b"ipma") {
                parse_ipma(&data[ipma.body_range()], &mut items)?;
            }
        }
        let heif = Self {
            data,
            primary,
            items,
            properties,
            refs,
            idat: get(b"idat").map(|b| b.body_range()),
        };
        heif.item(primary)?;
        Ok(heif)
    }

    pub fn item(&self, id: u32) -> Result<&Item> {
        self.items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| malformed(format!("item {id} is referenced but missing")))
    }

    /// The properties of an item, in the order they apply.
    pub fn properties(&self, id: u32) -> Vec<&Property> {
        self.item(id).map_or_else(
            |_| Vec::new(),
            |item| {
                item.props
                    .iter()
                    .filter_map(|&(i, _)| self.properties.get(usize::from(i).checked_sub(1)?))
                    .collect()
            },
        )
    }

    /// Essential properties densify doesn't understand: an image with any
    /// can't be decoded faithfully.
    pub fn unknown_essentials(&self, id: u32) -> Vec<String> {
        let Ok(item) = self.item(id) else {
            return Vec::new();
        };
        item.props
            .iter()
            .filter(|&&(_, essential)| essential)
            .filter_map(
                |&(i, _)| match self.properties.get(usize::from(i).checked_sub(1)?)? {
                    Property::Other(k) => Some(fourcc(k)),
                    _ => None,
                },
            )
            .collect()
    }

    /// Items `from` refers to with a reference of `kind`, in order.
    pub fn references(&self, kind: &[u8; 4], from: u32) -> Vec<u32> {
        self.refs
            .iter()
            .filter(|r| &r.kind == kind && r.from == from)
            .flat_map(|r| r.to.iter().copied())
            .collect()
    }

    /// Items that refer to `to` with a reference of `kind`.
    pub fn referring(&self, kind: &[u8; 4], to: u32) -> Vec<u32> {
        self.refs
            .iter()
            .filter(|r| &r.kind == kind && r.to.contains(&to))
            .map(|r| r.from)
            .collect()
    }

    /// An item's data, gathered from its extents.
    pub fn item_data(&self, id: u32) -> Result<Vec<u8>> {
        let item = self.item(id)?;
        let source: &[u8] = match item.construction {
            0 => self.data,
            1 => {
                let r = self
                    .idat
                    .clone()
                    .ok_or_else(|| malformed("item data in a missing idat"))?;
                &self.data[r]
            }
            n => {
                return Err(PhoneError::Unsupported(format!(
                    "HEIF item data built by construction method {n}"
                )));
            }
        };
        let mut out = Vec::new();
        for &(offset, len) in &item.extents {
            let start = usize::try_from(offset).map_err(|_| malformed("extent offset"))?;
            let len = usize::try_from(len).map_err(|_| malformed("extent length"))?;
            let end = start
                .checked_add(len)
                .ok_or_else(|| malformed("extent length"))?;
            let chunk = source.get(start..end).ok_or_else(|| {
                malformed(format!("item {id}'s data is past the end of the file"))
            })?;
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }

    pub fn grid(&self, id: u32) -> Result<Grid> {
        let data = self.item_data(id)?;
        let mut r = Reader::new(&data);
        r.u8()?;
        let flags = r.u8()?;
        let rows = u32::from(r.u8()?) + 1;
        let columns = u32::from(r.u8()?) + 1;
        let (width, height) = if flags & 1 == 1 {
            (r.u32()?, r.u32()?)
        } else {
            (u32::from(r.u16()?), u32::from(r.u16()?))
        };
        Ok(Grid {
            rows,
            columns,
            width,
            height,
        })
    }

    /// The bytes of a property's range (an hvcC body or ICC profile).
    pub fn bytes(&self, r: Range<usize>) -> &'a [u8] {
        &self.data[r]
    }

    /// The colour description of an item: an ICC profile and/or nclx.
    pub fn colour(&self, id: u32) -> (Option<&'a [u8]>, Option<Colour>) {
        let mut icc = None;
        let mut nclx = None;
        for p in self.properties(id) {
            match p {
                Property::Colr(Colour::Icc(r)) => icc = icc.or(Some(self.bytes(r.clone()))),
                Property::Colr(c @ Colour::Nclx { .. }) => nclx = nclx.or(Some(c.clone())),
                _ => {}
            }
        }
        (icc, nclx)
    }

    /// The EXIF block (TIFF header onwards) describing the primary image.
    pub fn exif(&self) -> Option<Vec<u8>> {
        let id = self.metadata_item(|i| &i.kind == b"Exif")?;
        let data = self.item_data(id).ok()?;
        let skip = u32::from_be_bytes(data.get(0..4)?.try_into().ok()?) as usize;
        data.get(4usize.checked_add(skip)?..).map(<[u8]>::to_vec)
    }

    /// The XMP packet describing the primary image.
    /// Where an item's data is in the file, when it is one contiguous run.
    pub fn item_file_range(&self, id: u32) -> Option<std::ops::Range<usize>> {
        let item = self.item(id).ok()?;
        let base = match item.construction {
            0 => 0,
            1 => self.idat.clone()?.start,
            _ => return None,
        };
        let [(offset, len)] = item.extents[..] else {
            return None;
        };
        let start = base.checked_add(usize::try_from(offset).ok()?)?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        (end <= self.data.len()).then_some(start..end)
    }

    /// The Exif item's TIFF block, as a range of the file.
    pub fn exif_file_range(&self) -> Option<std::ops::Range<usize>> {
        let r = self.item_file_range(self.metadata_item(|i| &i.kind == b"Exif")?)?;
        let skip =
            u32::from_be_bytes(self.data.get(r.start..r.start + 4)?.try_into().ok()?) as usize;
        let start = r.start.checked_add(4)?.checked_add(skip)?;
        (start <= r.end).then_some(start..r.end)
    }

    /// The XMP item, as a range of the file.
    pub fn xmp_file_range(&self) -> Option<std::ops::Range<usize>> {
        self.item_file_range(self.metadata_item(|i| {
            &i.kind == b"mime" && i.content_type.starts_with("application/rdf+xml")
        })?)
    }

    pub fn xmp(&self) -> Option<Vec<u8>> {
        let id = self.metadata_item(|i| {
            &i.kind == b"mime" && i.content_type.starts_with("application/rdf+xml")
        })?;
        self.item_data(id).ok()
    }

    /// A metadata item: one describing the primary image (cdsc), else any.
    fn metadata_item(&self, matches: impl Fn(&Item) -> bool) -> Option<u32> {
        let described = self.referring(b"cdsc", self.primary);
        let candidates: Vec<&Item> = self.items.iter().filter(|i| matches(i)).collect();
        candidates
            .iter()
            .find(|i| described.contains(&i.id))
            .or(candidates.first())
            .map(|i| i.id)
    }

    /// Auxiliary images of the primary image (alpha, depth, gain maps…) by
    /// their type URN.
    pub fn auxiliary(&self) -> Vec<(u32, String)> {
        self.referring(b"auxl", self.primary)
            .into_iter()
            .map(|id| {
                let urn = self
                    .properties(id)
                    .into_iter()
                    .find_map(|p| match p {
                        Property::AuxC(u) => Some(u.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                (id, urn)
            })
            .collect()
    }

    /// Whether the file has an ISO 21496-1 gain map (a `tmap` item).
    pub fn has_tone_map(&self) -> bool {
        self.items.iter().any(|i| &i.kind == b"tmap")
    }

    /// Size of an item from its `ispe` property.
    pub fn size(&self, id: u32) -> Option<(u32, u32)> {
        self.properties(id).into_iter().find_map(|p| match p {
            Property::Ispe { width, height } => Some((*width, *height)),
            _ => None,
        })
    }

    /// The hvcC body of an HEVC-coded item.
    pub fn hvcc(&self, id: u32) -> Option<&'a [u8]> {
        self.properties(id).into_iter().find_map(|p| match p {
            Property::Hvcc(r) => Some(self.bytes(r.clone())),
            _ => None,
        })
    }
}

/// A readable name for an auxiliary image type.
pub fn describe_aux(urn: &str) -> &'static str {
    let u = urn.to_ascii_lowercase();
    if u.contains("hdrgainmap") || u.contains("gainmap") {
        "an HDR gain map"
    } else if u.contains("portraiteffectsmatte") || u.contains("matte") {
        "a portrait matte"
    } else if u.contains("depth") || u.ends_with("auxid:2") || u.contains("disparity") {
        "a depth map"
    } else if u.contains("alpha") || u.ends_with("auxid:1") {
        "transparency"
    } else {
        "an auxiliary image"
    }
}

fn parse_iinf(data: &[u8], iinf: BoxRef) -> Result<Vec<Item>> {
    let mut r = Reader::new(&data[iinf.body_range()]);
    let (v, _) = r.full_box()?;
    let header = if v == 0 { 6 } else { 8 };
    let mut items = Vec::new();
    for infe in bmff::children(data, iinf.body + header..iinf.end)? {
        if &infe.kind != b"infe" {
            continue;
        }
        let mut r = Reader::new(&data[infe.body_range()]);
        let (v, flags) = r.full_box()?;
        if v < 2 {
            // Version 0/1 entries (no item type) belong to non-image uses.
            continue;
        }
        let id = if v == 2 {
            u32::from(r.u16()?)
        } else {
            r.u32()?
        };
        r.u16()?;
        let kind = r.fourcc()?;
        r.cstring()?;
        let content_type = if &kind == b"mime" {
            r.cstring()?
        } else {
            String::new()
        };
        items.push(Item {
            id,
            kind,
            content_type,
            hidden: flags & 1 == 1,
            props: Vec::new(),
            construction: 0,
            extents: Vec::new(),
        });
    }
    Ok(items)
}

fn parse_iloc(body: &[u8], items: &mut [Item]) -> Result<()> {
    let mut r = Reader::new(body);
    let (v, _) = r.full_box()?;
    let sizes = r.u16()?;
    let offset_size = usize::from(sizes >> 12);
    let length_size = usize::from((sizes >> 8) & 0xF);
    let base_offset_size = usize::from((sizes >> 4) & 0xF);
    let index_size = if v >= 1 { usize::from(sizes & 0xF) } else { 0 };
    let count = if v < 2 { u32::from(r.u16()?) } else { r.u32()? };
    for _ in 0..count {
        let id = if v < 2 { u32::from(r.u16()?) } else { r.u32()? };
        let construction = if v >= 1 { (r.u16()? & 0xF) as u8 } else { 0 };
        r.u16()?;
        let base = r.uint(base_offset_size)?;
        let extent_count = r.u16()?;
        let mut extents = Vec::new();
        for _ in 0..extent_count {
            r.uint(index_size)?;
            let offset = r.uint(offset_size)?;
            let len = r.uint(length_size)?;
            extents.push((
                base.checked_add(offset)
                    .ok_or_else(|| malformed("extent offset"))?,
                len,
            ));
        }
        if let Some(item) = items.iter_mut().find(|i| i.id == id) {
            item.construction = construction;
            item.extents = extents;
        }
    }
    Ok(())
}

fn parse_iref(body: &[u8]) -> Result<Vec<Reference>> {
    let mut r = Reader::new(body);
    let (v, _) = r.full_box()?;
    let wide = v != 0;
    let mut out = Vec::new();
    let boxes = bmff::children(body, 4..body.len())?;
    for b in boxes {
        let mut r = Reader::new(&body[b.body_range()]);
        let id = |r: &mut Reader| -> Result<u32> {
            Ok(if wide { r.u32()? } else { u32::from(r.u16()?) })
        };
        let from = id(&mut r)?;
        let n = r.u16()?;
        let to = (0..n).map(|_| id(&mut r)).collect::<Result<_>>()?;
        out.push(Reference {
            kind: b.kind,
            from,
            to,
        });
    }
    Ok(out)
}

fn parse_ipma(body: &[u8], items: &mut [Item]) -> Result<()> {
    let mut r = Reader::new(body);
    let (v, flags) = r.full_box()?;
    let count = r.u32()?;
    for _ in 0..count {
        let id = if v < 1 { u32::from(r.u16()?) } else { r.u32()? };
        let n = r.u8()?;
        let mut props = Vec::new();
        for _ in 0..n {
            props.push(if flags & 1 == 1 {
                let x = r.u16()?;
                (x & 0x7FFF, x & 0x8000 != 0)
            } else {
                let x = r.u8()?;
                (u16::from(x & 0x7F), x & 0x80 != 0)
            });
        }
        if let Some(item) = items.iter_mut().find(|i| i.id == id) {
            item.props.extend(props);
        }
    }
    Ok(())
}

fn parse_property(data: &[u8], b: BoxRef) -> Result<Property> {
    let body = &data[b.body_range()];
    let mut r = Reader::new(body);
    Ok(match &b.kind {
        b"hvcC" => Property::Hvcc(b.body_range()),
        b"ispe" => {
            r.full_box()?;
            Property::Ispe {
                width: r.u32()?,
                height: r.u32()?,
            }
        }
        b"colr" => match &r.fourcc()? {
            b"nclx" => {
                let primaries = r.u16()?;
                let transfer = r.u16()?;
                let matrix = r.u16()?;
                let full_range = r.u8()? & 0x80 != 0;
                Property::Colr(Colour::Nclx {
                    primaries,
                    transfer,
                    matrix,
                    full_range,
                })
            }
            b"prof" | b"rICC" => Property::Colr(Colour::Icc(b.body + 4..b.end)),
            _ => Property::Other(b.kind),
        },
        b"irot" => Property::Irot(r.u8()? & 3),
        b"imir" => Property::Imir(r.u8()? & 1),
        b"clap" => {
            let mut v = [0u32; 8];
            for x in &mut v {
                *x = r.u32()?;
            }
            Property::Clap {
                width: (v[0], v[1]),
                height: (v[2], v[3]),
                horiz_off: (v[4] as i32, v[5]),
                vert_off: (v[6] as i32, v[7]),
            }
        }
        b"pixi" => {
            r.full_box()?;
            let n = r.u8()?;
            Property::Pixi(r.bytes(usize::from(n))?.to_vec())
        }
        b"auxC" => {
            r.full_box()?;
            Property::AuxC(r.cstring()?)
        }
        _ => Property::Other(b.kind),
    })
}

/// Why a HEIC Motion Photo is left as it is.
pub const MOTION_HEIC: &str = "a HEIC Motion Photo: densify rebuilds JPEG Motion Photos, \
     not HEIC ones yet, and converting it would drop its video";

/// Why this HEIC can't be converted without losing something, if it can't.
/// Cheap: reads the structure only.
pub fn blocker(data: &[u8]) -> Option<String> {
    if crate::classify::heic_motion(data) {
        return Some(MOTION_HEIC.into());
    }
    if let Ok(top) = crate::bmff::top_level(data)
        && let Some(b) = top
            .iter()
            .skip(1)
            .find(|b| !matches!(&b.kind, b"meta" | b"mdat" | b"free" | b"skip" | b"idat"))
    {
        return Some(format!(
            "it holds a top-level '{}' box densify doesn't know, which converting would drop",
            crate::bmff::fourcc(&b.kind)
        ));
    }
    match Heif::parse(data) {
        Ok(h) => heif_blocker(&h),
        Err(e) => Some(e.to_string()),
    }
}

pub(crate) fn heif_blocker(h: &Heif) -> Option<String> {
    let primary = h.item(h.primary).ok()?;
    if !matches!(&primary.kind, b"hvc1" | b"grid") {
        return Some(format!(
            "its main image is coded as '{}', not HEVC",
            crate::bmff::fourcc(&primary.kind)
        ));
    }
    if h.has_tone_map() {
        return Some(
            "it has an HDR gain map, which densify can't carry into JPEG XL yet; \
             converting would lose its HDR look"
                .into(),
        );
    }
    let mut aux: Vec<&str> = h
        .auxiliary()
        .iter()
        .map(|(_, urn)| describe_aux(urn))
        .collect();
    aux.dedup();
    if !aux.is_empty() {
        let what = aux.join(" and ");
        return Some(if what.contains("gain map") {
            format!(
                "it has {what}, which densify can't carry into JPEG XL yet; converting would lose its HDR look"
            )
        } else {
            format!("it has {what}, which densify can't carry into JPEG XL yet")
        });
    }
    let unknown = h.unknown_essentials(h.primary);
    if !unknown.is_empty() {
        return Some(format!(
            "it uses image properties densify doesn't understand ({})",
            unknown.join(", ")
        ));
    }
    if let (_, Some(Colour::Nclx { transfer, .. })) = h.colour(h.primary)
        && matches!(transfer, 16 | 18)
    {
        return Some("it's an HDR (PQ/HLG) photo; densify doesn't convert HDR stills yet".into());
    }
    None
}
