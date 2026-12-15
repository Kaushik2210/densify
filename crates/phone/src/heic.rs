//! HEIC photos to JPEG XL.
//!
//! HEIC is parsed here ([`crate::heif`]); each tile's HEVC data goes through
//! ffmpeg in one stream, the tiles are put together into the full image, and
//! the clean-aperture crop, rotation and mirroring are applied. Colour comes
//! from the file's ICC profile, or its nclx code points (sRGB and Display P3
//! are understood). EXIF and XMP are carried over; EXIF orientation is set to
//! 1 because the rotation is now in the pixels.
//!
//! What can't be carried keeps the photo as it is, with the reason: HDR gain
//! maps, depth maps, portrait mattes and transparency (auxiliary images), and
//! HDR (PQ/HLG) photos.

use std::time::Duration;

use densify_image::{Compressed, Pixels};
use densify_video::Tools;

use crate::error::{PhoneError, Result, malformed};
use crate::ffmpeg::pipe;
use crate::heif::{Colour, Heif, Property, describe_aux};
use crate::hevc;

/// Largest image densify decodes: 2^28 pixels (16384 x 16384), ~800 MB at 8 bits.
const MAX_PIXELS: u64 = 1 << 28;
/// Most tiles in one image.
const MAX_TILES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// Butteraugli distance of the JPEG XL encode.
    pub distance: f32,
    pub effort: u8,
    pub strip_gps: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            distance: 1.0,
            effort: 7,
            strip_gps: false,
        }
    }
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

