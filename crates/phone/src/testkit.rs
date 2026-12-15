//! Synthetic phone media for tests: HEIC photos (encoded with ffmpeg's
//! libx265), Live Photo pairs and Motion Photos. Not part of densify's
//! behaviour; enabled by the `testkit` feature.

use std::time::Duration;

use densify_video::Tools;

use crate::bmff::{make, make_full};
use crate::ffmpeg::pipe;
use crate::hevc;

/// What to put in a synthetic HEIC.
#[derive(Debug, Clone)]
pub struct HeicSpec {
    pub width: u32,
    pub height: u32,
    /// Tile size; `None` stores one HEVC image.
    pub tile: Option<(u32, u32)>,
    pub ten_bit: bool,
    /// nclx (primaries, transfer, matrix, full range). The HEVC stream itself
    /// is always BT.709 full range.
    pub nclx: Option<(u16, u16, u16, bool)>,
    pub icc: Option<Vec<u8>>,
    /// Quarter turns anticlockwise.
    pub irot: u8,
    pub imir: Option<u8>,
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    /// Auxiliary images to attach, by type URN.
    pub aux: Vec<String>,
    pub thumbnail: bool,
}

impl Default for HeicSpec {
    fn default() -> Self {
        Self {
            width: 160,
            height: 120,
            tile: Some((64, 64)),
            ten_bit: false,
            nclx: Some((1, 13, 1, true)),
            icc: None,
            irot: 0,
            imir: None,
            exif: None,
            xmp: None,
            aux: Vec::new(),
            thumbnail: false,
        }
    }
}

/// A photo-like test image: gradients, edges and some noise. RGB, 8 bits.
pub fn photo(width: u32, height: u32) -> Vec<u8> {
    let mut seed = 0x9e37_79b9_u32;
    let mut out = Vec::with_capacity(width as usize * height as usize * 3);
    for y in 0..height {
        for x in 0..width {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let n = (seed % 9) as i32 - 4;
            let band = if (x / 23 + y / 17) % 2 == 0 { 30 } else { 0 };
            let c = |v: u32| (v as i32 + n + band).clamp(0, 255) as u8;
            out.extend([
                c(x * 200 / width.max(1) + 20),
                c(y * 180 / height.max(1) + 30),
                c(140),
            ]);
        }
    }
    out
}

/// Encode `frames` (each `w`x`h` RGB) as one HEVC stream of intra pictures;
/// returns the parameter sets and each picture's slice NAL units.
fn encode_frames(
    tools: &Tools,
    frames: &[Vec<u8>],
    w: u32,
    h: u32,
    ten_bit: bool,
) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let size = format!("{w}x{h}");
    let format = if ten_bit { "yuv420p10le" } else { "yuv420p" };
    let filter = format!("scale=out_color_matrix=bt709:out_range=full,format={format}");
    let out = pipe(
        &tools.ffmpeg,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            &size,
            "-r",
            "1",
            "-i",
            "pipe:0",
            "-vf",
            &filter,
            "-c:v",
            "libx265",
            "-preset",
            "medium",
            "-crf",
            "8",
            "-x265-params",
            "keyint=1:min-keyint=1:open-gop=0:scenecut=0:info=0:log-level=error:slices=1",
            "-color_range",
            "pc",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "iec61966-2-1",
            "-f",
            "hevc",
            "pipe:1",
        ],
        frames.concat(),
        Duration::from_secs(300),
        64 << 20,
    )
    .expect("ffmpeg with libx265 encodes the test image");
    let mut params: Vec<Vec<u8>> = Vec::new();
    let mut pictures = Vec::new();
    for nal in hevc::split_annex_b(&out) {
        match hevc::nal_type(nal) {
            32..=34 => {
                if !params
                    .iter()
                    .any(|p| hevc::nal_type(p) == hevc::nal_type(nal))
                {
                    params.push(nal.to_vec());
                }
            }
            0..=31 => pictures.push(nal.to_vec()),
            _ => {}
        }
    }
    assert_eq!(pictures.len(), frames.len(), "one slice per picture");
    (params, pictures)
}

struct ItemSpec {
    id: u16,
    kind: [u8; 4],
    hidden: bool,
    content_type: Option<&'static str>,
    /// (index into ipco from 1, essential)
    props: Vec<(u8, bool)>,
    data: Vec<u8>,
    in_idat: bool,
}

