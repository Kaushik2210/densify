//! Just enough ICC parsing to tell which colour space a profile describes.

/// RGB colour spaces the lossy encoder can take as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    Srgb,
    /// Apple's Display P3: P3 primaries, D65 white, the sRGB tone curve. What
    /// iPhones (and many Android phones) tag their photos with.
    DisplayP3,
}

/// Identify a profile, or `None` when it is something else (or unreadable).
/// sRGB is recognised by its description, as profiles from many tools differ
/// slightly; Display P3 by its colorants and tone curve, so that a profile
/// merely named "P3" (DCI-P3 has another white point and gamma) can't pass.
pub fn identify(icc: &[u8]) -> Option<Space> {
    if is_srgb(icc) {
        return Some(Space::Srgb);
    }
    // D50-adapted colorants of Display P3, as in Apple's profile.
    const P3: [[f64; 3]; 3] = [
        [0.5151, 0.2412, -0.0011],
        [0.2920, 0.6922, 0.0419],
        [0.1571, 0.0666, 0.7841],
    ];
    let colorants_match = [b"rXYZ", b"gXYZ", b"bXYZ"]
        .iter()
        .zip(P3)
        .all(|(tag, want)| {
            xyz(icc, tag)
                .is_some_and(|got| got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.003))
        });
    let srgb_curves = [b"rTRC", b"gTRC", b"bTRC"]
        .iter()
        .all(|tag| tag_data(icc, tag).is_some_and(is_srgb_curve));
    (colorants_match && srgb_curves).then_some(Space::DisplayP3)
}

/// Whether an ICC profile describes sRGB, judged by its `desc` tag. Conservative:
/// unreadable profiles count as "not sRGB".
pub fn is_srgb(icc: &[u8]) -> bool {
    description(icc).is_some_and(|d| {
        let d = d.to_ascii_lowercase();
        d.contains("srgb") || d.contains("iec61966-2.1") || d.contains("iec 61966-2-1")
    })
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn s15f16(b: &[u8], at: usize) -> Option<f64> {
    Some(f64::from(be32(b, at)? as i32) / 65536.0)
}

/// A tag's data, found through the tag table.
fn tag_data<'a>(icc: &'a [u8], sig: &[u8; 4]) -> Option<&'a [u8]> {
    let count = be32(icc, 128)? as usize;
    (0..count.min(256)).find_map(|i| {
        let entry = 132 + i * 12;
        if icc.get(entry..entry + 4)? != sig {
            return None;
        }
        let (off, len) = (
            be32(icc, entry + 4)? as usize,
            be32(icc, entry + 8)? as usize,
        );
        icc.get(off..off.checked_add(len)?)
    })
}

fn xyz(icc: &[u8], sig: &[u8; 4]) -> Option<[f64; 3]> {
    let t = tag_data(icc, sig)?;
    (t.get(0..4)? == b"XYZ ").then_some(())?;
    Some([s15f16(t, 8)?, s15f16(t, 12)?, s15f16(t, 16)?])
}

