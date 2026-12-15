//! Decoding JPEG XL output, with two independent decoders.
//!
//! Neither pure-Rust decoder handles every valid file today:
//! - jxl-oxide 0.12 rebuilds JPEGs containing a COM segment with a doubled 0xFE
//!   byte, and fails on some valid multi-group lossless files;
//! - zenjxl-decoder 0.3 with its `threads` feature rebuilds multi-group JPEGs with
//!   wrong scan data, so it is built single-threaded here.
//!
//! So outputs are checked against both, and accepted when either reproduces the
//! original exactly: a wrong bitstream does not happen to decode to the exact
//! original in an independent decoder. Every case above is a regression test.
//!
//! JPEG recompression outputs also carry the original's BLAKE3 in a small `dnsf`
//! box (ignored by other decoders), so `restore_jpeg` can tell which decoder's
//! result is the original, and refuses to guess when neither matches.

use crate::{ImageError, Result};

/// Decoded JPEG XL pixels: interleaved, with the file's own channel layout
/// (gray, gray+alpha, RGB or RGBA).
pub struct Decoded<T> {
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub samples: Vec<T>,
}

fn err(e: impl std::fmt::Display) -> ImageError {
    ImageError::DecodeOutput(e.to_string())
}

/// zenjxl-decoder. Upstream 0.3.10 reads the system clock while decoding, which
/// panics in the browser; the workspace patches it (vendor/README.md).
mod zen {
    use super::{Decoded, err};
    use crate::{ImageError, Result};
    use zenjxl_decoder::api::{
        Endianness, ExtraChannel, JxlColorType, JxlDataFormat, JxlDecoder, JxlDecoderOptions,
        JxlOutputBuffer, JxlPixelFormat, OwnedRawImage, ProcessingResult, Rect, states,
    };

    fn truncated() -> ImageError {
        ImageError::DecodeOutput("file is truncated".into())
    }

    /// Decode the first frame into raw native-endian samples of `format`.
    fn decode_raw(jxl: &[u8], format: JxlDataFormat) -> Result<Decoded<u8>> {
        let mut input: &[u8] = jxl;
        let decoder = JxlDecoder::<states::Initialized>::new(JxlDecoderOptions::default());
        let mut decoder = match decoder.process(&mut input).map_err(err)? {
            ProcessingResult::Complete { result } => result,
            ProcessingResult::NeedsMoreInput { .. } => return Err(truncated()),
        };
        let info = decoder.basic_info().clone();
        let (width, height) = info.size;
        let main_alpha = info
            .extra_channels
            .iter()
            .position(|ec| ec.ec_type == ExtraChannel::Alpha);
        let gray = decoder.current_pixel_format().color_type.is_grayscale();
        let color_type = match (gray, main_alpha.is_some()) {
            (true, false) => JxlColorType::Grayscale,
            (true, true) => JxlColorType::GrayscaleAlpha,
            (false, false) => JxlColorType::Rgb,
            (false, true) => JxlColorType::Rgba,
        };
        let channels = color_type.samples_per_pixel();
        let extra_format = JxlDataFormat::U8 { bit_depth: 8 };
        decoder.set_pixel_format(JxlPixelFormat {
            color_type,
            color_data_format: Some(format),
            extra_channel_format: (0..info.extra_channels.len())
                .map(|i| (Some(i) != main_alpha).then_some(extra_format))
                .collect(),
        });
        let extra_count = info.extra_channels.len() - usize::from(main_alpha.is_some());

        let decoder = match decoder.process(&mut input).map_err(err)? {
            ProcessingResult::Complete { result } => result,
            ProcessingResult::NeedsMoreInput { .. } => return Err(truncated()),
        };
        let row_bytes = width * channels * format.bytes_per_sample();
        let mut output = OwnedRawImage::new_uninit((row_bytes, height)).map_err(err)?;
        let mut extras: Vec<OwnedRawImage> = (0..extra_count)
            .map(|_| OwnedRawImage::new_uninit((width, height)))
            .collect::<std::result::Result<_, _>>()
            .map_err(err)?;
        let mut bufs: Vec<JxlOutputBuffer<'_>> = std::iter::once(&mut output)
            .chain(extras.iter_mut())
            .map(|img| {
                let rect = Rect {
                    size: img.byte_size(),
                    origin: (0, 0),
                };
                JxlOutputBuffer::from_image_rect_mut(img.get_rect_mut(rect))
            })
            .collect();
        match decoder.process(&mut input, &mut bufs).map_err(err)? {
            ProcessingResult::Complete { .. } => {}
            ProcessingResult::NeedsMoreInput { .. } => return Err(truncated()),
        }
        drop(bufs);
        let mut samples = Vec::with_capacity(row_bytes * height);
        for y in 0..height {
            samples.extend_from_slice(output.row(y));
        }
        Ok(Decoded {
            width: width as u32,
            height: height as u32,
            channels: channels as u32,
            samples,
        })
    }