/// A HEIC file holding `rgb` (8-bit RGB, `spec.width` x `spec.height`).
pub fn heic(tools: &Tools, rgb: &[u8], spec: &HeicSpec) -> Vec<u8> {
    let (w, h) = (spec.width, spec.height);
    assert_eq!(rgb.len(), w as usize * h as usize * 3);
    let (tw, th) = spec.tile.unwrap_or((w, h));
    let (cols, rows) = (w.div_ceil(tw), h.div_ceil(th));
    // Cut tiles, repeating edge pixels into the padding.
    let frames: Vec<Vec<u8>> = (0..rows * cols)
        .map(|i| {
            let (ox, oy) = ((i % cols) * tw, (i / cols) * th);
            let mut f = Vec::with_capacity(tw as usize * th as usize * 3);
            for y in 0..th {
                for x in 0..tw {
                    let (sx, sy) = ((ox + x).min(w - 1), (oy + y).min(h - 1));
                    let s = (sy as usize * w as usize + sx as usize) * 3;
                    f.extend_from_slice(&rgb[s..s + 3]);
                }
            }
            f
        })
        .collect();
    let (params, pictures) = encode_frames(tools, &frames, tw, th, spec.ten_bit);
    let ps: Vec<&[u8]> = params.iter().map(Vec::as_slice).collect();
    let hvcc = hevc::build_config(&ps, 1, if spec.ten_bit { 10 } else { 8 }).expect("hvcC");

    // Properties.
    let mut ipco: Vec<Vec<u8>> = Vec::new();
    let mut add = |b: Vec<u8>| {
        ipco.push(b);
        ipco.len() as u8
    };
    let p_hvcc = add(make(b"hvcC", &hvcc));
    let ispe = |pw: u32, ph: u32| {
        let mut b = pw.to_be_bytes().to_vec();
        b.extend(ph.to_be_bytes());
        make_full(b"ispe", 0, 0, &b)
    };
    let p_tile = add(ispe(tw, th));
    let p_full = add(ispe(w, h));
    let mut image_props = vec![(p_full, false)];
    if let Some((p, t, m, full)) = spec.nclx {
        let mut b = b"nclx".to_vec();
        for v in [p, t, m] {
            b.extend(v.to_be_bytes());
        }
        b.push(if full { 0x80 } else { 0 });
        image_props.push((add(make(b"colr", &b)), false));
    }
    if let Some(icc) = &spec.icc {
        let mut b = b"prof".to_vec();
        b.extend_from_slice(icc);
        image_props.push((add(make(b"colr", &b)), false));
    }
    let depth = if spec.ten_bit { 10 } else { 8 };
    let p_pixi = add(make_full(b"pixi", 0, 0, &[3, depth, depth, depth]));
    image_props.push((p_pixi, false));
    if spec.irot != 0 {
        image_props.push((add(make(b"irot", &[spec.irot & 3])), true));
    }
    if let Some(axis) = spec.imir {
        image_props.push((add(make(b"imir", &[axis & 1])), true));
    }

    let mut items = Vec::new();
    let mut refs: Vec<([u8; 4], u16, Vec<u16>)> = Vec::new();
    let tiled = spec.tile.is_some();
    let sample = |n: usize| hevc::length_prefixed(&[pictures[n].as_slice()]);
    if tiled {
        let mut grid = vec![0, 0, (rows - 1) as u8, (cols - 1) as u8];
        grid.extend((w as u16).to_be_bytes());
        grid.extend((h as u16).to_be_bytes());
        items.push(ItemSpec {
            id: 1,
            kind: *b"grid",
            hidden: false,
            content_type: None,
            props: image_props.clone(),
            data: grid,
            in_idat: true,
        });
        let tiles: Vec<u16> = (0..pictures.len() as u16).map(|i| 100 + i).collect();
        for (n, &id) in tiles.iter().enumerate() {
            items.push(ItemSpec {
                id,
                kind: *b"hvc1",
                hidden: true,
                content_type: None,
                props: vec![(p_hvcc, true), (p_tile, false)],
                data: sample(n),
                in_idat: false,
            });
        }
        refs.push((*b"dimg", 1, tiles));
    } else {
        let mut props = vec![(p_hvcc, true)];
        props.extend(image_props.clone());
        items.push(ItemSpec {
            id: 1,
            kind: *b"hvc1",
            hidden: false,
            content_type: None,
            props,
            data: sample(0),
            in_idat: false,
        });
    }
    if spec.thumbnail {
        items.push(ItemSpec {
            id: 2,
            kind: *b"hvc1",
            hidden: false,
            content_type: None,
            props: vec![(p_hvcc, true), (p_tile, false)],
            data: sample(0),
            in_idat: false,
        });
        refs.push((*b"thmb", 2, vec![1]));
    }
    for (n, urn) in spec.aux.iter().enumerate() {
        let mut b = urn.as_bytes().to_vec();
        b.push(0);
        let p = add(make_full(b"auxC", 0, 0, &b));
        let id = 10 + n as u16;
        items.push(ItemSpec {
            id,
            kind: *b"hvc1",
            hidden: true,
            content_type: None,
            props: vec![(p_hvcc, true), (p_tile, false), (p, true)],
            data: sample(0),
            in_idat: false,
        });
        refs.push((*b"auxl", id, vec![1]));
    }
    if let Some(exif) = &spec.exif {
        let mut data = 0u32.to_be_bytes().to_vec();
        data.extend_from_slice(exif);
        items.push(ItemSpec {
            id: 20,
            kind: *b"Exif",
            hidden: true,
            content_type: None,
            props: Vec::new(),
            data,
            in_idat: false,
        });
        refs.push((*b"cdsc", 20, vec![1]));
    }
    if let Some(xmp) = &spec.xmp {
        items.push(ItemSpec {
            id: 21,
            kind: *b"mime",
            hidden: true,
            content_type: Some("application/rdf+xml"),
            props: Vec::new(),
            data: xmp.clone(),
            in_idat: false,
        });
        refs.push((*b"cdsc", 21, vec![1]));
    }
    build(&items, &refs, &ipco)
}