fn heif_blocker(h: &Heif) -> Option<String> {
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

/// The tiles of the primary image, in row-major order, and the grid they form.
fn layout(h: &Heif) -> Result<(Vec<u32>, u32, u32, u32)> {
    let primary = h.item(h.primary)?;
    let (tiles, columns, width, height) = if &primary.kind == b"grid" {
        let g = h.grid(h.primary)?;
        let tiles = h.references(b"dimg", h.primary);
        if tiles.len() != (g.rows * g.columns) as usize {
            return Err(malformed(format!(
                "grid of {}x{} has {} tiles",
                g.columns,
                g.rows,
                tiles.len()
            )));
        }
        (tiles, g.columns, g.width, g.height)
    } else {
        let (w, h2) = h
            .size(h.primary)
            .ok_or_else(|| malformed("image without a size"))?;
        (vec![h.primary], 1, w, h2)
    };
    if tiles.is_empty() || tiles.len() > MAX_TILES {
        return Err(PhoneError::Unsupported(format!("{} tiles", tiles.len())));
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS || width == 0 || height == 0 {
        return Err(PhoneError::Unsupported(format!(
            "{width}x{height} is larger than densify decodes"
        )));
    }
    for &t in &tiles {
        if &h.item(t)?.kind != b"hvc1" {
            return Err(PhoneError::Unsupported("a tile isn't HEVC".into()));
        }
    }
    Ok((tiles, columns, width, height))
}

/// swscale's name for an H.273 matrix.
fn matrix_name(matrix: u16) -> Result<&'static str> {
    Ok(match matrix {
        1 => "bt709",
        2 | 5 | 6 => "bt601",
        4 => "fcc",
        7 => "smpte240m",
        9 | 10 => "bt2020",
        m => {
            return Err(PhoneError::Unsupported(format!(
                "YCbCr matrix {m} isn't supported"
            )));
        }
    })
}

/// What ffprobe says about an HEVC stream.
struct Stream {
    pix_fmt: String,
    color_space: String,
    color_range: String,
}

fn probe(tools: &Tools, first_tile: &[u8]) -> Result<Stream> {
    let out = pipe(
        &tools.ffprobe,
        &[
            "-v",
            "error",
            "-f",
            "hevc",
            "-i",
            "pipe:0",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=pix_fmt,color_space,color_range",
            "-of",
            "default=noprint_wrappers=1",
        ],
        first_tile.to_vec(),
        Duration::from_secs(60),
        64 * 1024,
    )?;
    let out = String::from_utf8_lossy(&out);
    let field = |k: &str| {
        out.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
            .unwrap_or("unknown")
            .trim()
            .to_string()
    };
    Ok(Stream {
        pix_fmt: field("pix_fmt"),
        color_space: field("color_space"),
        color_range: field("color_range"),
    })
}

/// How to turn decoded YCbCr into RGB: the nclx box, else what the HEVC
/// stream says, else HEIF's defaults (BT.601, full range).
fn conversion(nclx: Option<&Colour>, stream: &Stream) -> Result<(&'static str, bool)> {
    if let Some(Colour::Nclx {
        matrix, full_range, ..
    }) = nclx
    {
        return Ok((matrix_name(*matrix)?, *full_range));
    }
    let matrix = match stream.color_space.as_str() {
        "bt709" => "bt709",
        "fcc" => "fcc",
        "smpte240m" => "smpte240m",
        "bt2020nc" | "bt2020c" => "bt2020",
        "gbr" => {
            return Err(PhoneError::Unsupported(
                "RGB-coded HEVC isn't supported".into(),
            ));
        }
        _ => "bt601",
    };
    Ok((matrix, stream.color_range != "tv"))
}

/// Bytes in one raw frame of a planar YCbCr (or gray) pixel format.
fn yuv_frame_size(pix_fmt: &str, w: usize, h: usize) -> Option<usize> {
    let sample = if pix_fmt.ends_with("le") || pix_fmt.ends_with("be") {
        2
    } else {
        1
    };
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let samples = if pix_fmt.starts_with("gray") {
        w * h
    } else if pix_fmt.contains("420") {
        w * h + 2 * cw * ch
    } else if pix_fmt.contains("422") {
        w * h + 2 * cw * h
    } else if pix_fmt.contains("444") {
        3 * w * h
    } else {
        return None;
    };
    Some(samples * sample)
}

/// Pixels of an interleaved image: `bpp` bytes per pixel.
struct Raster {
    width: u32,
    height: u32,
    bpp: usize,
    data: Vec<u8>,
}

impl Raster {
    fn at(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * self.bpp
    }

    fn remap(&self, width: u32, height: u32, src: impl Fn(u32, u32) -> (u32, u32)) -> Raster {
        let mut data = vec![0; width as usize * height as usize * self.bpp];
        for y in 0..height {
            for x in 0..width {
                let (sx, sy) = src(x, y);
                let d = (y as usize * width as usize + x as usize) * self.bpp;
                let s = self.at(sx, sy);
                data[d..d + self.bpp].copy_from_slice(&self.data[s..s + self.bpp]);
            }
        }
        Raster {
            width,
            height,
            bpp: self.bpp,
            data,
        }
    }

    fn crop(&self, x0: u32, y0: u32, width: u32, height: u32) -> Raster {
        self.remap(width, height, |x, y| (x0 + x, y0 + y))
    }

    /// Rotate anticlockwise by `quarters` quarter turns.
    fn rotate(&self, quarters: u8) -> Raster {
        let (w, h) = (self.width, self.height);
        match quarters % 4 {
            1 => self.remap(h, w, |x, y| (w - 1 - y, x)),
            2 => self.remap(w, h, |x, y| (w - 1 - x, h - 1 - y)),
            3 => self.remap(h, w, |x, y| (y, h - 1 - x)),
            _ => self.remap(w, h, |x, y| (x, y)),
        }
    }

    fn mirror(&self, axis: u8) -> Raster {
        let (w, h) = (self.width, self.height);
        if axis == 0 {
            self.remap(w, h, |x, y| (w - 1 - x, y))
        } else {
            self.remap(w, h, |x, y| (x, h - 1 - y))
        }
    }
}

/// The clean aperture crop rectangle, clamped to the image.
fn clap_rect(
    width: u32,
    height: u32,
    cw: (u32, u32),
    ch: (u32, u32),
    ho: (i32, u32),
    vo: (i32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let ratio = |n: f64, d: u32| (d != 0).then(|| n / f64::from(d));
    let w = ratio(f64::from(cw.0), cw.1)?.round();
    let h = ratio(f64::from(ch.0), ch.1)?.round();
    let cx = ratio(f64::from(ho.0), ho.1)? + f64::from(width - 1) / 2.0;
    let cy = ratio(f64::from(vo.0), vo.1)? + f64::from(height - 1) / 2.0;
    let x0 = (cx - (w - 1.0) / 2.0).round();
    let y0 = (cy - (h - 1.0) / 2.0).round();
    if w < 1.0
        || h < 1.0
        || x0 < 0.0
        || y0 < 0.0
        || x0 + w > f64::from(width)
        || y0 + h > f64::from(height)
    {
        return None;
    }
    Some((x0 as u32, y0 as u32, w as u32, h as u32))
}

/// Decode a HEIC photo's main image to upright pixels with its colour profile,
/// EXIF and XMP. Fails with [`PhoneError::Unsupported`] when something in it
/// can't be carried (see [`blocker`]).
pub fn decode(tools: &Tools, data: &[u8]) -> Result<Pixels> {
    let h = Heif::parse(data)?;
    if let Some(why) = heif_blocker(&h) {
        return Err(PhoneError::Unsupported(why));
    }
    let (tiles, columns, width, height) = layout(&h)?;
    let (tile_w, tile_h) = h
        .size(tiles[0])
        .ok_or_else(|| malformed("tile without a size"))?;
    let rows = tiles.len() as u32 / columns;
    if tile_w == 0 || tile_h == 0 || tile_w * columns < width || tile_h * rows < height {
        return Err(malformed("tiles don't cover the image"));
    }
    let config = hevc::parse_config(
        h.hvcc(tiles[0])
            .ok_or_else(|| malformed("tile without hvcC"))?,
    )?;
    let mut stream = Vec::new();
    let mut first = Vec::new();
    for (i, &t) in tiles.iter().enumerate() {
        if h.size(t) != Some((tile_w, tile_h)) {
            return Err(malformed("tiles of different sizes"));
        }
        let c = hevc::parse_config(h.hvcc(t).ok_or_else(|| malformed("tile without hvcC"))?)?;
        let annex_b = hevc::annex_b(&c, &h.item_data(t)?)?;
        if i == 0 {
            first = annex_b.clone();
        }
        stream.extend(annex_b);
    }

    let (icc, nclx) = h.colour(h.primary);
    let nclx = nclx.or_else(|| h.colour(tiles[0]).1);
    let info = probe(tools, &first)?;
    let (matrix, full_range) = conversion(nclx.as_ref(), &info)?;
    let gray = config.chroma_format == 0;
    let deep = config.bit_depth_luma > 8;
    let format = match (gray, deep) {
        (true, false) => "gray",
        (true, true) => "gray16le",
        (false, false) => "rgb24",
        (false, true) => "rgb48le",
    };
    let channels = if gray { 1 } else { 3 };
    let bpp = channels * if deep { 2 } else { 1 };
    let frame = tile_w as usize * tile_h as usize * bpp;
    // The decoder's own format: full-range 8-bit comes out as "yuvj420p",
    // which ffmpeg always converts as full range whatever it's told. The
    // same bytes are relabelled without the "j" below.
    let native = info.pix_fmt.replacen("yuvj", "yuv", 1);
    let yuv_frame = yuv_frame_size(&native, tile_w as usize, tile_h as usize)
        .ok_or_else(|| PhoneError::Unsupported(format!("HEVC pixel format {}", info.pix_fmt)))?;
    // Decoding is fast; a minute plus a second a tile is very generous.
    let timeout = Duration::from_secs(60 + tiles.len() as u64);
    let yuv = pipe(
        &tools.ffmpeg,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "hevc",
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "pipe:1",
        ],
        stream,
        timeout,
        yuv_frame * tiles.len(),
    )?;
    if yuv.len() != yuv_frame * tiles.len() {
        return Err(malformed(format!(
            "decoded {} of {} tiles",
            yuv.len() / yuv_frame.max(1),
            tiles.len()
        )));
    }
    // Convert with the matrix and range chosen above, given as the input's own
    // description so nothing in the stream can override them.
    let (range, colorspace) = (
        if full_range { "pc" } else { "tv" },
        match matrix {
            "bt601" => "smpte170m",
            "bt2020" => "bt2020nc",
            other => other,
        },
    );
    let size = format!("{tile_w}x{tile_h}");
    let filter = format!(
        "scale=in_color_matrix={matrix}:in_range={range}:flags=accurate_rnd+full_chroma_int,format={format}"
    );
    let raw = pipe(
        &tools.ffmpeg,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            &native,
            "-s",
            &size,
            "-color_range",
            range,
            "-colorspace",
            colorspace,
            "-i",
            "pipe:0",
            "-vf",
            &filter,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "pipe:1",
        ],
        yuv,
        timeout,
        frame * tiles.len(),
    )?;
    if raw.len() != frame * tiles.len() {
        return Err(malformed("colour conversion lost tiles"));
    }

    // Put the tiles together.
    let mut canvas = Raster {
        width,
        height,
        bpp,
        data: vec![0; width as usize * height as usize * bpp],
    };
    for (i, tile) in raw.chunks_exact(frame).enumerate() {
        let (tx, ty) = ((i as u32 % columns) * tile_w, (i as u32 / columns) * tile_h);
        if tx >= width || ty >= height {
            continue;
        }
        let copy_w = (tile_w.min(width - tx)) as usize * bpp;
        for row in 0..tile_h.min(height - ty) {
            let s = row as usize * tile_w as usize * bpp;
            let d = canvas.at(tx, ty + row);
            canvas.data[d..d + copy_w].copy_from_slice(&tile[s..s + copy_w]);
        }
    }

    // Transformations, in the order the file lists them.
    for p in h.properties(h.primary) {
        canvas = match p {
            Property::Clap {
                width: cw,
                height: ch,
                horiz_off,
                vert_off,
            } => {
                let (x, y, w, hh) =
                    clap_rect(canvas.width, canvas.height, *cw, *ch, *horiz_off, *vert_off)
                        .ok_or_else(|| malformed("clean aperture outside the image"))?;
                canvas.crop(x, y, w, hh)
            }
            Property::Irot(q) => canvas.rotate(*q),
            Property::Imir(axis) => canvas.mirror(*axis),
            _ => continue,
        };
    }

    let icc = match (icc, nclx) {
        (Some(icc), _) => Some(icc.to_vec()),
        (
            None,
            Some(Colour::Nclx {
                primaries,
                transfer,
                ..
            }),
        ) => nclx_profile(primaries, transfer)?,
        _ => None,
    };
    let mut exif = h.exif();
    if let Some(e) = exif.as_mut() {
        densify_image::exif::reset_orientation(e);
    }
    let mut xmp = h.xmp();
    if let Some(x) = xmp.as_mut() {
        reset_xmp_orientation(x);
    }
    if deep {
        // rgb48le/gray16le from ffmpeg; Pixels holds native-endian samples.
        for pair in canvas.data.as_chunks_mut::<2>().0 {
            *pair = u16::from_le_bytes(*pair).to_ne_bytes();
        }
    }
    Ok(Pixels {
        width: canvas.width,
        height: canvas.height,
        channels: channels as u8,
        sixteen_bit: deep,
        data: canvas.data,
        icc,
        exif,
        xmp,
        orientation: 1,
    })
}

