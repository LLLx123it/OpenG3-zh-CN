// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! H.264 / H.265 bitstream helpers for the studio output: tell the codec of a
//! stream, find full pictures, read the picture size from an SPS, and build a
//! "start picture" a player can join a gradual-intra-refresh H.264 stream on
//! losslessly.
//!
//! No decoding happens here. `start_picture` takes the decoded samples from a
//! caller (the optional decoder), writes them back as one I_PCM picture, and
//! the stream's next frames follow on exactly as for a player that had the
//! stream all along. The OpenH264 decoder wrapper lives with the optional
//! decode path, not here.

/// The drone's video is H.264 on the Avata 2 (firmware 01.00.1600, 30 img/s on
/// the ground); DJI's decoder also takes H.265 (RealView's PiP inset is), so
/// the studio handles both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    H264,
    H265,
}

impl Codec {
    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::H265 => "H.265",
        }
    }
}

/// The NAL units of an Annex B access unit, each from its header byte on
/// (still escaped).
pub fn nals(au: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 2 < au.len() {
        if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (k, &b) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map_or(au.len(), |&n| n - 3);
        // the zero byte of a 4-byte start code, trailing zeros
        while e > b && au[e - 1] == 0 {
            e -= 1;
        }
        if e > b {
            out.push(&au[b..e]);
        }
    }
    out
}

/// An H.265 NAL unit of this type (layer 0)?
fn is_h265(nal: &[u8], ty: u8) -> bool {
    nal.len() > 2 && nal[0] == ty << 1 && nal[1] == 1
}

/// The codec the access unit's parameter sets say (None: it has none).
pub fn codec_of(au: &[u8]) -> Option<Codec> {
    nals(au).into_iter().find_map(|n| {
        if is_h265(n, 32) || is_h265(n, 33) {
            Some(Codec::H265)
        } else {
            (n[0] & 0x9f == 7).then_some(Codec::H264)
        }
    })
}

/// True when this access unit is a full picture (H.264 IDR, H.265 IRAP),
/// decided by its first slice.
pub fn is_key(au: &[u8], codec: Codec) -> bool {
    for n in nals(au) {
        match codec {
            Codec::H264 => match n[0] & 0x1f {
                5 => return true,
                1..=4 => return false,
                _ => {}
            },
            Codec::H265 if n.len() > 1 => match n[0] >> 1 {
                16..=21 => return true,
                0..=15 | 22..=31 => return false,
                _ => {}
            },
            Codec::H265 => {}
        }
    }
    false
}

/// Picture size given by the SPS in this access unit (H.264 or H.265), if it
/// has one.
pub fn sps_size(au: &[u8]) -> Option<(usize, usize)> {
    match nals(au).into_iter().find(|n| is_h265(n, 33) || n[0] & 0x9f == 7)? {
        n if n[0] & 0x9f == 7 => parse_sps(&unescape(&n[1..])).map(|s| (s.w, s.h)),
        n => h265_sps_size(&unescape(&n[2..])),
    }
}

/// Visible picture size from an H.265 SPS (its payload, unescaped).
fn h265_sps_size(b: &[u8]) -> Option<(usize, usize)> {
    h265_sps(b).map(|s| s.size)
}

/// What OpenG3 reads of an H.265 SPS: the visible picture size, and what a
/// slice header's picture order count depends on.
struct H265Sps {
    size: (usize, usize),
    /// bits of slice_pic_order_cnt_lsb
    poc_bits: u32,
    /// bits of slice_segment_address (Ceil(Log2(PicSizeInCtbsY)))
    addr_bits: u32,
    /// separate_colour_plane_flag (a colour_plane_id in every slice header)
    planes: bool,
}