fn build(items: &[ItemSpec], refs: &[([u8; 4], u16, Vec<u16>)], ipco: &[Vec<u8>]) -> Vec<u8> {
    let mut ftyp = b"heic".to_vec();
    ftyp.extend(0u32.to_be_bytes());
    ftyp.extend(b"mif1heic");
    let ftyp = make(b"ftyp", &ftyp);

    let meta = |offsets: &[u32]| -> Vec<u8> {
        let mut hdlr = vec![0; 4];
        hdlr.extend(b"pict");
        hdlr.extend([0; 13]);
        let mut body = make_full(b"hdlr", 0, 0, &hdlr);
        body.extend(make_full(b"pitm", 0, 0, &1u16.to_be_bytes()));

        let mut iinf = (items.len() as u16).to_be_bytes().to_vec();
        for it in items {
            let mut e = it.id.to_be_bytes().to_vec();
            e.extend([0, 0]);
            e.extend(it.kind);
            e.push(0);
            if let Some(ct) = it.content_type {
                e.extend(ct.as_bytes());
                e.push(0);
            }
            iinf.extend(make_full(b"infe", 2, u32::from(it.hidden), &e));
        }
        body.extend(make_full(b"iinf", 0, 0, &iinf));

        let mut iref = Vec::new();
        for (kind, from, to) in refs {
            let mut r = from.to_be_bytes().to_vec();
            r.extend((to.len() as u16).to_be_bytes());
            for t in to {
                r.extend(t.to_be_bytes());
            }
            iref.extend(make(kind, &r));
        }
        body.extend(make_full(b"iref", 0, 0, &iref));

        let mut ipma = (items.iter().filter(|i| !i.props.is_empty()).count() as u32)
            .to_be_bytes()
            .to_vec();
        for it in items.iter().filter(|i| !i.props.is_empty()) {
            ipma.extend(it.id.to_be_bytes());
            ipma.push(it.props.len() as u8);
            for &(p, essential) in &it.props {
                ipma.push(p | if essential { 0x80 } else { 0 });
            }
        }
        let mut iprp = make(b"ipco", &ipco.concat());
        iprp.extend(make_full(b"ipma", 0, 0, &ipma));
        body.extend(make(b"iprp", &iprp));

        let idat: Vec<u8> = items
            .iter()
            .filter(|i| i.in_idat)
            .flat_map(|i| i.data.clone())
            .collect();
        if !idat.is_empty() {
            body.extend(make(b"idat", &idat));
        }

        // iloc version 1: 4-byte offsets and lengths, no base offset.
        let mut iloc = vec![0x44, 0x00];
        iloc.extend((items.len() as u16).to_be_bytes());
        let mut idat_pos = 0u32;
        for (n, it) in items.iter().enumerate() {
            iloc.extend(it.id.to_be_bytes());
            iloc.extend(u16::from(it.in_idat).to_be_bytes());
            iloc.extend([0, 0, 0, 1]);
            let offset = if it.in_idat {
                let o = idat_pos;
                idat_pos += it.data.len() as u32;
                o
            } else {
                offsets[n]
            };
            iloc.extend(offset.to_be_bytes());
            iloc.extend((it.data.len() as u32).to_be_bytes());
        }
        body.extend(make_full(b"iloc", 1, 0, &iloc));
        make_full(b"meta", 0, 0, &body)
    };

    // Lay out mdat once with placeholder offsets to learn meta's size.
    let size = meta(&vec![0; items.len()]).len();
    let mdat_start = (ftyp.len() + size + 8) as u32;
    let mut mdat = Vec::new();
    let mut offsets = Vec::new();
    for it in items {
        offsets.push(mdat_start + mdat.len() as u32);
        if !it.in_idat {
            mdat.extend_from_slice(&it.data);
        }
    }
    let mut out = ftyp;
    out.extend(meta(&offsets));
    out.extend(make(b"mdat", &mdat));
    out
}