    pub fn u8(jxl: &[u8]) -> Result<Decoded<u8>> {
        decode_raw(jxl, JxlDataFormat::U8 { bit_depth: 8 })
    }

    pub fn u16(jxl: &[u8]) -> Result<Decoded<u16>> {
        let d = decode_raw(
            jxl,
            JxlDataFormat::U16 {
                endianness: Endianness::native(),
                bit_depth: 16,
            },
        )?;
        Ok(Decoded {
            width: d.width,
            height: d.height,
            channels: d.channels,
            samples: d
                .samples
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_ne_bytes(c))
                .collect(),
        })
    }

    pub fn f32(jxl: &[u8]) -> Result<Decoded<f32>> {
        let d = decode_raw(
            jxl,
            JxlDataFormat::F32 {
                endianness: Endianness::native(),
            },
        )?;
        Ok(Decoded {
            width: d.width,
            height: d.height,
            channels: d.channels,
            samples: d
                .samples
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&c| f32::from_ne_bytes(c))
                .collect(),
        })
    }

    /// `Ok(None)` when the file holds no JPEG reconstruction data.
    pub fn reconstruct(jxl: &[u8]) -> Result<Option<Vec<u8>>> {
        zenjxl_decoder::reconstruct_jpeg(jxl).map_err(err)
    }
}

fn oxide_render<T: jxl_oxide::FrameBufferSample + Default + Clone>(
    jxl: &[u8],
) -> Result<Decoded<T>> {
    let image = jxl_oxide::JxlImage::builder().read(jxl).map_err(err)?;
    let render = image.render_frame(0).map_err(err)?;
    let mut stream = render.stream();
    let (width, height, channels) = (stream.width(), stream.height(), stream.channels());
    let mut samples = vec![T::default(); width as usize * height as usize * channels as usize];
    stream.write_to_buffer(&mut samples);
    Ok(Decoded {
        width,
        height,
        channels,
        samples,
    })
}

/// Every successful decode of `jxl`, one per decoder, for verification.
fn all<T>(
    jxl: &[u8],
    zen: fn(&[u8]) -> Result<Decoded<T>>,
    oxide: fn(&[u8]) -> Result<Decoded<T>>,
) -> Result<Vec<Decoded<T>>> {
    let (a, b) = (zen(jxl), oxide(jxl));
    let first_err = match (&a, &b) {
        (Err(e), Err(_)) => Some(e.to_string()),
        _ => None,
    };
    let ok: Vec<_> = [a, b].into_iter().filter_map(|r| r.ok()).collect();
    match first_err {
        Some(e) => Err(ImageError::DecodeOutput(e)),
        None => Ok(ok),
    }
}

pub fn decode_all_u8(jxl: &[u8]) -> Result<Vec<Decoded<u8>>> {
    all(jxl, zen::u8, oxide_render::<u8>)
}

pub fn decode_all_u16(jxl: &[u8]) -> Result<Vec<Decoded<u16>>> {
    all(jxl, zen::u16, oxide_render::<u16>)
}

