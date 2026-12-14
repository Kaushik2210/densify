//! Just enough ICC parsing to tell whether a profile is sRGB.

/// Whether an ICC profile describes sRGB, judged by its `desc` tag. Conservative:
/// unreadable profiles count as "not sRGB".
pub fn is_srgb(icc: &[u8]) -> bool {
    description(icc).is_some_and(|d| {
        let d = d.to_ascii_lowercase();
        d.contains("srgb") || d.contains("iec61966-2.1") || d.contains("iec 61966-2-1")
    })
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
}