/// The sRGB tone curve, as a parametric curve or a sampled table.
fn is_srgb_curve(t: &[u8]) -> bool {
    let srgb = |x: f64| {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    (|| match t.get(0..4)? {
        b"para" => {
            let kind = u16::from_be_bytes(t.get(8..10)?.try_into().ok()?);
            let p: Vec<f64> = (0..7).filter_map(|i| s15f16(t, 12 + 4 * i)).collect();
            // Type 3: Y = (aX+b)^g for X >= d, else cX.
            let f = |x: f64| match (kind, p.as_slice()) {
                (3 | 4, [g, a, b, c, d, ..]) => {
                    Some(if x >= *d { (a * x + b).powf(*g) } else { c * x })
                }
                _ => None,
            };
            Some((1..=20).all(|i| {
                let x = f64::from(i) / 20.0;
                f(x).is_some_and(|y| (y - srgb(x)).abs() < 0.002)
            }))
        }
        b"curv" => {
            let n = be32(t, 8)? as usize;
            if n < 16 {
                return Some(false);
            }
            let at = |i: usize| -> Option<f64> {
                Some(
                    f64::from(u16::from_be_bytes(
                        t.get(12 + 2 * i..14 + 2 * i)?.try_into().ok()?,
                    )) / 65535.0,
                )
            };
            Some((0..n).step_by((n / 32).max(1)).all(|i| {
                let x = i as f64 / (n - 1) as f64;
                at(i).is_some_and(|y| (y - srgb(x)).abs() < 0.003)
            }))
        }
        _ => Some(false),
    })()
    .unwrap_or(false)
}

fn description(icc: &[u8]) -> Option<String> {
    let be32 = |at: usize| -> Option<usize> {
        Some(u32::from_be_bytes(icc.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let count = be32(128)?;
    for i in 0..count.min(256) {
        let entry = 132 + i * 12;
        if icc.get(entry..entry + 4)? != b"desc" {
            continue;
        }
        let (off, len) = (be32(entry + 4)?, be32(entry + 8)?);
        let tag = icc.get(off..off.checked_add(len)?)?;
        return match tag.get(0..4)? {
            // ICC v2 textDescriptionType: ASCII count at 8, text at 12.
            b"desc" => {
                let n = u32::from_be_bytes(tag.get(8..12)?.try_into().ok()?) as usize;
                let text = tag.get(12..12 + n.min(tag.len().saturating_sub(12)))?;
                Some(
                    String::from_utf8_lossy(text)
                        .trim_end_matches('\0')
                        .to_string(),
                )
            }
            // ICC v4 multiLocalizedUnicodeType: first record's UTF-16BE string.
            b"mluc" => {
                let n = u32::from_be_bytes(tag.get(20..24)?.try_into().ok()?) as usize;
                let o = u32::from_be_bytes(tag.get(24..28)?.try_into().ok()?) as usize;
                let units: Vec<u16> = tag
                    .get(o..o.checked_add(n)?)?
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| u16::from_be_bytes(c))
                    .collect();
                Some(String::from_utf16_lossy(&units))
            }
            _ => None,
        };
    }
    None
}

/// Real, minimal ICC v4 profiles, for tests here and in crates that use this one.
pub mod build {
    fn s15(v: f64) -> [u8; 4] {
        ((v * 65536.0).round() as i32).to_be_bytes()
    }

    fn xyz(v: [f64; 3]) -> Vec<u8> {
        let mut t = b"XYZ \0\0\0\0".to_vec();
        for c in v {
            t.extend_from_slice(&s15(c));
        }
        t
    }

    fn mluc(text: &str) -> Vec<u8> {
        let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut t = b"mluc\0\0\0\0".to_vec();
        t.extend_from_slice(&1u32.to_be_bytes());
        t.extend_from_slice(&12u32.to_be_bytes());
        t.extend_from_slice(b"enUS");
        t.extend_from_slice(&(units.len() as u32).to_be_bytes());
        t.extend_from_slice(&28u32.to_be_bytes());
        t.extend(units);
        t
    }

    /// A matrix/TRC display profile with sRGB tone curves.
    fn rgb_profile(desc: &str, colorants: [[f64; 3]; 3]) -> Vec<u8> {
        let mut para = b"para\0\0\0\0\0\x03\0\0".to_vec();
        for v in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045] {
            para.extend_from_slice(&s15(v));
        }
        // Bradford adaptation D65 -> D50, as in Apple's profiles.
        let chad = {
            let mut t = b"sf32\0\0\0\0".to_vec();
            for v in [
                1.0479, 0.0229, -0.0502, 0.0296, 0.9904, -0.0171, -0.0092, 0.0151, 0.7519,
            ] {
                t.extend_from_slice(&s15(v));
            }
            t
        };
        let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"desc", mluc(desc)),
            (b"cprt", mluc("No copyright, use freely")),
            (b"wtpt", xyz([0.9642, 1.0, 0.8249])),
            (b"rXYZ", xyz(colorants[0])),
            (b"gXYZ", xyz(colorants[1])),
            (b"bXYZ", xyz(colorants[2])),
            (b"rTRC", para.clone()),
            (b"gTRC", para.clone()),
            (b"bTRC", para),
            (b"chad", chad),
        ];
        let table = 128 + 4 + 12 * tags.len();
        let mut data = Vec::new();
        let mut entries = Vec::new();
        for (sig, body) in &tags {
            let off = table + data.len();
            entries.extend_from_slice(*sig);
            entries.extend_from_slice(&(off as u32).to_be_bytes());
            entries.extend_from_slice(&(body.len() as u32).to_be_bytes());
            data.extend_from_slice(body);
            while data.len() % 4 != 0 {
                data.push(0);
            }
        }
        let size = table + data.len();
        let mut h = vec![0u8; 128];
        h[0..4].copy_from_slice(&(size as u32).to_be_bytes());
        h[8..12].copy_from_slice(&[4, 0x40, 0, 0]);
        h[12..16].copy_from_slice(b"mntr");
        h[16..20].copy_from_slice(b"RGB ");
        h[20..24].copy_from_slice(b"XYZ ");
        h[36..40].copy_from_slice(b"acsp");
        for (i, v) in [0.9642, 1.0, 0.8249].into_iter().enumerate() {
            h[68 + 4 * i..72 + 4 * i].copy_from_slice(&s15(v));
        }
        let mut icc = h;
        icc.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        icc.extend(entries);
        icc.extend(data);
        icc
    }

    pub fn display_p3() -> Vec<u8> {
        rgb_profile(
            "Display P3",
            [
                [0.515102, 0.241182, -0.001050],
                [0.291965, 0.692236, 0.041882],
                [0.157153, 0.066574, 0.784073],
            ],
        )
    }

    pub fn srgb() -> Vec<u8> {
        rgb_profile(
            "sRGB",
            [
                [0.4361, 0.2225, 0.0139],
                [0.3851, 0.7169, 0.0971],
                [0.1431, 0.0606, 0.7141],
            ],
        )
    }

    /// Named "P3" but with sRGB colorants: must not be taken for Display P3.
    pub fn impostor_p3() -> Vec<u8> {
        rgb_profile(
            "Display P3",
            [
                [0.4361, 0.2225, 0.0139],
                [0.3851, 0.7169, 0.0971],
                [0.1431, 0.0606, 0.7141],
            ],
        )
    }
}

