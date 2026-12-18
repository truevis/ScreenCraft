//! HEVC (H.265) Annex-B / hvcC helpers for ISO/IEC 14496-15 MP4 packaging.

use crate::h264::split_annexb;

/// Annex-B access unit -> 4-byte length-prefixed samples (`hvc1`).
/// VPS (32), SPS (33), and PPS (34) are stripped from the sample payload and returned separately.
pub fn annexb_to_hvcc(annexb: &[u8]) -> (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>, bool) {
    let mut out = Vec::with_capacity(annexb.len());
    let (mut vps, mut sps, mut pps) = (None, None, None);
    let mut key = false;
    for nal in split_annexb(annexb) {
        if nal.len() < 2 {
            continue;
        }
        let nal_type = (nal[0] >> 1) & 0x3F;
        match nal_type {
            32 => vps = Some(nal.to_vec()),
            33 => sps = Some(nal.to_vec()),
            34 => pps = Some(nal.to_vec()),
            35 | 39 | 40 => {} // access unit delimiter, prefix/suffix SEI
            t => {
                if matches!(t, 19 | 20 | 21) {
                    key = true;
                }
                out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                out.extend_from_slice(nal);
            }
        }
    }
    (out, vps, sps, pps, key)
}

/// Build an ISO/IEC 14496-15 `HEVCDecoderConfigurationRecord` (`hvcC`) from VPS, SPS, and PPS NALs.
pub fn build_hvcc(vps: &[u8], sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let info = parse_sps_info(sps);
    let mut v = Vec::with_capacity(23 + 15 + vps.len() + sps.len() + pps.len());
    v.push(1); // configurationVersion
    v.extend_from_slice(&info.ptl_bytes); // 12 bytes: profile/tier/level + compat + constraints + level
    v.extend_from_slice(&[0xF0, 0x00]); // reserved(4)=0b1111 | min_spatial_segmentation_idc(12)=0
    v.push(0xFC); // reserved(6)=0b111111 | parallelismType(2)=0
    v.push(0xFC | (info.chroma_format_idc & 0x03));
    v.push(0xF8 | (info.bit_depth_luma_minus8 & 0x07));
    v.push(0xF8 | (info.bit_depth_chroma_minus8 & 0x07));
    v.extend_from_slice(&[0x00, 0x00]); // avgFrameRate = 0 (unspecified)
    v.push(((info.num_temporal_layers & 0x07) << 3) | ((info.temporal_id_nested & 0x01) << 2) | 0x03);
    v.push(3); // numOfArrays: VPS, SPS, PPS

    for (nal_type, nal) in [(32u8, vps), (33u8, sps), (34u8, pps)] {
        v.push(0x80 | nal_type); // array_completeness=1, reserved=0, NAL_unit_type
        v.extend_from_slice(&1u16.to_be_bytes());
        v.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        v.extend_from_slice(nal);
    }
    v
}

struct SpsInfo {
    ptl_bytes: [u8; 12],
    num_temporal_layers: u8,
    temporal_id_nested: u8,
    chroma_format_idc: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
}

impl Default for SpsInfo {
    fn default() -> Self {
        Self {
            // Main profile (1), profile_compat bit 1, progressive + general constraints, level 4.0 (120)
            ptl_bytes: [0x01, 0x60, 0x00, 0x00, 0x00, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x78],
            num_temporal_layers: 1,
            temporal_id_nested: 1,
            chroma_format_idc: 1,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
        }
    }
}

fn unescape_rbsp(nal_body: &[u8], limit: usize) -> Vec<u8> {
    let mut rbsp = Vec::with_capacity(nal_body.len().min(limit));
    let mut zeros = 0u8;
    for &b in nal_body {
        if zeros == 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        rbsp.push(b);
        if rbsp.len() >= limit {
            break;
        }
        zeros = if b == 0 { zeros.saturating_add(1) } else { 0 };
    }
    rbsp
}

fn parse_sps_info(sps: &[u8]) -> SpsInfo {
    let mut info = SpsInfo::default();
    if sps.len() <= 2 {
        return info;
    }
    let rbsp = unescape_rbsp(&sps[2..], 128);
    if rbsp.len() < 13 {
        return info;
    }
    let max_sub_layers_minus1 = (rbsp[0] >> 1) & 0x07;
    info.num_temporal_layers = max_sub_layers_minus1 + 1;
    info.temporal_id_nested = rbsp[0] & 0x01;
    info.ptl_bytes.copy_from_slice(&rbsp[1..13]);

    let mut br = BitReader::new(&rbsp[13..]);
    if parse_sps_chroma_and_depth(&mut br, max_sub_layers_minus1, &mut info).is_none() {
        // Keep the parsed PTL bytes and safe 4:2:0 8-bit defaults.
    }
    info
}