/// Run ffmpeg to write `name` in `dir` (for clips that need a seekable
/// output, like MP4 and MOV).
pub fn make_clip(
    tools: &Tools,
    dir: &std::path::Path,
    name: &str,
    args: &[&str],
) -> std::path::PathBuf {
    let path = dir.join(name);
    let status = std::process::Command::new(&tools.ffmpeg)
        .args(["-v", "error", "-nostdin", "-y"])
        .args(args)
        .arg(&path)
        .status()
        .expect("ffmpeg runs");
    assert!(status.success(), "could not make {name}");
    path
}

/// A short, generously encoded phone-style H.264 clip with sound, as MP4 bytes.
pub fn phone_clip(tools: &Tools, dir: &std::path::Path, seconds: u32) -> Vec<u8> {
    let src = format!("testsrc2=s=320x240:r=30:d={seconds}");
    let tone = format!("sine=frequency=440:d={seconds}");
    let path = make_clip(
        tools,
        dir,
        "phone-clip.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            &src,
            "-f",
            "lavfi",
            "-i",
            &tone,
            "-c:v",
            "libx264",
            "-crf",
            "10",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-movflags",
            "+faststart",
            "-metadata",
            "creation_time=2024-05-01T10:20:30Z",
        ],
    );
    let bytes = std::fs::read(&path).expect("clip written");
    let _ = std::fs::remove_file(path);
    bytes
}

/// The JPEG part of a Motion Photo: a camera-like JPEG with EXIF (and GPS
/// when `gps`) and the given XMP.
pub fn motion_still(xmp: Option<&str>, gps: bool) -> Vec<u8> {
    let exif = densify_image::exif::build::camera_exif(1, None, gps, false);
    let rgb = photo(96, 72);
    densify_image::jpeg::build::jpeg(&rgb, 96, 72, Some(&exif), xmp.map(str::as_bytes))
}

/// A Google Motion Photo (Container directory and MicroVideo fields).
pub fn google_motion_photo(video: &[u8], gps: bool) -> Vec<u8> {
    let xmp = crate::motion::build::container_xmp(video.len(), Some(video.len()));
    let mut file = motion_still(Some(&xmp), gps);
    file.extend_from_slice(video);
    file
}

/// A Samsung Motion Photo (SEF trailer, no XMP).
pub fn samsung_motion_photo(video: &[u8], gps: bool) -> Vec<u8> {
    let (block, dir) = crate::motion::build::samsung(video);
    let mut file = motion_still(None, gps);
    file.extend(block);
    file.extend(dir);
    file
}

/// A Live Photo still: a JPEG whose Apple MakerNote carries `id`.
pub fn live_still_jpeg(id: Option<&str>, gps: bool) -> Vec<u8> {
    let exif = densify_image::exif::build::camera_exif(1, id, gps, false);
    densify_image::jpeg::build::jpeg(&photo(160, 120), 160, 120, Some(&exif), None)
}

/// A Live Photo still as HEIC.
pub fn live_still_heic(tools: &Tools, id: Option<&str>, gps: bool) -> Vec<u8> {
    let spec = HeicSpec {
        exif: Some(densify_image::exif::build::camera_exif(1, id, gps, false)),
        ..HeicSpec::default()
    };
    heic(tools, &photo(spec.width, spec.height), &spec)
}

