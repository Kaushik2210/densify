//! Minimal, in-place EXIF edits. Only fixed-size values are touched, so offsets
//! elsewhere in the block never move.

const ORIENTATION: u16 = 0x0112;
const TYPE_SHORT: u16 = 3;

/// Read the orientation tag (1–8) from a raw TIFF-structured EXIF block.
pub fn orientation(exif: &[u8]) -> Option<u16> {
    let (le, pos) = find_orientation(exif)?;
    read_u16(exif, pos, le)
}

/// Set the orientation tag to 1 ("as stored") if present. Returns whether it changed.
pub fn reset_orientation(exif: &mut [u8]) -> bool {
    let Some((le, pos)) = find_orientation(exif) else {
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

/// Locate the orientation value in IFD0: returns (little_endian, byte offset).
fn find_orientation(exif: &[u8]) -> Option<(bool, usize)> {
    // image-rs hands over the TIFF block itself; tolerate an "Exif\0\0" prefix too.
    let (exif, base) = match exif.strip_prefix(b"Exif\0\0") {
        Some(rest) => (rest, 6),
        None => (exif, 0),
    };
    let le = match exif.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let ifd0 = read_u32(exif, 4, le)? as usize;
    let count = read_u16(exif, ifd0, le)? as usize;
    for i in 0..count {
        let entry = ifd0 + 2 + i * 12;
        if read_u16(exif, entry, le)? == ORIENTATION
            && read_u16(exif, entry + 2, le)? == TYPE_SHORT
            && read_u32(exif, entry + 4, le)? == 1
        {
            return Some((le, base + entry + 8));
        }
    }
    None
}

fn read_u16(b: &[u8], at: usize, le: bool) -> Option<u16> {
    let s: [u8; 2] = b.get(at..at + 2)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(s)
    } else {
        u16::from_be_bytes(s)
    })
}

fn read_u32(b: &[u8], at: usize, le: bool) -> Option<u32> {
    let s: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(s)
    } else {
        u32::from_be_bytes(s)
    })
}

/// Build a minimal TIFF/EXIF block holding just an orientation tag (for tests).
#[cfg(test)]
pub fn minimal_exif(orientation: u16, little_endian: bool) -> Vec<u8> {
    let w16 = |v: u16| {
        if little_endian {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let w32 = |v: u32| {
        if little_endian {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let mut b = Vec::new();
    b.extend_from_slice(if little_endian { b"II" } else { b"MM" });
    b.extend_from_slice(&w16(42));
    b.extend_from_slice(&w32(8));
    b.extend_from_slice(&w16(1));
    b.extend_from_slice(&w16(ORIENTATION));
    b.extend_from_slice(&w16(TYPE_SHORT));
    b.extend_from_slice(&w32(1));
    b.extend_from_slice(&w16(orientation));
    b.extend_from_slice(&[0, 0]);
    b.extend_from_slice(&w32(0));
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_resets_orientation_both_endians() {
        for le in [true, false] {
            let mut e = minimal_exif(6, le);
            assert_eq!(orientation(&e), Some(6));
            assert!(reset_orientation(&mut e));
            assert_eq!(orientation(&e), Some(1));
            assert!(!reset_orientation(&mut e));
        }
    }

    #[test]
    fn tolerates_exif_header_prefix() {
        let mut e = b"Exif\0\0".to_vec();
        e.extend(minimal_exif(8, true));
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
    }
}