/// An ICC profile for nclx code points: none for sRGB, Display P3's for P3.
fn nclx_profile(primaries: u16, transfer: u16) -> Result<Option<Vec<u8>>> {
    // BT.709-style transfer curves are shown like sRGB by most viewers.
    if !matches!(transfer, 1 | 2 | 6 | 13 | 14 | 15) {
        return Err(PhoneError::Unsupported(format!(
            "transfer characteristics {transfer} aren't supported"
        )));
    }
    match primaries {
        1 | 2 => Ok(None),
        12 => Ok(Some(densify_image::icc::build::display_p3())),
        p => Err(PhoneError::Unsupported(format!(
            "colour primaries {p} aren't supported"
        ))),
    }
}

/// Set an XMP `tiff:Orientation` of one digit to 1, in place.
fn reset_xmp_orientation(xmp: &mut [u8]) {
    for pat in [
        &b"tiff:Orientation=\""[..],
        b"tiff:Orientation='",
        b"<tiff:Orientation>",
    ] {
        let mut from = 0;
        while let Some(i) = xmp[from..].windows(pat.len()).position(|w| w == pat) {
            let at = from + i + pat.len();
            if xmp.get(at).is_some_and(u8::is_ascii_digit)
                && !xmp.get(at + 1).is_some_and(u8::is_ascii_digit)
            {
                xmp[at] = b'1';
            }
            from = at;
        }
    }
}