/// A Live Photo video as an iPhone writes it: a MOV with Apple `mdta`
/// metadata in `moov/meta` (content identifier and, when `location`, a
/// location) and a still-image-time metadata track. Written to `dir/name`.
pub fn live_mov(
    tools: &Tools,
    dir: &std::path::Path,
    name: &str,
    id: Option<&str>,
    location: bool,
) -> std::path::PathBuf {
    use crate::quicktime::{CONTENT_ID, STILL_IMAGE_TIME, build};
    let plain = make_clip(
        tools,
        dir,
        &format!("{name}.plain.mov"),
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:d=2",
            "-c:v",
            "libx264",
            "-crf",
            "10",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-metadata",
            "creation_time=2024-05-01T10:20:30Z",
        ],
    );
    let file = std::fs::read(&plain).expect("clip written");
    let _ = std::fs::remove_file(&plain);
    let top = crate::bmff::top_level(&file).expect("ffmpeg's MOV parses");
    let moov = crate::bmff::find(&top, b"moov").expect("moov");
    assert!(
        top.iter()
            .any(|b| &b.kind == b"mdat" && b.start < moov.start),
        "moov comes last"
    );
    let mut items = vec![
        ("com.apple.quicktime.make", "Apple"),
        ("com.apple.quicktime.model", "iPhone 15"),
    ];
    if let Some(id) = id {
        items.push((CONTENT_ID, id));
    }
    if location {
        items.push((
            "com.apple.quicktime.location.ISO6709",
            "+37.3349-122.0090+030.000/",
        ));
    }
    // The still-image-time sample (int8 -1) in its own mdat before moov.
    let sample = build::mebx_sample(&[0xFF]);
    let mut out = file[..moov.start].to_vec();
    let at = (out.len() + 8) as u32;
    out.extend(make(b"mdat", &sample));
    let next_id = crate::quicktime::tracks(&file)
        .expect("tracks")
        .iter()
        .map(|t| t.id)
        .max()
        .unwrap_or(0)
        + 1;
    let mut body = file[moov.body..moov.end].to_vec();
    body.extend(build::mebx_trak(
        next_id,
        STILL_IMAGE_TIME,
        65,
        sample.len(),
        at,
        1,
        600,
    ));
    body.extend(build::apple_meta(&items));
    out.extend(make(b"moov", &body));
    out.extend_from_slice(&file[moov.end..]);
    let path = dir.join(name);
    std::fs::write(&path, out).expect("MOV written");
    path
}

/// `file` (an MP4 whose moov comes after its media, as ffmpeg writes it by
/// default) with a Dolby Vision configuration record in its video sample
/// entry: what a phone's Dolby Vision recording declares.
pub fn with_dovi_config(file: &[u8], profile: u8, compat: u8) -> Vec<u8> {
    use crate::bmff::{children, find, path, top_level};
    let top = top_level(file).expect("parses");
    let moov = find(&top, b"moov").expect("moov");
    assert!(
        top.iter()
            .any(|b| &b.kind == b"mdat" && b.end <= moov.start),
        "moov must come last"
    );
    let trak = children(file, moov.body_range())
        .unwrap()
        .into_iter()
        .find(|t| {
            &t.kind == b"trak"
                && path(file, t.body_range(), &[b"mdia", b"hdlr"])
                    .ok()
                    .flatten()
                    .is_some_and(|h| &file[h.body + 8..h.body + 12] == b"vide")
        })
        .expect("a video track");
    let mdia = path(file, trak.body_range(), &[b"mdia"]).unwrap().unwrap();
    let minf = path(file, mdia.body_range(), &[b"minf"]).unwrap().unwrap();
    let stbl = path(file, minf.body_range(), &[b"stbl"]).unwrap().unwrap();
    let stsd = path(file, stbl.body_range(), &[b"stsd"]).unwrap().unwrap();
    let entry = children(file, stsd.body + 8..stsd.end).unwrap()[0];
    let mut record = vec![1, 0];
    let bits = (u16::from(profile) << 9) | (6 << 3) | (1 << 2) | 1; // level 6, RPU and base layer present
    record.extend(bits.to_be_bytes());
    record.extend((u32::from(compat) << 28).to_be_bytes());
    record.extend([0; 16]);
    let insert = make(if profile > 7 { b"dvvC" } else { b"dvcC" }, &record);
    let mut out = file.to_vec();
    for b in [moov, trak, mdia, minf, stbl, stsd, entry] {
        assert!(!b.large());
        let size =
            u32::from_be_bytes(out[b.start..b.start + 4].try_into().unwrap()) + insert.len() as u32;
        out[b.start..b.start + 4].copy_from_slice(&size.to_be_bytes());
    }
    out.splice(entry.end..entry.end, insert);
    out
}