/// First decoder that succeeds; for scoring and previews, not for exactness checks.
pub fn decode_u8(jxl: &[u8]) -> Result<Decoded<u8>> {
    zen::u8(jxl).or_else(|_| oxide_render(jxl))
}

pub fn decode_f32(jxl: &[u8]) -> Result<Decoded<f32>> {
    zen::f32(jxl).or_else(|_| oxide_render(jxl))
}

/// Decode to f32 samples in a given colour space.
///
/// jxl-oxide converts XYB to the requested space itself, but clips colours
/// outside sRGB on the way to Display P3, so for P3 this asks for unclipped
/// linear sRGB and does the last step here.
pub fn decode_f32_in(jxl: &[u8], space: crate::icc::Space) -> Result<Decoded<f32>> {
    use jxl_oxide::{EnumColourEncoding, RenderingIntent};
    let mut image = jxl_oxide::JxlImage::builder().read(jxl).map_err(err)?;
    image.request_color_encoding(match space {
        crate::icc::Space::Srgb => EnumColourEncoding::srgb(RenderingIntent::Relative),
        crate::icc::Space::DisplayP3 => EnumColourEncoding::srgb_linear(RenderingIntent::Relative),
    });
    let render = image.render_frame(0).map_err(err)?;
    let mut stream = render.stream();
    let (width, height, channels) = (stream.width(), stream.height(), stream.channels());
    let mut samples = vec![0f32; width as usize * height as usize * channels as usize];
    stream.write_to_buffer(&mut samples);
    if space == crate::icc::Space::DisplayP3 && channels >= 3 {
        linear_srgb_to_display_p3(&mut samples, channels as usize);
    }
    Ok(Decoded {
        width,
        height,
        channels,
        samples,
    })
}

/// Linear sRGB (any range) to gamma-encoded Display P3, in place.
fn linear_srgb_to_display_p3(samples: &mut [f32], channels: usize) {
    const M: [[f32; 3]; 3] = [
        [0.822_462_1, 0.177_538, 0.0],
        [0.033_194_2, 0.966_805_8, 0.0],
        [0.017_082_7, 0.072_397_4, 0.910_519_9],
    ];
    let encode = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    for px in samples.chunks_exact_mut(channels) {
        let (r, g, b) = (px[0], px[1], px[2]);
        for (out, row) in px.iter_mut().zip(M) {
            *out = encode(row[0] * r + row[1] * g + row[2] * b);
        }
    }
}

/// Decode to 8-bit RGBA for previews (browsers can't show .jxl natively).
pub fn decode_jxl_rgba8(jxl: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let d = decode_u8(jxl)?;
    let mut out = Vec::with_capacity((d.width * d.height * 4) as usize);
    for p in d.samples.chunks_exact(d.channels as usize) {
        match *p {
            [g] => out.extend_from_slice(&[g, g, g, 255]),
            [g, a] => out.extend_from_slice(&[g, g, g, a]),
            [r, g, b] => out.extend_from_slice(&[r, g, b, 255]),
            [r, g, b, a] => out.extend_from_slice(&[r, g, b, a]),
            _ => unreachable!("1-4 channels"),
        }
    }
    Ok((d.width, d.height, out))
}

/// Box type carrying the original JPEG's BLAKE3 (hex) in recompressed outputs.
const HASH_BOX: &[u8; 4] = b"dnsf";

/// Append a `dnsf` box holding `hash_hex` to a JPEG XL container.
pub fn with_hash_box(mut container: Vec<u8>, hash_hex: &str) -> Vec<u8> {
    let payload = format!("blake3:{hash_hex}");
    container.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    container.extend_from_slice(HASH_BOX);
    container.extend_from_slice(payload.as_bytes());
    container
}

