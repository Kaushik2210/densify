//! Decoding input images to interleaved pixels plus the metadata to carry over.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageReader, metadata::Orientation};
use jxl_encoder::PixelLayout;

use crate::{ImageError, Result};

/// Decoded image: interleaved samples, 8-bit or 16-bit (native-endian), 1–4 channels
/// (gray, gray+alpha, RGB, RGBA), plus metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub sixteen_bit: bool,
    pub data: Vec<u8>,
    pub icc: Option<Vec<u8>>,
    /// Raw TIFF-structured EXIF block (no "Exif\0\0" prefix).
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    /// EXIF orientation, 1–8 (1 = as stored).
    pub orientation: u8,
}

impl Pixels {
    pub fn layout(&self) -> PixelLayout {
        match (self.channels, self.sixteen_bit) {
            (1, false) => PixelLayout::Gray8,
            (2, false) => PixelLayout::GrayAlpha8,
            (3, false) => PixelLayout::Rgb8,
            (4, false) => PixelLayout::Rgba8,
            (1, true) => PixelLayout::Gray16,
            (2, true) => PixelLayout::GrayAlpha16,
            (3, true) => PixelLayout::Rgb16,
            _ => PixelLayout::Rgba16,
        }
    }

    pub fn has_alpha(&self) -> bool {
        self.channels == 2 || self.channels == 4
    }

    /// Samples as u16 values whatever the storage depth (8-bit values unscaled).
    pub fn samples_u16(&self) -> Vec<u16> {
        if self.sixteen_bit {
            self.data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_ne_bytes(c))
                .collect()
        } else {
            self.data.iter().map(|&v| u16::from(v)).collect()
        }
    }
}

/// Decode PNG, JPEG, TIFF, BMP or WebP bytes. Format is sniffed from content.
///
/// With `allow_float == false`, 32-bit float images are rejected (no lossless path);
/// otherwise they are converted to 16-bit for lossy encoding.
pub fn decode(input: &[u8], allow_float: bool) -> Result<Pixels> {
    let reader = ImageReader::new(Cursor::new(input))
        .with_guessed_format()
        .map_err(|e| ImageError::Decode(e.to_string()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| ImageError::Decode(e.to_string()))?;
    let icc = decoder.icc_profile().ok().flatten();
    let exif = decoder.exif_metadata().ok().flatten();
    let xmp = decoder.xmp_metadata().ok().flatten();
    let orientation = exif
        .as_deref()
        .and_then(crate::exif::orientation)
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1) as u8;
    let img = DynamicImage::from_decoder(decoder).map_err(|e| ImageError::Decode(e.to_string()))?;
    let (width, height) = (img.width(), img.height());

    let (channels, sixteen_bit, data) = match img {
        DynamicImage::ImageLuma8(b) => (1, false, b.into_raw()),
        DynamicImage::ImageLumaA8(b) => (2, false, b.into_raw()),
        DynamicImage::ImageRgb8(b) => (3, false, b.into_raw()),
        DynamicImage::ImageRgba8(b) => (4, false, b.into_raw()),
        DynamicImage::ImageLuma16(b) => (1, true, ne_bytes(b.into_raw())),
        DynamicImage::ImageLumaA16(b) => (2, true, ne_bytes(b.into_raw())),
        DynamicImage::ImageRgb16(b) => (3, true, ne_bytes(b.into_raw())),
        DynamicImage::ImageRgba16(b) => (4, true, ne_bytes(b.into_raw())),
        other if allow_float => {
            let alpha = other.color().has_alpha();
            if alpha {
                (4, true, ne_bytes(other.into_rgba16().into_raw()))
            } else {
                (3, true, ne_bytes(other.into_rgb16().into_raw()))
            }
        }
        other => {
            return Err(ImageError::Unsupported(format!(
                "{:?} samples have no lossless JPEG XL path here",
                other.color()
            )));
        }
    };
    Ok(Pixels {
        width,
        height,
        channels,
        sixteen_bit,
        data,
        icc,
        exif,
        xmp,
        orientation,
    })
}

/// Rotate/flip pixels so they display correctly with no orientation tag, and set
/// the EXIF orientation to 1 to match. Used by lossy encoding, where the pixels are
/// re-encoded anyway; JPEG XL viewers ignore EXIF orientation.
pub fn apply_orientation(p: Pixels) -> Pixels {
    if p.orientation == 1 {
        return p;
    }
    let Some(orientation) = Orientation::from_exif(p.orientation) else {
        return p;
    };
    let mut img = to_dynamic(&p);
    img.apply_orientation(orientation);
    let mut exif = p.exif;
    if let Some(e) = exif.as_mut() {
        crate::exif::reset_orientation(e);
    }
    let mut out = from_dynamic(img, p.channels, p.sixteen_bit);
    out.icc = p.icc;
    out.exif = exif;
    out.xmp = p.xmp;
    out
}

fn to_dynamic(p: &Pixels) -> DynamicImage {
    use image::ImageBuffer;
    let (w, h) = (p.width, p.height);
    let s16 = || p.samples_u16();
    // Buffer sizes come from a decoded image, so construction cannot fail.
    match (p.channels, p.sixteen_bit) {
        (1, false) => ImageBuffer::from_raw(w, h, p.data.clone()).map(DynamicImage::ImageLuma8),
        (2, false) => ImageBuffer::from_raw(w, h, p.data.clone()).map(DynamicImage::ImageLumaA8),
        (3, false) => ImageBuffer::from_raw(w, h, p.data.clone()).map(DynamicImage::ImageRgb8),
        (4, false) => ImageBuffer::from_raw(w, h, p.data.clone()).map(DynamicImage::ImageRgba8),
        (1, true) => ImageBuffer::from_raw(w, h, s16()).map(DynamicImage::ImageLuma16),
        (2, true) => ImageBuffer::from_raw(w, h, s16()).map(DynamicImage::ImageLumaA16),
        (3, true) => ImageBuffer::from_raw(w, h, s16()).map(DynamicImage::ImageRgb16),
        _ => ImageBuffer::from_raw(w, h, s16()).map(DynamicImage::ImageRgba16),
    }
    .expect("pixel buffer matches its dimensions")
}

fn from_dynamic(img: DynamicImage, channels: u8, sixteen_bit: bool) -> Pixels {
    let (width, height) = (img.width(), img.height());
    let data = match (channels, sixteen_bit) {
        (1, false) => img.into_luma8().into_raw(),
        (2, false) => img.into_luma_alpha8().into_raw(),
        (3, false) => img.into_rgb8().into_raw(),
        (4, false) => img.into_rgba8().into_raw(),
        (1, true) => ne_bytes(img.into_luma16().into_raw()),
        (2, true) => ne_bytes(img.into_luma_alpha16().into_raw()),
        (3, true) => ne_bytes(img.into_rgb16().into_raw()),
        _ => ne_bytes(img.into_rgba16().into_raw()),
    };
    Pixels {
        width,
        height,
        channels,
        sixteen_bit,
        data,
        icc: None,
        exif: None,
        xmp: None,
        orientation: 1,
    }
}

fn ne_bytes(v: Vec<u16>) -> Vec<u8> {
    v.into_iter().flat_map(u16::to_ne_bytes).collect()
}