fn parse_sps_chroma_and_depth(br: &mut BitReader<'_>, max_sub_layers_minus1: u8, info: &mut SpsInfo) -> Option<()> {
    let mut sub_profile = [false; 7];
    let mut sub_level = [false; 7];
    let n = (max_sub_layers_minus1 as usize).min(7);
    for i in 0..n {
        sub_profile[i] = br.read_bits(1)? != 0;
        sub_level[i] = br.read_bits(1)? != 0;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            br.read_bits(2)?;
        }
    }
    for i in 0..n {
        if sub_profile[i] {
            br.skip_bits(88)?;
        }
        if sub_level[i] {
            br.skip_bits(8)?;
        }
    }

    let _sps_id = br.read_ue()?;
    let chroma = br.read_ue()?;
    if chroma == 3 {
        br.read_bits(1)?;
    }
    let _width = br.read_ue()?;
    let _height = br.read_ue()?;
    if br.read_bits(1)? == 1 {
        for _ in 0..4 {
            br.read_ue()?;
        }
    }
    let bd_luma = br.read_ue()?;
    let bd_chroma = br.read_ue()?;

    info.chroma_format_idc = (chroma as u8).min(3);
    info.bit_depth_luma_minus8 = (bd_luma as u8).min(7);
    info.bit_depth_chroma_minus8 = (bd_chroma as u8).min(7);
    Some(())
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        if n > 32 || self.bit_pos + n > self.data.len() * 8 {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..n {
            let byte = self.data[self.bit_pos >> 3];
            let bit = (byte >> (7 - (self.bit_pos & 7))) & 1;
            val = (val << 1) | bit as u32;
            self.bit_pos += 1;
        }
        Some(val)
    }

    fn skip_bits(&mut self, n: usize) -> Option<()> {
        if self.bit_pos + n > self.data.len() * 8 {
            return None;
        }
        self.bit_pos += n;
        Some(())
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut zeros = 0usize;
        while self.read_bits(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let suffix = self.read_bits(zeros)?;
        Some(((1u32 << zeros) - 1) + suffix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annexb_to_hvcc_extracts_params_and_detects_keyframes() {
        // VPS (type 32 -> 0x40), SPS (type 33 -> 0x42), PPS (type 34 -> 0x44),
        // AUD (type 35 -> 0x46), IDR_W_RADL (type 19 -> 0x26), TRAIL_R (type 1 -> 0x02)
        let mut stream = Vec::new();
        stream.extend_from_slice(&[0, 0, 0, 1, 0x40, 0x01, 0xAA, 0xBB]);
        stream.extend_from_slice(&[0, 0, 0, 1, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x00, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x78]);
        stream.extend_from_slice(&[0, 0, 1, 0x44, 0x01, 0xCC]);
        stream.extend_from_slice(&[0, 0, 1, 0x46, 0x01, 0x10]); // AUD should be stripped
        stream.extend_from_slice(&[0, 0, 0, 1, 0x26, 0x01, 0xDE, 0xAD, 0xBE, 0xEF]);

        let (sample, vps, sps, pps, key) = annexb_to_hvcc(&stream);
        assert!(key);
        assert_eq!(vps.as_deref(), Some(&[0x40, 0x01, 0xAA, 0xBB][..]));
        assert!(sps.is_some());
        assert_eq!(pps.as_deref(), Some(&[0x44, 0x01, 0xCC][..]));
        // Only the IDR NAL should remain, prefixed with 4-byte BE length 6.
        assert_eq!(sample, vec![0, 0, 0, 6, 0x26, 0x01, 0xDE, 0xAD, 0xBE, 0xEF]);

        // Non-IDR frame (TRAIL_R = type 1 -> 0x02)
        let p_frame = [0, 0, 0, 1, 0x02, 0x01, 0x11, 0x22];
        let (p_sample, p_vps, p_sps, p_pps, p_key) = annexb_to_hvcc(&p_frame);
        assert!(!p_key);
        assert!(p_vps.is_none() && p_sps.is_none() && p_pps.is_none());
        assert_eq!(p_sample, vec![0, 0, 0, 4, 0x02, 0x01, 0x11, 0x22]);

        // CRA_NUT (type 21 -> 0x2A) and IDR_N_LP (type 20 -> 0x28) also count as keyframes.
        let (_, _, _, _, cra_key) = annexb_to_hvcc(&[0, 0, 1, 0x2A, 0x01, 0x55]);
        let (_, _, _, _, idr_lp_key) = annexb_to_hvcc(&[0, 0, 1, 0x28, 0x01, 0x55]);
        assert!(cra_key && idr_lp_key);
    }

    #[test]
    fn build_hvcc_formats_valid_record() {
        let vps = [0x40, 0x01, 0x0C, 0x01];
        // SPS: nal header (0x42, 0x01), vps_id=0/max_sub=0/nested=1 (0x01),
        // PTL bytes (Main profile=1, compat=0x60000000, constraints=0xB00000000000, level=93),
        // followed by ue(0)=sps_id (1), ue(1)=chroma_420 (010), ue(1920), ue(1080)...
        let sps = [
            0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x00, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5D,
        ];
        let pps = [0x44, 0x01, 0xC0, 0xF2];

        let hvcc = build_hvcc(&vps, &sps, &pps);
        assert_eq!(hvcc[0], 1); // configurationVersion
        assert_eq!(&hvcc[1..13], &sps[3..15]); // profile/tier/level + level 93 (0x5D)
        assert_eq!(hvcc[16] & 0x03, 1); // chromaFormat = 1 (4:2:0)
        assert_eq!(hvcc[17] & 0x07, 0); // bitDepthLumaMinus8 = 0
        assert_eq!(hvcc[18] & 0x07, 0); // bitDepthChromaMinus8 = 0
        assert_eq!(hvcc[21] & 0x03, 3); // lengthSizeMinusOne = 3 (4-byte NAL length)
        assert_eq!(hvcc[22], 3); // numOfArrays = 3

        // Verify the 3 parameter arrays at offset 23:
        let mut off = 23;
        for (expected_type, expected_nal) in [(32u8, &vps[..]), (33u8, &sps[..]), (34u8, &pps[..])] {
            assert_eq!(hvcc[off] & 0x3F, expected_type);
            let num_nalus = u16::from_be_bytes([hvcc[off + 1], hvcc[off + 2]]);
            assert_eq!(num_nalus, 1);
            let len = u16::from_be_bytes([hvcc[off + 3], hvcc[off + 4]]) as usize;
            assert_eq!(len, expected_nal.len());
            assert_eq!(&hvcc[off + 5..off + 5 + len], expected_nal);
            off += 5 + len;
        }
        assert_eq!(off, hvcc.len());
    }
}