/// An H.265 SPS (its payload, unescaped), as far as [`H265Sps`] needs.
fn h265_sps(b: &[u8]) -> Option<H265Sps> {
    let mut r = Bits { b, pos: 0 };
    r.u(4)?; // sps_video_parameter_set_id
    let sub_layers = r.u(3)?;
    r.u(1)?; // temporal_id_nesting
    // profile_tier_level: general part, then the sub-layers'
    r.u(8)?;
    r.u(32)?;
    r.u(32)?;
    r.u(16)?;
    r.u(8)?; // general_level_idc
    let mut present = Vec::new();
    for _ in 0..sub_layers {
        present.push((r.u(1)?, r.u(1)?));
    }
    if sub_layers > 0 {
        for _ in sub_layers..8 {
            r.u(2)?;
        }
    }
    for (profile, level) in present {
        if profile == 1 {
            r.u(32)?;
            r.u(32)?;
            r.u(24)?;
        }
        if level == 1 {
            r.u(8)?;
        }
    }
    r.ue()?; // sps_seq_parameter_set_id
    let chroma = r.ue()?;
    let planes = chroma == 3 && r.u(1)? == 1;
    let (cw, ch) = (r.ue()?, r.ue()?);
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if r.u(1)? == 1 {
        (cl, cr, ct, cb) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
    }
    let (sx, sy) = match chroma {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let w = cw.checked_sub(sx * (cl + cr))?;
    let h = ch.checked_sub(sy * (ct + cb))?;
    if w == 0 || h == 0 {
        return None;
    }
    // the slice-header fields (absent from a truncated SPS: size only)
    let mut fields = || -> Option<(u32, u32)> {
        r.ue()?; // bit_depth_luma_minus8
        r.ue()?; // bit_depth_chroma_minus8
        let poc_bits = r.ue()? + 4;
        let all = r.u(1)? == 1; // sps_sub_layer_ordering_info_present_flag
        for _ in (if all { 0 } else { sub_layers })..=sub_layers {
            r.ue()?;
            r.ue()?;
            r.ue()?;
        }
        let ctb_log2 = r.ue()? + 3 + r.ue()?;
        let ctbs = |n: u32| n.div_ceil(1 << ctb_log2);
        let pic = ctbs(cw) * ctbs(ch);
        // Ceil(Log2(PicSizeInCtbsY))
        Some((poc_bits, 32 - pic.saturating_sub(1).leading_zeros()))
    };
    let (poc_bits, addr_bits) = fields().unwrap_or((0, 0));
    Some(H265Sps { size: (w as usize, h as usize), poc_bits, addr_bits, planes })
}

/// What an H.265 PPS (its payload, unescaped) says of the slice header before
/// its picture order count: dependent slice segments allowed, a pic_output_flag,
/// how many extra header bits.
fn h265_pps(b: &[u8]) -> Option<(bool, bool, u32)> {
    let mut r = Bits { b, pos: 0 };
    r.ue()?; // pps_pic_parameter_set_id
    r.ue()?; // pps_seq_parameter_set_id
    Some((r.u(1)? == 1, r.u(1)? == 1, r.u(3)?))
}

/// H.265 pictures renumbered 0, 1, 2… from each IDR, for decoders that hold
/// the stream to its references.
///
/// DJI's H.265 has every P picture refer to the one a single picture-order
/// step back (the SPS's only short-term reference set), while the pictures the
/// goggles get step by two on the ground (every other picture of the drone's
/// encoder), and a picture lost on the way leaves the same hole. The goggles'
/// own decoder takes the previous picture regardless; Windows' decoder gives
/// nothing after its first picture (the Studio's OBS window stayed black), and
/// a player's decoder predicts from a grey stand-in. Numbered consecutively,
/// "one step back" is the previous picture received. Only the slice headers'
/// slice_pic_order_cnt_lsb changes, never a picture's data.
#[derive(Default)]
pub struct PocRenumber {
    /// from the stream's SPS: (poc bits, slice address bits, colour planes)
    sps: Option<(u32, u32, bool)>,
    /// from its PPS: (dependent slices, pic_output_flag, extra header bits)
    pps: Option<(bool, bool, u32)>,
    /// the number given to the current picture
    poc: u32,
}

impl PocRenumber {
    /// Learn the H.265 SPS and PPS in `data` (an access unit, or the tap's
    /// cached parameter sets).
    pub fn learn(&mut self, data: &[u8]) {
        for n in nals(data) {
            if is_h265(n, 33) {
                if let Some(s) = h265_sps(&unescape(&n[2..])).filter(|s| s.poc_bits > 0) {
                    self.sps = Some((s.poc_bits, s.addr_bits, s.planes));
                }
            } else if is_h265(n, 34) {
                if let Some(p) = h265_pps(&unescape(&n[2..])) {
                    self.pps = Some(p);
                }
            }
        }
    }

    /// `au` (H.265) with its picture renumbered, from the SPS and PPS learnt;
    /// None when nothing changed (an IDR, nothing learnt yet).
    pub fn fix(&mut self, au: &[u8]) -> Option<Vec<u8>> {
        let (poc_bits, addr_bits, planes) = self.sps?;
        let (dependent, output_flag, extra) = self.pps?;
        let mut out = Vec::with_capacity(au.len() + 16);
        let mut changed = false;
        for n in nals(au) {
            let ty = n[0] >> 1;
            // a slice of layer 0 (VCL types 0-21 in use)
            if n.len() > 3 && ty <= 21 && n[1] == 1 {
                let mut raw = unescape(&n[2..]);
                let first = raw[0] >> 7 == 1;
                if matches!(ty, 19 | 20) {
                    // an IDR: picture order count 0, carried by no field
                    if first {
                        self.poc = 0;
                    }
                } else if let Some(pos) = poc_position(&raw, ty, addr_bits, dependent, output_flag, extra, planes) {
                    if first {
                        self.poc = (self.poc + 1) & ((1 << poc_bits) - 1);
                    }
                    set_bits(&mut raw, pos, poc_bits, self.poc);
                    put_nal2(&mut out, [n[0], n[1]], &raw);
                    changed = true;
                    continue;
                }
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(n);
        }
        changed.then_some(out)
    }
}

/// Bit position of slice_pic_order_cnt_lsb in an H.265 slice header (its
/// payload, unescaped), for a slice of type `ty`; None for a slice segment that
/// carries none (an IDR's, a dependent slice segment's).
fn poc_position(raw: &[u8], ty: u8, addr_bits: u32, dependent: bool, output_flag: bool, extra: u32, planes: bool) -> Option<usize> {
    let mut r = Bits { b: raw, pos: 0 };
    let first = r.u(1)? == 1;
    if (16..=23).contains(&ty) {
        r.u(1)?; // no_output_of_prior_pics_flag
    }
    r.ue()?; // slice_pic_parameter_set_id
    if !first {
        if dependent && r.u(1)? == 1 {
            return None; // dependent_slice_segment_flag: the picture's own header
        }
        r.u(addr_bits)?; // slice_segment_address
    }
    r.u(extra)?; // slice_reserved_flag
    r.ue()?; // slice_type
    if output_flag {
        r.u(1)?; // pic_output_flag
    }
    if planes {
        r.u(2)?; // colour_plane_id
    }
    (!matches!(ty, 19 | 20)).then_some(r.pos)
}

/// `bits` bits of `val` written at bit `pos` of `b`.
fn set_bits(b: &mut [u8], pos: usize, bits: u32, val: u32) {
    for i in 0..bits as usize {
        let (byte, shift) = ((pos + i) / 8, 7 - (pos + i) % 8);
        let bit = ((val >> (bits as usize - 1 - i)) & 1) as u8;
        b[byte] = (b[byte] & !(1 << shift)) | (bit << shift);
    }
}

/// One H.265 NAL unit (Annex B): start code, its two header bytes, payload
/// with emulation prevention bytes (and one after a payload ending in zero).
fn put_nal2(out: &mut Vec<u8>, header: [u8; 2], rbsp: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1, header[0], header[1]]);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    if rbsp.last() == Some(&0) {
        out.push(3);
    }
}