/// HEIC to visually lossless JPEG XL, scored with SSIMULACRA2 against the
/// decoded HEIC.
/// Remove the location from a HEIC's EXIF and XMP in place (same size, so
/// nothing else in the file moves). Returns whether anything was removed.
pub fn strip_gps_in_place(data: &mut [u8]) -> Result<bool> {
    let (exif, xmp) = {
        let h = Heif::parse(data)?;
        let exif = h
            .exif()
            .filter(|e| densify_image::exif::has_gps(e))
            .map(|_| {
                h.exif_file_range().ok_or_else(|| {
                    PhoneError::Unsupported(
                        "its EXIF is split up, so the location can't be removed in place".into(),
                    )
                })
            });
        let xmp = h.xmp().filter(|x| densify_image::xmp::has_gps(x)).map(|_| {
            h.xmp_file_range().ok_or_else(|| {
                PhoneError::Unsupported(
                    "its XMP is split up, so the location can't be removed in place".into(),
                )
            })
        });
        (exif.transpose()?, xmp.transpose()?)
    };
    let mut changed = false;
    if let Some(r) = exif {
        changed |= densify_image::strip_exif_gps(&mut data[r])?;
    }
    if let Some(r) = xmp {
        changed |= densify_image::xmp::strip_gps(&mut data[r]);
    }
    let h = Heif::parse(data)?;
    if h.exif().is_some_and(|e| densify_image::exif::has_gps(&e))
        || h.xmp().is_some_and(|x| densify_image::xmp::has_gps(&x))
    {
        return Err(PhoneError::Verification(
            "the HEIC still holds a location".into(),
        ));
    }
    Ok(changed)
}

