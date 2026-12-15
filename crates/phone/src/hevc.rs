//! HEVC bitstream plumbing: HEIF stores each tile as length-prefixed NAL units
//! with its parameter sets in an `hvcC` box; decoders such as ffmpeg want an
//! Annex B stream (start codes, parameter sets in line).

use crate::bmff::Reader;
use crate::error::{Result, malformed};

const START: [u8; 4] = [0, 0, 0, 1];

/// What an `hvcC` box says about the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub chroma_format: u8,
    pub bit_depth_luma: u8,
    pub bit_depth_chroma: u8,
    /// Bytes in each NAL length prefix.
    pub length_size: usize,
    /// VPS, SPS, PPS and SEI NAL units, in order.
    pub parameter_sets: Vec<Vec<u8>>,
}

pub fn parse_config(hvcc: &[u8]) -> Result<Config> {
    let mut r = Reader::new(hvcc);
    if r.u8()? != 1 {
        return Err(malformed("unknown hvcC version"));
    }
    r.skip(15)?;
    let chroma_format = r.u8()? & 3;
    let bit_depth_luma = (r.u8()? & 7) + 8;
    let bit_depth_chroma = (r.u8()? & 7) + 8;
    r.skip(2)?;
    let length_size = usize::from(r.u8()? & 3) + 1;
    let arrays = r.u8()?;
    let mut parameter_sets = Vec::new();
    for _ in 0..arrays {
        r.u8()?;
        for _ in 0..r.u16()? {
            let len = usize::from(r.u16()?);
            parameter_sets.push(r.bytes(len)?.to_vec());
        }
    }
    Ok(Config {
        chroma_format,
        bit_depth_luma,
        bit_depth_chroma,
        length_size,
        parameter_sets,
    })
}

/// One coded picture as an Annex B stream: its parameter sets, then its NAL units.
pub fn annex_b(config: &Config, sample: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(sample.len() + 256);
    for ps in &config.parameter_sets {
        out.extend_from_slice(&START);
        out.extend_from_slice(ps);
    }
    let mut r = Reader::new(sample);
    while r.remaining() > 0 {
        let len =
            usize::try_from(r.uint(config.length_size)?).map_err(|_| malformed("NAL length"))?;
        out.extend_from_slice(&START);
        out.extend_from_slice(r.bytes(len)?);
    }
    Ok(out)
}

/// NAL unit type (from the first header byte).
pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0xFF, |b| (b >> 1) & 0x3F)
}

/// Split an Annex B stream into NAL units (without start codes).
pub fn split_annex_b(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            let mut end = starts.get(n + 1).map_or(stream.len(), |&next| next - 3);
            // A four-byte start code leaves a zero byte behind the NAL.
            while end > s && stream[end - 1] == 0 {
                end -= 1;
            }
            &stream[s..end]
        })
        .filter(|n| !n.is_empty())
        .collect()
}

/// The payload with emulation-prevention bytes removed.
pub fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Build an `hvcC` body for a stream with these parameter sets (VPS, SPS,
/// PPS), 4-byte NAL lengths, 4:2:0 or 4:0:0 chroma, at `bit_depth`.
pub fn build_config(parameter_sets: &[&[u8]], chroma_format: u8, bit_depth: u8) -> Result<Vec<u8>> {
    let sps = parameter_sets
        .iter()
        .find(|p| nal_type(p) == 33)
        .ok_or_else(|| malformed("no SPS"))?;
    let sps = rbsp(sps);
    // Two header bytes, then a byte of ids and flags, then the 12-byte
    // general profile/tier/level.
    let ptl = sps.get(3..15).ok_or_else(|| malformed("short SPS"))?;
    let mut out = vec![1];
    out.extend_from_slice(ptl);
    out.extend_from_slice(&[0xF0, 0x00, 0xFC, 0xFC | (chroma_format & 3)]);
    out.push(0xF8 | (bit_depth - 8));
    out.push(0xF8 | (bit_depth - 8));
    out.extend_from_slice(&[0, 0]);
    out.push(0x0F);
    let mut arrays: Vec<(u8, Vec<&[u8]>)> = Vec::new();
    for ps in parameter_sets {
        let t = nal_type(ps);
        match arrays.iter_mut().find(|(k, _)| *k == t) {
            Some((_, v)) => v.push(ps),
            None => arrays.push((t, vec![ps])),
        }
    }
    out.push(arrays.len() as u8);
    for (t, nals) in arrays {
        out.push(0x80 | t);
        out.extend_from_slice(&(nals.len() as u16).to_be_bytes());
        for n in nals {
            out.extend_from_slice(&(n.len() as u16).to_be_bytes());
            out.extend_from_slice(n);
        }
    }
    Ok(out)
}

/// Length-prefixed (4 bytes) form of NAL units, as HEIF stores samples.
pub fn length_prefixed(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for n in nals {
        out.extend_from_slice(&(n.len() as u32).to_be_bytes());
        out.extend_from_slice(n);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Parameter sets of a small 4:2:0 8-bit Main profile stream.
    const VPS: &[u8] = &[
        0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0,
        0x5d, 0x95, 0x98, 0x09,
    ];
    const SPS: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x5d, 0xa0, 0x02,
        0x80, 0x80,
    ];
    const PPS: &[u8] = &[0x44, 0x01, 0xc1, 0x72, 0xb4, 0x62, 0x40];

    #[test]
    fn config_round_trips_through_annex_b() {
        let hvcc = build_config(&[VPS, SPS, PPS], 1, 8).unwrap();
        let c = parse_config(&hvcc).unwrap();
        assert_eq!(
            (c.chroma_format, c.bit_depth_luma, c.length_size),
            (1, 8, 4)
        );
        assert_eq!(
            c.parameter_sets,
            vec![VPS.to_vec(), SPS.to_vec(), PPS.to_vec()]
        );
        // Profile byte (Main = 1) copied from the SPS.
        assert_eq!(hvcc[1], 0x01);

        let slice: &[u8] = &[0x26, 0x01, 0xaf, 0x00, 0x00, 0x03, 0x01];
        let stream = annex_b(&c, &length_prefixed(&[slice])).unwrap();
        let nals = split_annex_b(&stream);
        assert_eq!(nals, vec![VPS, SPS, PPS, slice]);
        assert_eq!(nal_type(slice), 19);
        assert_eq!(rbsp(slice), vec![0x26, 0x01, 0xaf, 0, 0, 1]);
    }

    #[test]
    fn rejects_truncated_samples() {
        let c = parse_config(&build_config(&[VPS, SPS, PPS], 1, 8).unwrap()).unwrap();
        assert!(annex_b(&c, &[0, 0, 0, 9, 1, 2]).is_err());
    }
}