/// NAL payload without the emulation prevention bytes (00 00 03).
fn unescape(b: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(b.len());
    let mut zeros = 0;
    for &x in b {
        if zeros >= 2 && x == 3 {
            zeros = 0;
            continue;
        }
        zeros = if x == 0 { zeros + 1 } else { 0 };
        v.push(x);
    }
    v
}

struct Bits<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn u(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.b.get(self.pos / 8)?;
            v = (v << 1) | ((byte >> (7 - self.pos % 8)) & 1) as u32;
            self.pos += 1;
        }
        Some(v)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.u(zeros)?)
    }
    fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        Some(if k & 1 == 1 { (k as i32 + 1) / 2 } else { -(k as i32 / 2) })
    }
}

/// What OpenG3 uses from an H.264 SPS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sps {
    id: u32,
    /// visible picture size
    pub w: usize,
    pub h: usize,
    /// coded size in macroblocks
    mb_w: usize,
    mb_h: usize,
    log2_max_frame_num: u32,
    poc_type: u32,
    log2_max_poc_lsb: u32,
    /// 4:2:0, 8 bits, progressive (what start_picture writes)
    plain: bool,
}

fn parse_sps(b: &[u8]) -> Option<Sps> {
    let mut r = Bits { b, pos: 0 };
    let profile = r.u(8)?;
    r.u(16)?; // constraint flags, level
    let id = r.ue()?;
    let (mut chroma, mut depth) = (1, 0);
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma = r.ue()?;
        if chroma == 3 {
            r.u(1)?;
        }
        depth = r.ue()?; // bit depth luma - 8
        depth |= r.ue()?; // bit depth chroma - 8
        r.u(1)?; // qpprime_y_zero_transform_bypass
        if r.u(1)? == 1 {
            let lists = if chroma != 3 { 8 } else { 12 };
            for k in 0..lists {
                if r.u(1)? == 1 {
                    let size = if k < 6 { 16 } else { 64 };
                    let (mut last, mut next) = (8i32, 8i32);
                    for _ in 0..size {
                        if next != 0 {
                            next = (last + r.se()? + 256) % 256;
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    let log2_max_frame_num = r.ue()? + 4;
    let poc_type = r.ue()?;
    let mut log2_max_poc_lsb = 0;
    match poc_type {
        0 => log2_max_poc_lsb = r.ue()? + 4,
        1 => {
            r.u(1)?;
            r.se()?;
            r.se()?;
            for _ in 0..r.ue()? {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?; // max_num_ref_frames
    r.u(1)?; // gaps_in_frame_num_value_allowed_flag
    let wmbs = r.ue()? + 1;
    let hmap = r.ue()? + 1;
    let frame_mbs_only = r.u(1)?;
    if frame_mbs_only == 0 {
        r.u(1)?;
    }
    r.u(1)?; // direct_8x8_inference_flag
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if r.u(1)? == 1 {
        cl = r.ue()?;
        cr = r.ue()?;
        ct = r.ue()?;
        cb = r.ue()?;
    }
    let field = 2 - frame_mbs_only;
    let (ux, uy) = match chroma {
        0 => (1, field),
        1 => (2, 2 * field),
        2 => (2, field),
        _ => (1, field),
    };
    let w = (wmbs * 16).checked_sub(ux * (cl + cr))?;
    let h = (field * hmap * 16).checked_sub(uy * (ct + cb))?;
    Some(Sps {
        id,
        w: w as usize,
        h: h as usize,
        mb_w: wmbs as usize,
        mb_h: (field * hmap) as usize,
        log2_max_frame_num,
        poc_type,
        log2_max_poc_lsb,
        plain: chroma == 1 && depth == 0 && frame_mbs_only == 1,
    })
}

/// Bit writer for the few NAL units OpenG3 makes.
#[derive(Default)]
struct BitW {
    v: Vec<u8>,
    cur: u8,
    n: u32,
}

impl BitW {
    fn u(&mut self, val: u32, bits: u32) {
        for i in (0..bits).rev() {
            self.cur = (self.cur << 1) | ((val >> i) & 1) as u8;
            self.n += 1;
            if self.n == 8 {
                self.v.push(self.cur);
                (self.cur, self.n) = (0, 0);
            }
        }
    }
    fn ue(&mut self, val: u32) {
        let x = val + 1;
        let len = 32 - x.leading_zeros();
        self.u(0, len - 1);
        self.u(x, len);
    }
    fn se(&mut self, val: i32) {
        self.ue(if val > 0 { 2 * val as u32 - 1 } else { (-2 * val) as u32 });
    }
    fn align(&mut self) {
        while self.n != 0 {
            self.u(0, 1);
        }
    }
    /// rbsp_trailing_bits
    fn trailing(&mut self) {
        self.u(1, 1);
        self.align();
    }
}

/// One NAL unit (Annex B): start code, header, payload with emulation
/// prevention bytes.
fn put_nal(out: &mut Vec<u8>, header: u8, rbsp: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1, header]);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
}

/// frame_num and pic_order_cnt_lsb of the access unit's picture, if it is a
/// reference picture (what the next frames predict from).
fn slice_numbers(sps: &Sps, au: &[u8]) -> Option<(u32, u32)> {
    let nal = nals(au).into_iter().find(|n| matches!(n[0] & 0x1f, 1 | 5))?;
    if nal[0] & 0x60 == 0 {
        return None;
    }
    let head = unescape(&nal[1..nal.len().min(48)]);
    let mut r = Bits { b: &head, pos: 0 };
    r.ue()?; // first_mb_in_slice
    r.ue()?; // slice_type
    r.ue()?; // pic_parameter_set_id
    let frame_num = r.u(sps.log2_max_frame_num)?;
    if nal[0] & 0x1f == 5 {
        r.ue()?; // idr_pic_id
    }
    let poc_lsb = if sps.poc_type == 0 { r.u(sps.log2_max_poc_lsb)? } else { 0 };
    Some((frame_num, poc_lsb))
}

/// A picture a player can start on in the middle of the stream, standing for
/// the access unit `au` once decoded: the stream's SPS and PPS (`sps_nal`,
/// `pps_nal`, from the header byte on), a PPS of our own (CAVLC), a recovery
/// point, and one I slice of I_PCM macroblocks, i.e. the decoded samples as
/// they are (lossless), numbered like `au`. The stream's next frames then
/// follow on exactly as for a player that had it all along. `sample(plane, x,
/// y)`: 0 Y, 1 Cb, 2 Cr, coordinates in that plane, over the whole coded size
/// (cropped border included). About 3 MB at 1832x1032.
pub fn start_picture(
    sps_nal: &[u8],
    pps_nal: &[u8],
    au: &[u8],
    sample: impl Fn(usize, usize, usize) -> u8,
) -> Option<Vec<u8>> {
    let sps = parse_sps(&unescape(sps_nal.get(1..)?))?;
    if !sps.plain || !matches!(sps.poc_type, 0 | 2) {
        return None;
    }
    let pps = unescape(pps_nal.get(1..)?);
    let own = (Bits { b: &pps, pos: 0 }.ue()? + 1) % 256;
    let (frame_num, poc_lsb) = slice_numbers(&sps, au)?;
    let mut out = Vec::new();
    for nal in [sps_nal, pps_nal] {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    let mut p = BitW::default();
    p.ue(own);
    p.ue(sps.id);
    p.u(0, 2); // CAVLC, no bottom field POC
    p.ue(0); // one slice group
    p.ue(0);
    p.ue(0); // one reference by default
    p.u(0, 3); // no weighted prediction
    p.se(0); // QP 26
    p.se(0);
    p.se(0); // no chroma QP offset
    p.u(0b100, 3); // deblocking control, no constrained intra, no redundant pictures
    p.trailing();
    put_nal(&mut out, 0x68, &p.v);
    // recovery point SEI: this very picture, exact match
    put_nal(&mut out, 0x06, &[0x06, 0x01, 0xc4, 0x80]);
    let mut s = BitW::default();
    s.ue(0); // first_mb_in_slice
    s.ue(7); // I slice, every slice of the picture I
    s.ue(own);
    s.u(frame_num, sps.log2_max_frame_num);
    if sps.poc_type == 0 {
        s.u(poc_lsb, sps.log2_max_poc_lsb);
    }
    s.u(0, 1); // sliding window reference marking
    s.se(0); // slice_qp_delta
    s.ue(1); // deblocking off: the samples stay as they are
    s.v.reserve(sps.mb_w * sps.mb_h * 386);
    for my in 0..sps.mb_h {
        for mx in 0..sps.mb_w {
            s.ue(25); // I_PCM
            s.align();
            for y in 0..16 {
                for x in 0..16 {
                    s.v.push(sample(0, mx * 16 + x, my * 16 + y));
                }
            }
            for c in 1..3 {
                for y in 0..8 {
                    for x in 0..8 {
                        s.v.push(sample(c, mx * 8 + x, my * 8 + y));
                    }
                }
            }
        }
    }
    s.trailing();
    put_nal(&mut out, 0x61, &s.v);
    Some(out)
}

/// A plain grey full picture (IDR) of `w`x`h`, with its own SPS and PPS: what
/// a decoder starts on when a stream is joined in the middle (no full picture
/// of its own yet), the way the goggles' own decoder does — without it,
/// Windows' decoder holds pictures back for seconds and shows wrong colours.
/// I_PCM macroblocks, so no encoder is needed. None for an odd or empty size.
pub fn grey_idr(w: usize, h: usize) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || w % 2 == 1 || h % 2 == 1 {
        return None;
    }
    let (mb_w, mb_h) = (w.div_ceil(16), h.div_ceil(16));
    let mut out = Vec::new();
    let mut s = BitW::default();
    s.u(66, 8); // baseline profile
    s.u(0xc0, 8); // constraint_set0/1: constrained baseline
    s.u(51, 8); // level 5.1 (room for an I_PCM picture)
    s.ue(0); // sps id
    s.ue(0); // log2_max_frame_num - 4
    s.ue(2); // pic_order_cnt_type 2
    s.ue(1); // max_num_ref_frames
    s.u(0, 1); // no gaps in frame_num
    s.ue(mb_w as u32 - 1);
    s.ue(mb_h as u32 - 1);
    s.u(1, 1); // frame_mbs_only
    s.u(1, 1); // direct_8x8_inference
    // 4:2:0 crops in units of two samples
    let (crop_r, crop_b) = ((mb_w * 16 - w) / 2, (mb_h * 16 - h) / 2);
    if crop_r > 0 || crop_b > 0 {
        s.u(1, 1);
        s.ue(0);
        s.ue(crop_r as u32);
        s.ue(0);
        s.ue(crop_b as u32);
    } else {
        s.u(0, 1);
    }
    s.u(0, 1); // no VUI
    s.trailing();
    put_nal(&mut out, 0x67, &s.v);
    let mut p = BitW::default();
    p.ue(0); // pps id
    p.ue(0); // sps id
    p.u(0, 2); // CAVLC, no bottom field POC
    p.ue(0); // one slice group
    p.ue(0);
    p.ue(0); // one reference by default
    p.u(0, 3); // no weighted prediction
    p.se(0); // QP 26
    p.se(0);
    p.se(0); // no chroma QP offset
    p.u(0b100, 3); // deblocking control, no constrained intra, no redundant pictures
    p.trailing();
    put_nal(&mut out, 0x68, &p.v);
    let mut sl = BitW::default();
    sl.ue(0); // first_mb_in_slice
    sl.ue(7); // I slice, every slice of the picture I
    sl.ue(0); // pps id
    sl.u(0, 4); // frame_num
    sl.ue(0); // idr_pic_id
    sl.u(0, 2); // no_output_of_prior_pics, not long-term
    sl.se(0); // slice_qp_delta
    sl.ue(1); // deblocking off
    sl.v.reserve(mb_w * mb_h * 386);
    for _ in 0..mb_w * mb_h {
        sl.ue(25); // I_PCM
        sl.align();
        sl.v.extend(std::iter::repeat_n(128u8, 384));
    }
    sl.trailing();
    put_nal(&mut out, 0x65, &sl.v);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grey_start_picture_is_a_full_picture_of_the_asked_size() {
        let g = grey_idr(1920, 1080).unwrap();
        assert_eq!(sps_size(&g), Some((1920, 1080)));
        assert_eq!(codec_of(&g), Some(Codec::H264));
        assert!(is_key(&g, Codec::H264));
        assert_eq!(sps_size(&grey_idr(1832, 1032).unwrap()), Some((1832, 1032)));
        assert!(grey_idr(1921, 1080).is_none() && grey_idr(0, 2).is_none());
    }

    fn hex(s: &str) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1];
        v.extend((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()));
        v
    }

    #[test]
    fn reads_the_picture_size_from_real_sps() {
        // LiveView share stream (goggles' screen) and the drone's native stream
        assert_eq!(sps_size(&hex("67640034ac4d00f0044fcb3501010140000003004000001e03c70ca8")), Some((1920, 1080)));
        assert_eq!(
            sps_size(&hex("67640034ac4d00e6041f2cb350101014000003000400000300f03c70ca80")),
            Some((1832, 1032))
        );
        assert_eq!(sps_size(&[0, 0, 0, 1, 0x41, 0x9a]), None);
    }

    #[test]
    fn tells_h265_from_h264() {
        // an H.265 stream made like the drone's (x265, 1832x1032): VPS, SPS,
        // an IDR slice, a trailing picture
        let vps = hex("40010c01ffff01600000030090000003000003007bba0240");
        let sps = hex("42010101600000030090000003000003007ba003988010472cb96e92930bc05a020000030002000003007810");
        let mut au = [vps, sps.clone()].concat();
        assert_eq!(codec_of(&au), Some(Codec::H265));
        assert_eq!(sps_size(&sps), Some((1832, 1032)));
        au.extend(hex("2801ac44108d31b1"));
        assert!(is_key(&au, Codec::H265));
        assert!(!is_key(&hex("0201d00978832084"), Codec::H265));
        // the drone's H.264: SPS, then an IDR / a P slice
        let h264 = hex("67640034ac4d00e6041f2cb350101014000003000400000300f03c70ca80");
        assert_eq!(codec_of(&h264), Some(Codec::H264));
        assert!(is_key(&[h264.clone(), hex("6588")].concat(), Codec::H264));
        assert!(!is_key(&[hex("0605"), hex("619a")].concat(), Codec::H264));
        assert_eq!(codec_of(&hex("619a")), None);
    }

    #[test]
    fn h265_pictures_are_numbered_on_from_each_idr() {
        let nal = |h: [u8; 2], w: BitW| {
            let mut v = Vec::new();
            put_nal2(&mut v, h, &w.v);
            v
        };
        // an SPS: 4:2:0, 1920x1088 cropped to 1080, 8-bit picture order counts,
        // 32x32 coding tree blocks (2040 of them: 11-bit slice addresses)
        let mut sps = BitW::default();
        sps.u(0, 4);
        sps.u(0, 3);
        sps.u(1, 1);
        sps.u(0x01, 8);
        sps.u(0x6000_0000, 32);
        sps.u(0x9000_0000, 32);
        sps.u(0, 16);
        sps.u(150, 8);
        for v in [0, 1, 1920, 1088] {
            sps.ue(v);
        }
        sps.u(1, 1);
        for v in [0, 0, 0, 4, 0, 0, 4] {
            sps.ue(v);
        }
        sps.u(1, 1);
        for v in [1, 0, 0, 0, 2] {
            sps.ue(v);
        }
        sps.trailing();
        let mut pps = BitW::default();
        pps.ue(0);
        pps.ue(0);
        pps.u(0, 5);
        pps.trailing();
        // a slice header, then data the renumbering must leave alone
        let slice = |first: bool, idr: bool, poc: u32| {
            let mut s = BitW::default();
            s.u(first as u32, 1);
            if idr {
                s.u(0, 1);
            }
            s.ue(0);
            if !first {
                s.u(1020, 11);
            }
            s.ue(if idr { 2 } else { 1 });
            if !idr {
                s.u(poc, 8);
            }
            s.u(0, 16); // zeros: an escape to keep right
            s.u(0xa5, 8);
            s.trailing();
            s
        };
        let idr = [nal([0x42, 1], sps), nal([0x44, 1], pps), nal([0x28, 1], slice(true, true, 0))].concat();
        let p = |poc| [nal([0x02, 1], slice(true, false, poc)), nal([0x02, 1], slice(false, false, poc))].concat();
        // each slice's (picture order count, the data after it)
        let read = |au: &[u8]| -> Vec<(u32, u32)> {
            nals(au)
                .into_iter()
                .map(|n| {
                    let raw = unescape(&n[2..]);
                    let pos = poc_position(&raw, n[0] >> 1, 11, false, false, 0, false).unwrap();
                    let mut r = Bits { b: &raw, pos };
                    (r.u(8).unwrap(), r.u(24).unwrap())
                })
                .collect()
        };
        assert_eq!(sps_size(&idr), Some((1920, 1080)));
        let mut rn = PocRenumber::default();
        rn.learn(&idr);
        // an IDR has nothing to renumber
        assert!(rn.fix(&idr).is_none());
        // the drone's pictures step by two (0, 2, 4); numbered on they follow (1, 2)
        assert_eq!(read(&rn.fix(&p(2)).unwrap()), vec![(1, 0xa5), (1, 0xa5)]);
        assert_eq!(read(&rn.fix(&p(4)).unwrap()), vec![(2, 0xa5), (2, 0xa5)]);
        // a new IDR starts again from 0
        assert!(rn.fix(&idr).is_none());
        assert_eq!(read(&rn.fix(&p(40)).unwrap())[0], (1, 0xa5));
    }
}