/// The boxes of a JPEG XL container (type and body); empty for a bare codestream.
pub fn jxl_boxes(jxl: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    if !jxl.starts_with(b"\0\0\0\x0cJXL ") {
        return out;
    }
    let mut pos = 0usize;
    while let Some(head) = jxl.get(pos..pos + 8) {
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let span = match size {
            0 => Some((pos + 8, jxl.len())),
            1 => jxl
                .get(pos + 8..pos + 16)
                .and_then(|b| usize::try_from(u64::from_be_bytes(b.try_into().ok()?)).ok())
                .and_then(|large| Some((pos + 16, pos.checked_add(large)?))),
            n if n >= 8 => pos.checked_add(n).map(|end| (pos + 8, end)),
            _ => None,
        };
        let Some((body, end)) = span.filter(|&(b, e)| b <= e && e <= jxl.len()) else {
            break;
        };
        out.push(([head[4], head[5], head[6], head[7]], &jxl[body..end]));
        pos = end;
    }
    out
}

/// The BLAKE3 recorded by [`with_hash_box`], if any.
pub fn read_hash_box(jxl: &[u8]) -> Option<String> {
    let (_, body) = jxl_boxes(jxl).into_iter().find(|(t, _)| t == HASH_BOX)?;
    std::str::from_utf8(body)
        .ok()?
        .strip_prefix("blake3:")
        .map(str::to_string)
}

/// A JPEG rebuilt from a recompressed JPEG XL file.
#[derive(Debug, Clone)]
pub struct RestoredJpeg {
    pub bytes: Vec<u8>,
    /// `true` when the bytes match the BLAKE3 densify recorded at compression time;
    /// `false` for files from other tools, where both decoders merely agreed.
    pub hash_verified: bool,
}

/// Rebuild the original JPEG from a JXL made by lossless JPEG recompression.
///
/// Both decoders are run. With a recorded hash, the result matching it is returned
/// and a mismatch is an error; without one (a file from another tool), the result
/// is returned only if the decoders agree.
pub fn restore_jpeg(jxl: &[u8]) -> Result<RestoredJpeg> {
    let zen = zen::reconstruct(jxl);
    let oxide = oxide_reconstruct(jxl);
    let no_jpeg_data = match &zen {
        Ok(found) => found.is_none(),
        Err(_) => matches!(oxide, Ok(None)),
    };
    if no_jpeg_data {
        return Err(ImageError::Unsupported(
            "this JPEG XL file was not made from a JPEG, so there is no original JPEG to restore"
                .into(),
        ));
    }
    let candidates: Vec<Vec<u8>> = [zen.ok().flatten(), oxide.ok().flatten()]
        .into_iter()
        .flatten()
        .collect();
    if candidates.is_empty() {
        return Err(ImageError::DecodeOutput(
            "no decoder could rebuild the JPEG".into(),
        ));
    }
    match read_hash_box(jxl) {
        Some(hash) => candidates
            .into_iter()
            .find(|c| densify_core::verify::hash_bytes(c) == hash)
            .map(|bytes| RestoredJpeg {
                bytes,
                hash_verified: true,
            })
            .ok_or_else(|| {
                ImageError::Verification(
                    "no decoder rebuilt a JPEG matching the recorded BLAKE3".into(),
                )
            }),
        None if candidates.windows(2).all(|w| w[0] == w[1]) => Ok(RestoredJpeg {
            bytes: candidates.into_iter().next().expect("non-empty"),
            hash_verified: false,
        }),
        None => Err(ImageError::Verification(
            "decoders rebuilt different JPEGs and the file records no hash to choose between them"
                .into(),
        )),
    }
}

/// `Ok(None)` when the file holds no JPEG reconstruction data.
fn oxide_reconstruct(jxl: &[u8]) -> Result<Option<Vec<u8>>> {
    use jxl_oxide::JpegReconstructionStatus as Status;
    let image = jxl_oxide::JxlImage::builder().read(jxl).map_err(err)?;
    match image.jpeg_reconstruction_status() {
        Status::Available => {}
        Status::Unavailable => return Ok(None),
        _ => return Err(err("unusable JPEG reconstruction data")),
    }
    let mut out = Vec::new();
    image.reconstruct_jpeg(&mut out).map_err(err)?;
    Ok(Some(out))
}