pub fn compress(tools: &Tools, data: &[u8], options: &Options) -> Result<Compressed> {
    let mut px = decode(tools, data)?;
    let mut notes = Vec::new();
    if options.strip_gps {
        let mut stripped = false;
        if let Some(e) = px.exif.as_mut() {
            stripped |= densify_image::strip_exif_gps(e)?;
        }
        if let Some(x) = px.xmp.as_mut() {
            stripped |= densify_image::xmp::strip_gps(x);
            if densify_image::xmp::has_gps(x) {
                return Err(PhoneError::Verification(
                    "XMP still holds a location".into(),
                ));
            }
        }
        if stripped {
            notes.push("location removed".into());
        }
    }
    let mut c = densify_image::compress_pixels(&px, options.distance, options.effort)?;
    if options.strip_gps && densify_image::output_has_gps(&c.data) {
        return Err(PhoneError::Verification(
            "the output still holds a GPS location".into(),
        ));
    }
    let h = Heif::parse(data)?;
    if !h.referring(b"thmb", h.primary).is_empty() {
        notes.push(
            "the HEIC's embedded thumbnail isn't carried over (JPEG XL viewers don't need one)"
                .into(),
        );
    }
    c.notes.extend(notes);
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raster(w: u32, h: u32) -> Raster {
        Raster {
            width: w,
            height: h,
            bpp: 1,
            data: (0..w * h).map(|v| v as u8).collect(),
        }
    }

    #[test]
    fn rotations_and_mirrors_move_pixels_the_right_way() {
        // 3x2:  0 1 2
        //       3 4 5
        let r = raster(3, 2);
        // A quarter turn anticlockwise puts the right column on top.
        assert_eq!(r.rotate(1).data, vec![2, 5, 1, 4, 0, 3]);
        assert_eq!(r.rotate(2).data, vec![5, 4, 3, 2, 1, 0]);
        assert_eq!(r.rotate(3).data, vec![3, 0, 4, 1, 5, 2]);
        assert_eq!(r.rotate(1).rotate(3).data, r.data);
        assert_eq!(r.mirror(0).data, vec![2, 1, 0, 5, 4, 3]);
        assert_eq!(r.mirror(1).data, vec![3, 4, 5, 0, 1, 2]);
        assert_eq!(r.crop(1, 1, 2, 1).data, vec![4, 5]);
    }

    #[test]
    fn clean_aperture_is_centred() {
        assert_eq!(
            clap_rect(100, 80, (90, 1), (60, 1), (0, 1), (0, 1)),
            Some((5, 10, 90, 60))
        );
        assert_eq!(
            clap_rect(100, 80, (90, 1), (60, 1), (5, 1), (-10, 1)),
            Some((10, 0, 90, 60))
        );
        assert_eq!(clap_rect(100, 80, (200, 1), (60, 1), (0, 1), (0, 1)), None);
        assert_eq!(clap_rect(100, 80, (90, 0), (60, 1), (0, 1), (0, 1)), None);
    }

    #[test]
    fn xmp_orientation_is_reset() {
        let mut x =
            br#"<d tiff:Orientation="6" a="1"/><tiff:Orientation>8</tiff:Orientation>"#.to_vec();
        reset_xmp_orientation(&mut x);
        assert_eq!(
            x,
            br#"<d tiff:Orientation="1" a="1"/><tiff:Orientation>1</tiff:Orientation>"#.to_vec()
        );
    }
}