#[cfg(test)]
pub fn fake_profile(desc: &str) -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc.extend_from_slice(&1u32.to_be_bytes());
    let off = 128 + 4 + 12;
    let mut tag = b"desc\0\0\0\0".to_vec();
    tag.extend_from_slice(&((desc.len() + 1) as u32).to_be_bytes());
    tag.extend_from_slice(desc.as_bytes());
    tag.push(0);
    icc.extend_from_slice(b"desc");
    icc.extend_from_slice(&(off as u32).to_be_bytes());
    icc.extend_from_slice(&(tag.len() as u32).to_be_bytes());
    icc.extend_from_slice(&tag);
    icc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_srgb_and_rejects_others() {
        assert!(is_srgb(&fake_profile("sRGB IEC61966-2.1")));
        assert!(!is_srgb(&fake_profile("Display P3")));
        assert!(!is_srgb(b"short"));
        assert!(!is_srgb(&[0u8; 200]));
    }

    #[test]
    fn identifies_display_p3_by_its_colorants_and_curves() {
        assert_eq!(identify(&build::display_p3()), Some(Space::DisplayP3));
        assert_eq!(identify(&build::impostor_p3()), None);
        assert_eq!(identify(&fake_profile("Display P3")), None);
        assert_eq!(
            identify(&fake_profile("sRGB IEC61966-2.1")),
            Some(Space::Srgb)
        );
        assert_eq!(
            description(&build::display_p3()).as_deref(),
            Some("Display P3")
        );
    }
}
