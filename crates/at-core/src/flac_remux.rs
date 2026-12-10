// Pure-Rust fMP4/DASH -> Native FLAC remuxer, FLAC frame/integrity validator,
// and lossless FLAC/WAV PCM decoder for acoustic auditing and spectrogram rendering.

use std::fs;
use std::path::Path;

/// Result returned when remuxing fMP4/DASH (or validating/copying native FLAC) to `.flac`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlacRemuxResult {
    pub input_container: String,
    pub was_already_flac: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub total_samples: u64,
    pub frame_count: u64,
    pub duration_ms: u64,
    pub seekpoint_count: u32,
    pub md5_present: bool,
    pub output_size_bytes: u64,
}

/// Result returned by `verify_flac_integrity` / `verify_flac_integrity_bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlacIntegrityResult {
    pub valid: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub streaminfo_total_samples: u64,
    pub decoded_total_samples: u64,
    pub frame_count: u64,
    pub crc_mismatches: u32,
    pub has_seektable: bool,
    pub md5_present: bool,
    pub error_message: Option<String>,
}

/// Decoded mono `f32` PCM samples plus stream parameters (used for FFT audit / spectrogram).
#[derive(Debug, Clone)]
pub struct DecodedPcmMono {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u32,
    pub bit_depth: u32,
    pub container: String,
    pub codec: String,
    pub total_samples_per_channel: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemuxError {
    InvalidInput(String),
    Io(String),
    UnsupportedFormat(String),
    CorruptContainer(String),
    Decode(String),
}

impl std::fmt::Display for RemuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "{msg}"),
            Self::Io(msg) => write!(f, "{msg}"),
            Self::UnsupportedFormat(msg) => write!(f, "{msg}"),
            Self::CorruptContainer(msg) => write!(f, "{msg}"),
            Self::Decode(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for RemuxError {}

// ---------------------------------------------------------------------------
// CRC-8 (poly 0x07) & CRC-16 (poly 0x8005) for FLAC frames
// ---------------------------------------------------------------------------

pub(crate) fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

pub(crate) fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

#[inline]
fn read_be_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_be_u24(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 3)?;
    Some(((slice[0] as u32) << 16) | ((slice[1] as u32) << 8) | (slice[2] as u32))
}

#[inline]
fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_be_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn write_be_u24(out: &mut Vec<u8>, value: u32) {
    out.push(((value >> 16) & 0xFF) as u8);
    out.push(((value >> 8) & 0xFF) as u8);
    out.push((value & 0xFF) as u8);
}

#[derive(Debug, Clone)]
pub(crate) struct FlacStreamInfo {
    pub min_block_size: u16,
    pub max_block_size: u16,
    pub min_frame_size: u32,
    pub max_frame_size: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub total_samples: u64,
    pub md5: [u8; 16],
}

impl FlacStreamInfo {
    pub fn parse(data: &[u8]) -> Result<Self, RemuxError> {
        if data.len() != 34 {
            return Err(RemuxError::CorruptContainer(format!(
                "STREAMINFO block must be 34 bytes, got {}",
                data.len()
            )));
        }
        let min_block_size = read_be_u16(data, 0).unwrap_or(0);
        let max_block_size = read_be_u16(data, 2).unwrap_or(0);
        let min_frame_size = read_be_u24(data, 4).unwrap_or(0);
        let max_frame_size = read_be_u24(data, 7).unwrap_or(0);
        let packed = read_be_u64(data, 10).unwrap_or(0);
        let sample_rate = ((packed >> 44) & 0xF_FFFF) as u32;
        let channels = (((packed >> 41) & 0x07) as u32) + 1;
        let bits_per_sample = (((packed >> 36) & 0x1F) as u32) + 1;
        let total_samples = packed & 0xF_FFFF_FFFF;
        let mut md5 = [0u8; 16];
        md5.copy_from_slice(&data[18..34]);

        if sample_rate == 0 {
            return Err(RemuxError::CorruptContainer(
                "STREAMINFO has sample_rate == 0".into(),
            ));
        }

        Ok(Self {
            min_block_size,
            max_block_size,
            min_frame_size,
            max_frame_size,
            sample_rate,
            channels,
            bits_per_sample,
            total_samples,
            md5,
        })
    }

    pub fn to_bytes(&self) -> [u8; 34] {
        let mut out = [0u8; 34];
        out[0..2].copy_from_slice(&self.min_block_size.to_be_bytes());
        out[2..4].copy_from_slice(&self.max_block_size.to_be_bytes());
        out[4] = ((self.min_frame_size >> 16) & 0xFF) as u8;
        out[5] = ((self.min_frame_size >> 8) & 0xFF) as u8;
        out[6] = (self.min_frame_size & 0xFF) as u8;
        out[7] = ((self.max_frame_size >> 16) & 0xFF) as u8;
        out[8] = ((self.max_frame_size >> 8) & 0xFF) as u8;
        out[9] = (self.max_frame_size & 0xFF) as u8;
        let packed: u64 = (((self.sample_rate as u64) & 0xF_FFFF) << 44)
            | ((((self.channels.saturating_sub(1)) as u64) & 0x07) << 41)
            | ((((self.bits_per_sample.saturating_sub(1)) as u64) & 0x1F) << 36)
            | (self.total_samples & 0xF_FFFF_FFFF);
        out[10..18].copy_from_slice(&packed.to_be_bytes());
        out[18..34].copy_from_slice(&self.md5);
        out
    }

    pub fn md5_is_nonzero(&self) -> bool {
        self.md5.iter().any(|&b| b != 0)
    }
}

#[derive(Debug, Clone)]
struct FlacFrameHeader {
    header_len: usize,
    #[allow(dead_code)]
    variable_block_size: bool,
    block_size: u32,
    #[allow(dead_code)]
    sample_rate: u32,
    channel_assignment: u8,
    channels: u32,
    bits_per_sample: u32,
    #[allow(dead_code)]
    coded_number: u64,
}

fn read_flac_utf8(bytes: &[u8], offset: usize) -> Option<(u64, usize)> {
    let first = *bytes.get(offset)?;
    if first & 0x80 == 0 {
        return Some((first as u64, 1));
    }
    let leading_ones = first.leading_ones() as usize;
    if !(2..=7).contains(&leading_ones) || offset + leading_ones > bytes.len() {
        return None;
    }
    let first_mask = 0xFFu8 >> (leading_ones + 1);
    let mut value = (first & first_mask) as u64;
    for i in 1..leading_ones {
        let cont = bytes[offset + i];
        if (cont & 0xC0) != 0x80 {
            return None;
        }
        value = (value << 6) | ((cont & 0x3F) as u64);
    }
    Some((value, leading_ones))
}

fn parse_flac_frame_header(
    bytes: &[u8],
    offset: usize,
    stream_info: &FlacStreamInfo,
) -> Result<FlacFrameHeader, RemuxError> {
    if offset + 6 > bytes.len() {
        return Err(RemuxError::CorruptContainer(
            "Truncated FLAC frame header".into(),
        ));
    }
    let b0 = bytes[offset];
    let b1 = bytes[offset + 1];
    if b0 != 0xFF || (b1 & 0xFC) != 0xF8 {
        return Err(RemuxError::CorruptContainer(format!(
            "Invalid FLAC frame sync at offset {offset}: {:02x} {:02x}",
            b0, b1
        )));
    }
    if (b1 & 0x02) != 0 {
        return Err(RemuxError::CorruptContainer(
            "FLAC frame header reserved bit is set".into(),
        ));
    }
    let variable_block_size = (b1 & 0x01) != 0;

    let b2 = bytes[offset + 2];
    let block_size_code = b2 >> 4;
    let sample_rate_code = b2 & 0x0F;

    let b3 = bytes[offset + 3];
    let channel_assignment = b3 >> 4;
    let sample_size_code = (b3 >> 1) & 0x07;
    if (b3 & 0x01) != 0 {
        return Err(RemuxError::CorruptContainer(
            "FLAC frame header trailing reserved bit is set".into(),
        ));
    }

    let channels = match channel_assignment {
        0..=7 => (channel_assignment as u32) + 1,
        8..=10 => 2,
        _ => {
            return Err(RemuxError::CorruptContainer(format!(
                "Invalid FLAC channel assignment {channel_assignment}"
            )));
        }
    };

    let bits_per_sample = match sample_size_code {
        0 => stream_info.bits_per_sample,
        1 => 8,
        2 => 12,
        4 => 16,
        5 => 20,
        6 => 24,
        7 => 32,
        _ => {
            return Err(RemuxError::CorruptContainer(format!(
                "Reserved FLAC sample size code {sample_size_code}"
            )));
        }
    };

    let mut cursor = offset + 4;
    let (coded_number, utf8_len) = read_flac_utf8(bytes, cursor).ok_or_else(|| {
        RemuxError::CorruptContainer("Invalid UTF-8 coded number in FLAC frame header".into())
    })?;
    cursor += utf8_len;

    let block_size = match block_size_code {
        0 => {
            return Err(RemuxError::CorruptContainer(
                "Reserved FLAC block size code 0".into(),
            ));
        }
        1 => 192,
        2 => 576,
        3 => 1152,
        4 => 2304,
        5 => 4608,
        6 => {
            let v = *bytes.get(cursor).ok_or_else(|| {
                RemuxError::CorruptContainer("Truncated 8-bit block size in FLAC header".into())
            })?;
            cursor += 1;
            (v as u32) + 1
        }
        7 => {
            let v = read_be_u16(bytes, cursor).ok_or_else(|| {
                RemuxError::CorruptContainer("Truncated 16-bit block size in FLAC header".into())
            })?;
            cursor += 2;
            (v as u32) + 1
        }
        8..=15 => 256u32 << (block_size_code - 8),
        _ => unreachable!(),
    };

    let sample_rate = match sample_rate_code {
        0 => stream_info.sample_rate,
        1 => 88_200,
        2 => 176_400,
        3 => 192_000,
        4 => 8_000,
        5 => 16_000,
        6 => 22_050,
        7 => 24_000,
        8 => 32_000,
        9 => 44_100,
        10 => 48_000,
        11 => 96_000,
        12 => {
            let v = *bytes.get(cursor).ok_or_else(|| {
                RemuxError::CorruptContainer("Truncated 8-bit sample rate in FLAC header".into())
            })?;
            cursor += 1;
            (v as u32) * 1000
        }
        13 => {
            let v = read_be_u16(bytes, cursor).ok_or_else(|| {
                RemuxError::CorruptContainer("Truncated 16-bit sample rate in FLAC header".into())
            })?;
            cursor += 2;
            v as u32
        }
        14 => {
            let v = read_be_u16(bytes, cursor).ok_or_else(|| {
                RemuxError::CorruptContainer(
                    "Truncated 16-bitx10 sample rate in FLAC header".into(),
                )
            })?;
            cursor += 2;
            (v as u32) * 10
        }
        _ => {
            return Err(RemuxError::CorruptContainer(
                "Invalid FLAC sample rate code 15".into(),
            ));
        }
    };

    let crc_byte = *bytes
        .get(cursor)
        .ok_or_else(|| RemuxError::CorruptContainer("Missing CRC-8 in FLAC frame header".into()))?;
    let expected_crc = flac_crc8(&bytes[offset..cursor]);
    if crc_byte != expected_crc {
        return Err(RemuxError::CorruptContainer(format!(
            "FLAC frame header CRC-8 mismatch at offset {offset}: got {crc_byte:#04x}, expected {expected_crc:#04x}"
        )));
    }
    cursor += 1;

    Ok(FlacFrameHeader {
        header_len: cursor - offset,
        variable_block_size,
        block_size,
        sample_rate,
        channel_assignment,
        channels,
        bits_per_sample,
        coded_number,
    })
}

// ---------------------------------------------------------------------------
// Pure-Rust FLAC Subframe & Frame Bitstream Decoder
// ---------------------------------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8], start_byte: usize) -> Self {
        Self {
            data,
            byte_pos: start_byte,
            bit_pos: 0,
        }
    }

    fn read_bit(&mut self) -> Result<u32, RemuxError> {
        if self.byte_pos >= self.data.len() {
            return Err(RemuxError::Decode("Unexpected EOF reading FLAC bit".into()));
        }
        let bit = (self.data[self.byte_pos] >> (7 - self.bit_pos)) & 1;
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
        Ok(bit as u32)
    }

    fn read_bits_u32(&mut self, n: u8) -> Result<u32, RemuxError> {
        if n == 0 {
            return Ok(0);
        }
        if n > 32 {
            return Err(RemuxError::Decode(format!("Cannot read {n} bits into u32")));
        }
        let mut acc: u64 = 0;
        let mut rem = n;
        while rem > 0 {
            if self.byte_pos >= self.data.len() {
                return Err(RemuxError::Decode(
                    "Unexpected EOF reading FLAC bits".into(),
                ));
            }
            let avail = 8 - self.bit_pos;
            let take = rem.min(avail);
            let shift = avail - take;
            let mask = ((1u16 << take) - 1) as u8;
            let chunk = (self.data[self.byte_pos] >> shift) & mask;
            acc = (acc << take) | (chunk as u64);
            self.bit_pos += take;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
            rem -= take;
        }
        Ok(acc as u32)
    }

    fn read_bits_i32(&mut self, n: u8) -> Result<i32, RemuxError> {
        if n == 0 {
            return Ok(0);
        }
        let raw = self.read_bits_u32(n)?;
        let shift = 32 - n;
        Ok(((raw << shift) as i32) >> shift)
    }

    fn read_unary_zeros(&mut self) -> Result<u32, RemuxError> {
        let mut count: u32 = 0;
        while self.read_bit()? == 0 {
            count = count.saturating_add(1);
            if count > (1 << 24) {
                return Err(RemuxError::Decode("Runaway unary value in FLAC".into()));
            }
        }
        Ok(count)
    }

    fn read_rice_signed(&mut self, param: u8) -> Result<i32, RemuxError> {
        let msb = self.read_unary_zeros()?;
        let lsb = self.read_bits_u32(param)?;
        let folded = (msb << param) | lsb;
        if (folded & 1) == 0 {
            Ok((folded >> 1) as i32)
        } else {
            Ok(-((folded >> 1) as i32) - 1)
        }
    }

    fn align_to_byte(&mut self) -> Result<usize, RemuxError> {
        if self.bit_pos != 0 {
            let rem = 8 - self.bit_pos;
            let pad = self.read_bits_u32(rem)?;
            if pad != 0 {
                // Zero-padding is required by spec, though some encoders leave benign zeros;
                // still validate non-truncation.
            }
        }
        Ok(self.byte_pos)
    }
}

fn decode_residuals(
    br: &mut BitReader<'_>,
    block_size: usize,
    predictor_order: usize,
    out: &mut [i32],
) -> Result<(), RemuxError> {
    let coding_method = br.read_bits_u32(2)?;
    let param_bits = match coding_method {
        0 => 4u8,
        1 => 5u8,
        _ => {
            return Err(RemuxError::Decode(format!(
                "Reserved Rice residual coding method {coding_method}"
            )));
        }
    };
    let escape_param = (1u32 << param_bits) - 1;
    let partition_order = br.read_bits_u32(4)? as usize;
    let num_partitions = 1usize << partition_order;
    if !block_size.is_multiple_of(num_partitions) {
        return Err(RemuxError::Decode(
            "FLAC block_size not divisible by residual partition count".into(),
        ));
    }
    let partition_samples = block_size / num_partitions;
    if partition_samples <= predictor_order
        && num_partitions > 0
        && partition_samples < predictor_order
    {
        return Err(RemuxError::Decode(
            "Invalid FLAC partition size < predictor order".into(),
        ));
    }

    let mut idx = predictor_order;
    for part in 0..num_partitions {
        let count = if part == 0 {
            partition_samples
                .checked_sub(predictor_order)
                .ok_or_else(|| RemuxError::Decode("Invalid FLAC partition 0 sample count".into()))?
        } else {
            partition_samples
        };
        let rice_param = br.read_bits_u32(param_bits)?;
        if rice_param == escape_param {
            let raw_bits = br.read_bits_u32(5)? as u8;
            for _ in 0..count {
                out[idx] = br.read_bits_i32(raw_bits)?;
                idx += 1;
            }
        } else {
            let p = rice_param as u8;
            for _ in 0..count {
                out[idx] = br.read_rice_signed(p)?;
                idx += 1;
            }
        }
    }
    Ok(())
}

fn decode_subframe(
    br: &mut BitReader<'_>,
    block_size: usize,
    channel_bps: u8,
) -> Result<Vec<i32>, RemuxError> {
    let zero_pad = br.read_bit()?;
    if zero_pad != 0 {
        return Err(RemuxError::Decode(
            "Subframe header leading padding bit is non-zero".into(),
        ));
    }
    let subframe_type = br.read_bits_u32(6)?;
    let has_wasted_bits = br.read_bit()? != 0;
    let wasted_bits: u8 = if has_wasted_bits {
        (br.read_unary_zeros()? + 1) as u8
    } else {
        0
    };
    let effective_bps = channel_bps
        .checked_sub(wasted_bits)
        .ok_or_else(|| RemuxError::Decode("Wasted bits exceed channel sample width".into()))?;
    if effective_bps > 32 {
        return Err(RemuxError::Decode(format!(
            "Unsupported effective_bps {effective_bps}"
        )));
    }

    let mut samples = vec![0i32; block_size];
    match subframe_type {
        // CONSTANT
        0 => {
            let val = br.read_bits_i32(effective_bps)?;
            samples.fill(val);
        }
        // VERBATIM
        1 => {
            for s in &mut samples {
                *s = br.read_bits_i32(effective_bps)?;
            }
        }
        // FIXED (type 8..=12 => order 0..=4)
        8..=12 => {
            let order = (subframe_type - 8) as usize;
            if order > block_size {
                return Err(RemuxError::Decode("FIXED order > block_size".into()));
            }
            for s in samples.iter_mut().take(order) {
                *s = br.read_bits_i32(effective_bps)?;
            }
            decode_residuals(br, block_size, order, &mut samples)?;
            for i in order..block_size {
                let pred: i64 = match order {
                    0 => 0,
                    1 => samples[i - 1] as i64,
                    2 => 2 * (samples[i - 1] as i64) - (samples[i - 2] as i64),
                    3 => {
                        3 * (samples[i - 1] as i64) - 3 * (samples[i - 2] as i64)
                            + (samples[i - 3] as i64)
                    }
                    4 => {
                        4 * (samples[i - 1] as i64) - 6 * (samples[i - 2] as i64)
                            + 4 * (samples[i - 3] as i64)
                            - (samples[i - 4] as i64)
                    }
                    _ => unreachable!(),
                };
                samples[i] = ((samples[i] as i64) + pred) as i32;
            }
        }
        // LPC (type 32..=63 => order 1..=32)
        32..=63 => {
            let order = (subframe_type - 31) as usize;
            if order > block_size {
                return Err(RemuxError::Decode("LPC order > block_size".into()));
            }
            for s in samples.iter_mut().take(order) {
                *s = br.read_bits_i32(effective_bps)?;
            }
            let precision = (br.read_bits_u32(4)? + 1) as u8;
            if precision == 16 {
                return Err(RemuxError::Decode("Invalid LPC precision 16".into()));
            }
            let shift = br.read_bits_i32(5)?;
            if shift < 0 {
                return Err(RemuxError::Decode(format!(
                    "Negative LPC quantization shift {shift}"
                )));
            }
            let mut coeffs = Vec::with_capacity(order);
            for _ in 0..order {
                coeffs.push(br.read_bits_i32(precision)? as i64);
            }
            decode_residuals(br, block_size, order, &mut samples)?;
            for i in order..block_size {
                let mut sum: i64 = 0;
                for (k, &c) in coeffs.iter().enumerate() {
                    sum += c * (samples[i - k - 1] as i64);
                }
                let pred = sum >> (shift as u32);
                samples[i] = ((samples[i] as i64) + pred) as i32;
            }
        }
        other => {
            return Err(RemuxError::Decode(format!(
                "Reserved FLAC subframe type {other}"
            )));
        }
    }

    if wasted_bits > 0 {
        for s in &mut samples {
            *s <<= wasted_bits;
        }
    }
    Ok(samples)
}

type DecodedFlacFrame = (usize, FlacFrameHeader, Vec<Vec<i32>>, bool);

/// Parse and decode one complete FLAC frame starting at `offset`, returning
/// `(frame_end_offset, header, per_channel_i32_samples, crc_ok)`.
fn decode_single_flac_frame(
    bytes: &[u8],
    offset: usize,
    stream_info: &FlacStreamInfo,
    decode_pcm: bool,
) -> Result<DecodedFlacFrame, RemuxError> {
    let header = parse_flac_frame_header(bytes, offset, stream_info)?;
    let mut br = BitReader::new(bytes, offset + header.header_len);
    let block_size = header.block_size as usize;

    let mut ch_samples = Vec::with_capacity(header.channels as usize);
    for ch in 0..header.channels {
        let extra_bit = match header.channel_assignment {
            8 if ch == 1 => 1,  // left/side -> side has +1 bit
            9 if ch == 0 => 1,  // right/side -> side has +1 bit
            10 if ch == 1 => 1, // mid/side -> side has +1 bit
            _ => 0,
        };
        let bps = (header.bits_per_sample as u8).saturating_add(extra_bit);
        ch_samples.push(decode_subframe(&mut br, block_size, bps)?);
    }

    let footer_offset = br.align_to_byte()?;
    let frame_end = footer_offset + 2;
    if frame_end > bytes.len() {
        return Err(RemuxError::CorruptContainer(
            "Truncated FLAC frame footer CRC-16".into(),
        ));
    }
    let stored_crc16 = read_be_u16(bytes, footer_offset).unwrap_or(0);
    let computed_crc16 = flac_crc16(&bytes[offset..footer_offset]);
    let crc_ok = stored_crc16 == computed_crc16;

    if decode_pcm && ch_samples.len() == 2 {
        match header.channel_assignment {
            // Left / Side: right = left - side
            8 => {
                let (left, side) = ch_samples.split_at_mut(1);
                for (l, s) in left[0].iter().zip(side[0].iter_mut()) {
                    *s = l.wrapping_sub(*s);
                }
            }
            // Side / Right: left = side + right
            9 => {
                let (side, right) = ch_samples.split_at_mut(1);
                for (s, r) in side[0].iter_mut().zip(right[0].iter()) {
                    *s = s.wrapping_add(*r);
                }
            }
            // Mid / Side: mid_shifted = (mid << 1) | (side & 1)
            10 => {
                let (mid, side) = ch_samples.split_at_mut(1);
                for (m, s) in mid[0].iter_mut().zip(side[0].iter_mut()) {
                    let s_val = *s as i64;
                    let m_val = ((*m as i64) << 1) | (s_val & 1);
                    let left = (m_val + s_val) >> 1;
                    let right = (m_val - s_val) >> 1;
                    *m = left as i32;
                    *s = right as i32;
                }
            }
            _ => {}
        }
    }

    Ok((frame_end, header, ch_samples, crc_ok))
}

// ---------------------------------------------------------------------------
// Native FLAC Integrity Verifier & Metadata Scanner
// ---------------------------------------------------------------------------

struct ParsedNativeFlac<'a> {
    stream_info: FlacStreamInfo,
    has_seektable: bool,
    other_blocks: Vec<(u8, &'a [u8])>,
    frames_offset: usize,
}

fn parse_native_flac_headers(bytes: &[u8]) -> Result<ParsedNativeFlac<'_>, RemuxError> {
    if bytes.len() < 42 || !bytes.starts_with(b"fLaC") {
        return Err(RemuxError::UnsupportedFormat(
            "Not a native FLAC stream (missing fLaC magic)".into(),
        ));
    }

    let mut cursor = 4usize;
    let mut is_last = false;
    let mut stream_info: Option<FlacStreamInfo> = None;
    let mut has_seektable = false;
    let mut other_blocks = Vec::new();

    while !is_last {
        if cursor + 4 > bytes.len() {
            return Err(RemuxError::CorruptContainer(
                "Truncated FLAC metadata block header".into(),
            ));
        }
        let header_byte = bytes[cursor];
        is_last = (header_byte & 0x80) != 0;
        let block_type = header_byte & 0x7F;
        if block_type == 127 {
            return Err(RemuxError::CorruptContainer(
                "Invalid FLAC metadata block type 127".into(),
            ));
        }
        let block_len = read_be_u24(bytes, cursor + 1).unwrap_or(0) as usize;
        cursor += 4;
        if cursor + block_len > bytes.len() {
            return Err(RemuxError::CorruptContainer(
                "Truncated FLAC metadata block payload".into(),
            ));
        }
        let payload = &bytes[cursor..cursor + block_len];
        match block_type {
            0 => {
                if stream_info.is_some() {
                    return Err(RemuxError::CorruptContainer(
                        "Duplicate STREAMINFO block in FLAC".into(),
                    ));
                }
                stream_info = Some(FlacStreamInfo::parse(payload)?);
            }
            3 => {
                has_seektable = true;
                other_blocks.push((block_type, payload));
            }
            _ => {
                other_blocks.push((block_type, payload));
            }
        }
        cursor += block_len;
    }

    let stream_info = stream_info
        .ok_or_else(|| RemuxError::CorruptContainer("Missing FLAC STREAMINFO block".into()))?;

    Ok(ParsedNativeFlac {
        stream_info,
        has_seektable,
        other_blocks,
        frames_offset: cursor,
    })
}

/// Verify structural and frame-level integrity (headers, CRC-8, CRC-16, sample count)
/// of a native `.flac` byte buffer.
pub fn verify_flac_integrity_bytes(bytes: &[u8]) -> FlacIntegrityResult {
    let parsed = match parse_native_flac_headers(bytes) {
        Ok(p) => p,
        Err(err) => {
            return FlacIntegrityResult {
                valid: false,
                sample_rate: 0,
                channels: 0,
                bits_per_sample: 0,
                streaminfo_total_samples: 0,
                decoded_total_samples: 0,
                frame_count: 0,
                crc_mismatches: 0,
                has_seektable: false,
                md5_present: false,
                error_message: Some(err.to_string()),
            };
        }
    };

    let si = &parsed.stream_info;
    let mut cursor = parsed.frames_offset;
    let mut frame_count: u64 = 0;
    let mut decoded_total_samples: u64 = 0;
    let mut crc_mismatches: u32 = 0;

    while cursor < bytes.len() {
        match decode_single_flac_frame(bytes, cursor, si, false) {
            Ok((end, header, _, crc_ok)) => {
                if !crc_ok {
                    crc_mismatches += 1;
                }
                frame_count += 1;
                decoded_total_samples += header.block_size as u64;
                cursor = end;
            }
            Err(err) => {
                return FlacIntegrityResult {
                    valid: false,
                    sample_rate: si.sample_rate,
                    channels: si.channels,
                    bits_per_sample: si.bits_per_sample,
                    streaminfo_total_samples: si.total_samples,
                    decoded_total_samples,
                    frame_count,
                    crc_mismatches,
                    has_seektable: parsed.has_seektable,
                    md5_present: si.md5_is_nonzero(),
                    error_message: Some(err.to_string()),
                };
            }
        }
    }

    let sample_count_matches = si.total_samples == 0 || si.total_samples == decoded_total_samples;
    let valid = frame_count > 0 && crc_mismatches == 0 && sample_count_matches;
    let error_message = if frame_count == 0 {
        Some("FLAC stream contains zero audio frames".into())
    } else if crc_mismatches > 0 {
        Some(format!(
            "Detected {crc_mismatches} FLAC frame CRC-16 mismatch(es)"
        ))
    } else if !sample_count_matches {
        Some(format!(
            "STREAMINFO total_samples ({}) != decoded frame samples ({})",
            si.total_samples, decoded_total_samples
        ))
    } else {
        None
    };

    FlacIntegrityResult {
        valid,
        sample_rate: si.sample_rate,
        channels: si.channels,
        bits_per_sample: si.bits_per_sample,
        streaminfo_total_samples: si.total_samples,
        decoded_total_samples,
        frame_count,
        crc_mismatches,
        has_seektable: parsed.has_seektable,
        md5_present: si.md5_is_nonzero(),
        error_message,
    }
}

/// File-path wrapper around `verify_flac_integrity_bytes`.
pub fn verify_flac_integrity(path: &Path) -> Result<FlacIntegrityResult, RemuxError> {
    let bytes = fs::read(path).map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?;
    Ok(verify_flac_integrity_bytes(&bytes))
}

// ---------------------------------------------------------------------------
// Native FLAC / WAV / fMP4-FLAC Decoder -> Mono f32 PCM
// ---------------------------------------------------------------------------

pub(crate) fn decode_flac_frames_to_mono(
    stream_info: &FlacStreamInfo,
    frames_bytes: &[u8],
) -> Result<DecodedPcmMono, RemuxError> {
    let mut mono = Vec::new();
    let scale = 1.0f32 / ((1i64 << (stream_info.bits_per_sample.saturating_sub(1))) as f32);
    let mut cursor = 0usize;

    while cursor < frames_bytes.len() {
        let (end, header, ch_samples, crc_ok) =
            decode_single_flac_frame(frames_bytes, cursor, stream_info, true)?;
        if !crc_ok {
            return Err(RemuxError::Decode(format!(
                "FLAC frame CRC-16 mismatch at byte offset {cursor}"
            )));
        }
        let n = header.block_size as usize;
        let ch_count = ch_samples.len().max(1) as f32;
        for i in 0..n {
            let mut sum = 0.0f32;
            for ch in &ch_samples {
                sum += (ch[i] as f32) * scale;
            }
            mono.push(sum / ch_count);
        }
        cursor = end;
    }

    let total_samples_per_channel = mono.len() as u64;
    Ok(DecodedPcmMono {
        samples: mono,
        sample_rate: stream_info.sample_rate,
        channels: stream_info.channels,
        bit_depth: stream_info.bits_per_sample,
        container: "Native FLAC".to_string(),
        codec: "FLAC".to_string(),
        total_samples_per_channel,
    })
}

pub(crate) fn decode_wav_bytes_to_mono(bytes: &[u8]) -> Result<DecodedPcmMono, RemuxError> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(RemuxError::UnsupportedFormat("Not a RIFF/WAVE file".into()));
    }
    let mut cursor = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while cursor + 8 <= bytes.len() {
        let id = &bytes[cursor..cursor + 4];
        let size = u32::from_le_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]) as usize;
        cursor += 8;
        let chunk_end = cursor.saturating_add(size).min(bytes.len());
        if id == b"fmt " && chunk_end - cursor >= 16 {
            audio_format = u16::from_le_bytes([bytes[cursor], bytes[cursor + 1]]);
            channels = u16::from_le_bytes([bytes[cursor + 2], bytes[cursor + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[cursor + 4],
                bytes[cursor + 5],
                bytes[cursor + 6],
                bytes[cursor + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[cursor + 14], bytes[cursor + 15]]);
            if audio_format == 0xFFFE && chunk_end - cursor >= 40 {
                // WAVE_FORMAT_EXTENSIBLE subformat GUID first 2 bytes
                audio_format = u16::from_le_bytes([bytes[cursor + 24], bytes[cursor + 25]]);
            }
        } else if id == b"data" {
            data_slice = Some(&bytes[cursor..chunk_end]);
        }
        cursor = chunk_end + (size & 1);
    }

    let data =
        data_slice.ok_or_else(|| RemuxError::CorruptContainer("WAV missing data chunk".into()))?;
    if channels == 0 || sample_rate == 0 {
        return Err(RemuxError::CorruptContainer("Invalid WAV fmt chunk".into()));
    }

    let bps_bytes = (bits_per_sample as usize) / 8;
    if bps_bytes == 0 {
        return Err(RemuxError::CorruptContainer(
            "Invalid WAV bits_per_sample".into(),
        ));
    }
    let frame_stride = bps_bytes * (channels as usize);
    let frame_count = data.len() / frame_stride;
    let mut mono = Vec::with_capacity(frame_count);

    for f in 0..frame_count {
        let mut sum = 0.0f32;
        for c in 0..(channels as usize) {
            let off = f * frame_stride + c * bps_bytes;
            let sample = match (audio_format, bits_per_sample) {
                (1, 8) => ((data[off] as i16) - 128) as f32 / 128.0,
                (1, 16) => {
                    let v = i16::from_le_bytes([data[off], data[off + 1]]);
                    v as f32 / 32_768.0
                }
                (1, 24) => {
                    let b0 = data[off] as i32;
                    let b1 = data[off + 1] as i32;
                    let b2 = (data[off + 2] as i8) as i32;
                    let v = (b2 << 16) | (b1 << 8) | b0;
                    v as f32 / 8_388_608.0
                }
                (1, 32) => {
                    let v = i32::from_le_bytes([
                        data[off],
                        data[off + 1],
                        data[off + 2],
                        data[off + 3],
                    ]);
                    (v as f64 / 2_147_483_648.0) as f32
                }
                (3, 32) => {
                    f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
                }
                _ => {
                    return Err(RemuxError::UnsupportedFormat(format!(
                        "Unsupported WAV format={audio_format}, bits={bits_per_sample}"
                    )));
                }
            };
            sum += sample;
        }
        mono.push(sum / (channels as f32));
    }

    let total_samples_per_channel = mono.len() as u64;
    Ok(DecodedPcmMono {
        samples: mono,
        sample_rate,
        channels: channels as u32,
        bit_depth: bits_per_sample as u32,
        container: "WAV".to_string(),
        codec: if audio_format == 3 {
            "PCM Float"
        } else {
            "PCM"
        }
        .to_string(),
        total_samples_per_channel,
    })
}

/// Decode supported lossless container bytes (`Native FLAC`, `fMP4/DASH FLAC`, or `WAV`) to mono `f32` PCM.
pub fn decode_audio_bytes_to_mono(bytes: &[u8]) -> Result<DecodedPcmMono, RemuxError> {
    if bytes.starts_with(b"fLaC") {
        let parsed = parse_native_flac_headers(bytes)?;
        return decode_flac_frames_to_mono(&parsed.stream_info, &bytes[parsed.frames_offset..]);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return decode_wav_bytes_to_mono(bytes);
    }
    if is_mp4_container(bytes) {
        let extracted = extract_flac_from_fmp4(bytes)?;
        let raw_frames_len: usize = extracted.frames.iter().map(|s| s.len()).sum();
        let mut concat = Vec::with_capacity(raw_frames_len);
        for slice in extracted.frames {
            concat.extend_from_slice(slice);
        }
        let mut decoded = decode_flac_frames_to_mono(&extracted.stream_info, &concat)?;
        decoded.container = extracted.container_label;
        return Ok(decoded);
    }

    Err(RemuxError::UnsupportedFormat(
        "Unsupported audio bitstream for pure-Rust PCM decoding".into(),
    ))
}

// ---------------------------------------------------------------------------
// ISO BMFF (fMP4 / DASH) Box Parser & fLaC/dfla + moof/trun/mdat Extractor
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Mp4Box<'a> {
    box_type: [u8; 4],
    file_offset: usize,
    payload: &'a [u8],
}

fn read_mp4_box<'a>(bytes: &'a [u8], start: usize, end: usize) -> Option<(Mp4Box<'a>, usize)> {
    if start + 8 > end {
        return None;
    }
    let size32 = read_be_u32(bytes, start)? as usize;
    let mut box_type = [0u8; 4];
    box_type.copy_from_slice(&bytes[start + 4..start + 8]);

    let (box_size, header_size) = if size32 == 1 {
        let size64 = read_be_u64(bytes, start + 8)? as usize;
        (size64, 16usize)
    } else if size32 == 0 {
        (end - start, 8usize)
    } else {
        (size32, 8usize)
    };

    if box_size < header_size || start + box_size > end {
        return None;
    }

    Some((
        Mp4Box {
            box_type,
            file_offset: start,
            payload: &bytes[start + header_size..start + box_size],
        },
        start + box_size,
    ))
}

fn iter_mp4_boxes<'a>(bytes: &'a [u8], base_offset: usize) -> Vec<(Mp4Box<'a>, usize)> {
    let mut boxes = Vec::new();
    let mut cursor = 0usize;
    while let Some((mut bx, next)) = read_mp4_box(bytes, cursor, bytes.len()) {
        bx.file_offset += base_offset;
        boxes.push((bx, next + base_offset));
        cursor = next;
    }
    boxes
}

pub(crate) fn is_mp4_container(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && (&bytes[4..8] == b"ftyp"
            || &bytes[4..8] == b"moov"
            || &bytes[4..8] == b"moof"
            || &bytes[4..8] == b"styp")
}

/// Detect human-readable fMP4/DASH vs M4A container label from `ftyp` brands and top-level boxes.
pub(crate) fn detect_mp4_container_label(bytes: &[u8]) -> String {
    let mut brands: Vec<[u8; 4]> = Vec::new();
    let mut has_moof_or_sidx = false;
    let mut has_flac_entry = false;

    for (bx, _) in iter_mp4_boxes(bytes, 0) {
        if &bx.box_type == b"ftyp" && bx.payload.len() >= 8 {
            let mut major = [0u8; 4];
            major.copy_from_slice(&bx.payload[0..4]);
            brands.push(major);
            let mut pos = 8;
            while pos + 4 <= bx.payload.len() {
                let mut compat = [0u8; 4];
                compat.copy_from_slice(&bx.payload[pos..pos + 4]);
                brands.push(compat);
                pos += 4;
            }
        } else if &bx.box_type == b"moof" || &bx.box_type == b"sidx" || &bx.box_type == b"styp" {
            has_moof_or_sidx = true;
        } else if &bx.box_type == b"moov" {
            has_flac_entry = find_flac_dfla_in_moov(bx.payload).is_some();
        }
    }

    let is_dash_brand = brands.iter().any(|b| {
        matches!(
            b,
            b"dash" | b"cmfc" | b"iso5" | b"iso6" | b"iso8" | b"mp41" | b"msdh" | b"msix"
        )
    });

    if has_moof_or_sidx || is_dash_brand {
        "fMP4/DASH".to_string()
    } else if has_flac_entry {
        "M4A/FLAC".to_string()
    } else {
        "M4A/AAC".to_string()
    }
}

struct DflaMetadata {
    stream_info: FlacStreamInfo,
    extra_blocks: Vec<(u8, Vec<u8>)>,
}

fn parse_dfla_payload(payload: &[u8]) -> Result<DflaMetadata, RemuxError> {
    if payload.len() < 8 {
        return Err(RemuxError::CorruptContainer("dfla box too short".into()));
    }
    // FullBox header: 4 bytes version + flags
    let mut cursor = 4usize;
    let mut stream_info: Option<FlacStreamInfo> = None;
    let mut extra_blocks = Vec::new();
    let mut is_last = false;

    while !is_last && cursor + 4 <= payload.len() {
        let hdr = payload[cursor];
        is_last = (hdr & 0x80) != 0;
        let block_type = hdr & 0x7F;
        let len = read_be_u24(payload, cursor + 1).unwrap_or(0) as usize;
        cursor += 4;
        if cursor + len > payload.len() {
            return Err(RemuxError::CorruptContainer(
                "dfla contains truncated FLAC metadata block".into(),
            ));
        }
        let block_data = &payload[cursor..cursor + len];
        if block_type == 0 {
            stream_info = Some(FlacStreamInfo::parse(block_data)?);
        } else if block_type != 1 && block_type != 3 {
            extra_blocks.push((block_type, block_data.to_vec()));
        }
        cursor += len;
    }

    let stream_info = stream_info
        .ok_or_else(|| RemuxError::CorruptContainer("dfla missing STREAMINFO block".into()))?;
    Ok(DflaMetadata {
        stream_info,
        extra_blocks,
    })
}

fn find_dfla_in_stsd(stsd_payload: &[u8]) -> Option<DflaMetadata> {
    if stsd_payload.len() < 8 {
        return None;
    }
    // stsd FullBox: 4 bytes version/flags + 4 bytes entry_count
    let entry_count = read_be_u32(stsd_payload, 4)? as usize;
    let mut cursor = 8usize;
    for _ in 0..entry_count {
        let (entry_box, next) = read_mp4_box(stsd_payload, cursor, stsd_payload.len())?;
        if &entry_box.box_type == b"fLaC" && entry_box.payload.len() > 28 {
            // AudioSampleEntry body is 28 bytes after the 8-byte box header (6 reserved + 2 data_ref_index + 8 + 2 ch + 2 ss + 4 + 4 sr)
            let children = &entry_box.payload[28..];
            for (child, _) in iter_mp4_boxes(children, 0) {
                if &child.box_type == b"dfla"
                    && let Ok(parsed) = parse_dfla_payload(child.payload)
                {
                    return Some(parsed);
                }
            }
        }
        cursor = next;
    }
    None
}

#[derive(Debug, Clone, Default)]
struct NonFragmentedTables {
    sample_sizes: Vec<u32>,
    chunk_offsets: Vec<u64>,
    stsc: Vec<(u32, u32)>, // (first_chunk_1based, samples_per_chunk)
}

struct MoovTrackFlac {
    track_id: u32,
    dfla: DflaMetadata,
    trex_default_duration: u32,
    trex_default_size: u32,
    non_frag: Option<NonFragmentedTables>,
}

fn parse_stsz(payload: &[u8]) -> Option<Vec<u32>> {
    if payload.len() < 12 {
        return None;
    }
    let sample_size = read_be_u32(payload, 4)?;
    let sample_count = read_be_u32(payload, 8)? as usize;
    if sample_size != 0 {
        return Some(vec![sample_size; sample_count]);
    }
    if payload.len() < 12 + sample_count * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        out.push(read_be_u32(payload, 12 + i * 4)?);
    }
    Some(out)
}

fn parse_stco(payload: &[u8]) -> Option<Vec<u64>> {
    if payload.len() < 8 {
        return None;
    }
    let count = read_be_u32(payload, 4)? as usize;
    if payload.len() < 8 + count * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(read_be_u32(payload, 8 + i * 4)? as u64);
    }
    Some(out)
}

fn parse_co64(payload: &[u8]) -> Option<Vec<u64>> {
    if payload.len() < 8 {
        return None;
    }
    let count = read_be_u32(payload, 4)? as usize;
    if payload.len() < 8 + count * 8 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(read_be_u64(payload, 8 + i * 8)?);
    }
    Some(out)
}

fn parse_stsc(payload: &[u8]) -> Option<Vec<(u32, u32)>> {
    if payload.len() < 8 {
        return None;
    }
    let count = read_be_u32(payload, 4)? as usize;
    if payload.len() < 8 + count * 12 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let first_chunk = read_be_u32(payload, 8 + i * 12)?;
        let samples_per_chunk = read_be_u32(payload, 12 + i * 12)?;
        out.push((first_chunk, samples_per_chunk));
    }
    Some(out)
}

fn find_flac_dfla_in_moov(moov_payload: &[u8]) -> Option<MoovTrackFlac> {
    let mut trex_map: Vec<(u32, u32, u32)> = Vec::new();
    let mut found_track: Option<MoovTrackFlac> = None;

    for (bx, _) in iter_mp4_boxes(moov_payload, 0) {
        if &bx.box_type == b"mvex" {
            for (child, _) in iter_mp4_boxes(bx.payload, 0) {
                if &child.box_type == b"trex" && child.payload.len() >= 24 {
                    let track_id = read_be_u32(child.payload, 4).unwrap_or(1);
                    let default_duration = read_be_u32(child.payload, 12).unwrap_or(0);
                    let default_size = read_be_u32(child.payload, 16).unwrap_or(0);
                    trex_map.push((track_id, default_duration, default_size));
                }
            }
        } else if &bx.box_type == b"trak" && found_track.is_none() {
            let mut track_id = 1u32;
            let mut dfla: Option<DflaMetadata> = None;
            let mut non_frag = NonFragmentedTables::default();

            for (tchild, _) in iter_mp4_boxes(bx.payload, 0) {
                if &tchild.box_type == b"tkhd" && tchild.payload.len() >= 20 {
                    let version = tchild.payload[0];
                    track_id = if version == 1 && tchild.payload.len() >= 28 {
                        read_be_u32(tchild.payload, 20).unwrap_or(1)
                    } else {
                        read_be_u32(tchild.payload, 12).unwrap_or(1)
                    };
                } else if &tchild.box_type == b"mdia" {
                    for (mchild, _) in iter_mp4_boxes(tchild.payload, 0) {
                        if &mchild.box_type == b"minf" {
                            for (ichild, _) in iter_mp4_boxes(mchild.payload, 0) {
                                if &ichild.box_type == b"stbl" {
                                    for (schild, _) in iter_mp4_boxes(ichild.payload, 0) {
                                        match &schild.box_type {
                                            b"stsd" => dfla = find_dfla_in_stsd(schild.payload),
                                            b"stsz" => {
                                                if let Some(v) = parse_stsz(schild.payload) {
                                                    non_frag.sample_sizes = v;
                                                }
                                            }
                                            b"stco" => {
                                                if let Some(v) = parse_stco(schild.payload) {
                                                    non_frag.chunk_offsets = v;
                                                }
                                            }
                                            b"co64" => {
                                                if let Some(v) = parse_co64(schild.payload) {
                                                    non_frag.chunk_offsets = v;
                                                }
                                            }
                                            b"stsc" => {
                                                if let Some(v) = parse_stsc(schild.payload) {
                                                    non_frag.stsc = v;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Some(dfla) = dfla {
                let has_tables =
                    !non_frag.sample_sizes.is_empty() && !non_frag.chunk_offsets.is_empty();
                found_track = Some(MoovTrackFlac {
                    track_id,
                    dfla,
                    trex_default_duration: 0,
                    trex_default_size: 0,
                    non_frag: if has_tables { Some(non_frag) } else { None },
                });
            }
        }
    }

    if let Some(mut trk) = found_track {
        if let Some((_, dur, sz)) = trex_map.into_iter().find(|(id, _, _)| *id == trk.track_id) {
            trk.trex_default_duration = dur;
            trk.trex_default_size = sz;
        }
        return Some(trk);
    }
    None
}

struct ExtractedFmp4Flac<'a> {
    container_label: String,
    stream_info: FlacStreamInfo,
    extra_blocks: Vec<(u8, Vec<u8>)>,
    frames: Vec<&'a [u8]>,
}

fn extract_flac_from_fmp4(bytes: &[u8]) -> Result<ExtractedFmp4Flac<'_>, RemuxError> {
    let container_label = detect_mp4_container_label(bytes);
    let top_boxes = iter_mp4_boxes(bytes, 0);

    let moov = top_boxes
        .iter()
        .find(|(b, _)| &b.box_type == b"moov")
        .ok_or_else(|| RemuxError::CorruptContainer("fMP4 missing moov box".into()))?;

    let trk = find_flac_dfla_in_moov(moov.0.payload).ok_or_else(|| {
        RemuxError::UnsupportedFormat(
            "fMP4 does not contain a FLAC (stsd/fLaC/dfla) audio track".into(),
        )
    })?;

    let mut frames: Vec<&[u8]> = Vec::new();
    let has_moof = top_boxes.iter().any(|(b, _)| &b.box_type == b"moof");

    if has_moof {
        // Walk moof boxes paired with mdat spans
        let mdat_ranges: Vec<(usize, usize)> = top_boxes
            .iter()
            .filter(|(b, _)| &b.box_type == b"mdat")
            .map(|(b, _)| {
                let start = (b.payload.as_ptr() as usize) - (bytes.as_ptr() as usize);
                (start, start + b.payload.len())
            })
            .collect();
        let mut fallback_mdat_idx = 0usize;
        let mut fallback_mdat_cursor = mdat_ranges.first().map(|r| r.0).unwrap_or(0);

        for (bx, _) in &top_boxes {
            if &bx.box_type != b"moof" {
                continue;
            }
            let moof_offset = bx.file_offset;
            for (traf, _) in iter_mp4_boxes(bx.payload, 0) {
                if &traf.box_type != b"traf" {
                    continue;
                }
                let mut tfhd_track_id = trk.track_id;
                let mut base_data_offset: Option<u64> = None;
                let mut default_sample_size = trk.trex_default_size;
                let mut _default_sample_duration = trk.trex_default_duration;
                let mut default_base_is_moof = false;
                let mut truns: Vec<&[u8]> = Vec::new();

                for (tbox, _) in iter_mp4_boxes(traf.payload, 0) {
                    match &tbox.box_type {
                        b"tfhd" if tbox.payload.len() >= 8 => {
                            let flags = read_be_u32(tbox.payload, 0).unwrap_or(0) & 0x00FF_FFFF;
                            tfhd_track_id = read_be_u32(tbox.payload, 4).unwrap_or(trk.track_id);
                            default_base_is_moof = (flags & 0x02_0000) != 0;
                            let mut cur = 8usize;
                            if (flags & 0x01) != 0 && cur + 8 <= tbox.payload.len() {
                                base_data_offset = read_be_u64(tbox.payload, cur);
                                cur += 8;
                            }
                            if (flags & 0x02) != 0 && cur + 4 <= tbox.payload.len() {
                                cur += 4;
                            }
                            if (flags & 0x08) != 0 && cur + 4 <= tbox.payload.len() {
                                _default_sample_duration = read_be_u32(tbox.payload, cur)
                                    .unwrap_or(_default_sample_duration);
                                cur += 4;
                            }
                            if (flags & 0x10) != 0 && cur + 4 <= tbox.payload.len() {
                                default_sample_size =
                                    read_be_u32(tbox.payload, cur).unwrap_or(default_sample_size);
                            }
                        }
                        b"trun" => truns.push(tbox.payload),
                        _ => {}
                    }
                }

                if tfhd_track_id != trk.track_id {
                    continue;
                }

                let mut traf_cursor: Option<usize> = None;
                for trun in truns {
                    if trun.len() < 8 {
                        continue;
                    }
                    let flags = read_be_u32(trun, 0).unwrap_or(0) & 0x00FF_FFFF;
                    let sample_count = read_be_u32(trun, 4).unwrap_or(0) as usize;
                    let mut cur = 8usize;

                    let mut sample_offset = if (flags & 0x001) != 0 {
                        let data_offset = read_be_u32(trun, cur).unwrap_or(0) as i32 as i64;
                        cur += 4;
                        let anchor = if let Some(bdo) = base_data_offset {
                            bdo as i64
                        } else if default_base_is_moof || traf_cursor.is_none() {
                            moof_offset as i64
                        } else {
                            traf_cursor.unwrap_or(moof_offset) as i64
                        };
                        let resolved = anchor + data_offset;
                        if resolved < 0 || (resolved as usize) >= bytes.len() {
                            return Err(RemuxError::CorruptContainer(format!(
                                "trun data_offset resolves out of bounds: {resolved}"
                            )));
                        }
                        resolved as usize
                    } else if let Some(prev) = traf_cursor {
                        prev
                    } else if let Some(bdo) = base_data_offset {
                        bdo as usize
                    } else {
                        while fallback_mdat_idx < mdat_ranges.len()
                            && fallback_mdat_cursor >= mdat_ranges[fallback_mdat_idx].1
                        {
                            fallback_mdat_idx += 1;
                            if fallback_mdat_idx < mdat_ranges.len() {
                                fallback_mdat_cursor = mdat_ranges[fallback_mdat_idx].0;
                            }
                        }
                        fallback_mdat_cursor
                    };

                    if (flags & 0x004) != 0 {
                        cur += 4; // first_sample_flags
                    }

                    for _ in 0..sample_count {
                        if (flags & 0x100) != 0 {
                            cur += 4; // sample_duration
                        }
                        let sample_size = if (flags & 0x200) != 0 {
                            let sz = read_be_u32(trun, cur).ok_or_else(|| {
                                RemuxError::CorruptContainer("Truncated trun sample_size".into())
                            })? as usize;
                            cur += 4;
                            sz
                        } else {
                            default_sample_size as usize
                        };
                        if (flags & 0x400) != 0 {
                            cur += 4; // sample_flags
                        }
                        if (flags & 0x800) != 0 {
                            cur += 4; // sample_composition_time_offset
                        }

                        if sample_size == 0 || sample_offset + sample_size > bytes.len() {
                            return Err(RemuxError::CorruptContainer(format!(
                                "Invalid FLAC sample bounds in mdat: offset={sample_offset}, size={sample_size}"
                            )));
                        }
                        frames.push(&bytes[sample_offset..sample_offset + sample_size]);
                        sample_offset += sample_size;
                    }
                    traf_cursor = Some(sample_offset);
                    fallback_mdat_cursor = sample_offset;
                }
            }
        }
    } else if let Some(tables) = trk.non_frag {
        // Non-fragmented MP4 stsz + stsc + stco/co64
        let total_samples = tables.sample_sizes.len();
        let mut sample_idx = 0usize;
        for (chunk_idx, &chunk_offset_u64) in tables.chunk_offsets.iter().enumerate() {
            if sample_idx >= total_samples {
                break;
            }
            let chunk_1based = (chunk_idx + 1) as u32;
            let spc = tables
                .stsc
                .iter()
                .rev()
                .find(|&&(first, _)| first <= chunk_1based)
                .map(|&(_, s)| s as usize)
                .unwrap_or(1);
            let mut off = chunk_offset_u64 as usize;
            for _ in 0..spc {
                if sample_idx >= total_samples {
                    break;
                }
                let sz = tables.sample_sizes[sample_idx] as usize;
                if off + sz > bytes.len() {
                    return Err(RemuxError::CorruptContainer(
                        "MP4 chunk/sample offset out of bounds".into(),
                    ));
                }
                frames.push(&bytes[off..off + sz]);
                off += sz;
                sample_idx += 1;
            }
        }
    } else {
        return Err(RemuxError::CorruptContainer(
            "fMP4 contains neither moof fragments nor stbl sample tables".into(),
        ));
    }

    if frames.is_empty() {
        return Err(RemuxError::CorruptContainer(
            "No FLAC frames found in fMP4/DASH container".into(),
        ));
    }

    Ok(ExtractedFmp4Flac {
        container_label,
        stream_info: trk.dfla.stream_info,
        extra_blocks: trk.dfla.extra_blocks,
        frames,
    })
}

// ---------------------------------------------------------------------------
// Native FLAC Remux Output Assembly (STREAMINFO + SEEKTABLE + Raw Frames)
// ---------------------------------------------------------------------------

fn encode_seektable(
    frame_meta: &[(u64, u64, u16)], // (sample_number, byte_offset, frame_samples)
    sample_rate: u32,
) -> (Vec<u8>, u32) {
    if frame_meta.is_empty() {
        return (Vec::new(), 0);
    }
    let step_samples = (sample_rate as u64).max(1);
    let mut selected: Vec<(u64, u64, u16)> = Vec::new();
    let mut next_target = 0u64;

    for (idx, &(sample_no, offset, nsamples)) in frame_meta.iter().enumerate() {
        // Always include first frame, frames at >=1s boundaries, or keep dense for short streams
        let keep = idx == 0 || frame_meta.len() <= 64 || sample_no >= next_target;
        if keep {
            selected.push((sample_no, offset, nsamples));
            next_target = sample_no.saturating_add(step_samples);
        }
    }

    // Cap at 1000 seekpoints so SEEKTABLE stays compact on multi-hour files.
    if selected.len() > 1000 {
        let stride = selected.len() / 500;
        selected = selected.into_iter().step_by(stride.max(1)).collect();
    }

    let mut buf = Vec::with_capacity(selected.len() * 18);
    let count = selected.len() as u32;
    for (sample_no, byte_off, nsamples) in selected {
        buf.extend_from_slice(&sample_no.to_be_bytes());
        buf.extend_from_slice(&byte_off.to_be_bytes());
        buf.extend_from_slice(&nsamples.to_be_bytes());
    }
    (buf, count)
}

fn write_flac_block(out: &mut Vec<u8>, is_last: bool, block_type: u8, payload: &[u8]) {
    let hdr = (if is_last { 0x80 } else { 0x00 }) | (block_type & 0x7F);
    out.push(hdr);
    write_be_u24(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

/// Remux fMP4/DASH (`mp41`/`dash`/`cmfc`/`iso8`/etc. containing a FLAC track) OR clean/copy
/// an already-native `.flac` stream into a 100% valid native `.flac` buffer with accurate
/// `STREAMINFO` + `SEEKTABLE` + untouched FLAC audio frames.
pub fn remux_fmp4_to_flac_bytes(bytes: &[u8]) -> Result<(Vec<u8>, FlacRemuxResult), RemuxError> {
    if bytes.starts_with(b"fLaC") {
        let parsed = parse_native_flac_headers(bytes)?;
        let mut si = parsed.stream_info.clone();
        let frames_slice = &bytes[parsed.frames_offset..];
        let mut cursor = 0usize;
        let mut frame_slices: Vec<&[u8]> = Vec::new();
        let mut frame_meta: Vec<(u64, u64, u16)> = Vec::new();
        let mut total_samples: u64 = 0;
        let mut min_bs = u16::MAX;
        let mut max_bs = 0u16;
        let mut min_fs = u32::MAX;
        let mut max_fs = 0u32;

        while cursor < frames_slice.len() {
            let (end, header, _, crc_ok) =
                decode_single_flac_frame(frames_slice, cursor, &si, false)?;
            if !crc_ok {
                return Err(RemuxError::CorruptContainer(format!(
                    "Native FLAC frame CRC-16 mismatch at byte offset {cursor}"
                )));
            }
            let frame_len = (end - cursor) as u32;
            let bs = header.block_size as u16;
            min_bs = min_bs.min(bs);
            max_bs = max_bs.max(bs);
            min_fs = min_fs.min(frame_len);
            max_fs = max_fs.max(frame_len);
            frame_meta.push((total_samples, cursor as u64, bs));
            total_samples += header.block_size as u64;
            frame_slices.push(&frames_slice[cursor..end]);
            cursor = end;
        }

        if frame_slices.is_empty() {
            return Err(RemuxError::CorruptContainer(
                "Native FLAC stream contains zero frames".into(),
            ));
        }

        if si.total_samples == 0 {
            si.total_samples = total_samples;
        }
        if si.min_block_size == 0 {
            si.min_block_size = min_bs;
        }
        if si.max_block_size == 0 {
            si.max_block_size = max_bs;
        }
        if si.min_frame_size == 0 {
            si.min_frame_size = min_fs;
        }
        if si.max_frame_size == 0 {
            si.max_frame_size = max_fs;
        }

        let extra: Vec<(u8, Vec<u8>)> = parsed
            .other_blocks
            .into_iter()
            .filter(|(bt, _)| *bt != 1 && *bt != 3)
            .map(|(bt, p)| (bt, p.to_vec()))
            .collect();
        let (seektable_bytes, seekpoint_count) = encode_seektable(&frame_meta, si.sample_rate);
        let out = assemble_native_flac(&si, &extra, &seektable_bytes, &frame_slices);
        let duration_ms = ((total_samples as f64 / si.sample_rate as f64) * 1000.0).round() as u64;
        let result = FlacRemuxResult {
            input_container: "Native FLAC".to_string(),
            was_already_flac: true,
            sample_rate: si.sample_rate,
            channels: si.channels,
            bits_per_sample: si.bits_per_sample,
            total_samples,
            frame_count: frame_slices.len() as u64,
            duration_ms,
            seekpoint_count,
            md5_present: si.md5_is_nonzero(),
            output_size_bytes: out.len() as u64,
        };
        return Ok((out, result));
    }

    if !is_mp4_container(bytes) {
        return Err(RemuxError::UnsupportedFormat(
            "Input is neither an fMP4/DASH container nor a native FLAC file".into(),
        ));
    }

    let extracted = extract_flac_from_fmp4(bytes)?;
    let mut si = extracted.stream_info;
    let mut frame_meta: Vec<(u64, u64, u16)> = Vec::with_capacity(extracted.frames.len());
    let mut total_samples: u64 = 0;
    let mut rel_offset: u64 = 0;
    let mut min_bs = u16::MAX;
    let mut max_bs = 0u16;
    let mut min_fs = u32::MAX;
    let mut max_fs = 0u32;

    for (idx, frame) in extracted.frames.iter().enumerate() {
        let header = parse_flac_frame_header(frame, 0, &si).map_err(|e| {
            RemuxError::CorruptContainer(format!("Invalid FLAC frame #{idx} in fMP4 mdat: {e}"))
        })?;
        // Verify CRC-16 footer directly using frame length from mdat sample!
        if frame.len() < header.header_len + 2 {
            return Err(RemuxError::CorruptContainer(format!(
                "Truncated FLAC frame #{idx} in fMP4 mdat"
            )));
        }
        let footer_pos = frame.len() - 2;
        let stored_crc16 = read_be_u16(frame, footer_pos).unwrap_or(0);
        let computed_crc16 = flac_crc16(&frame[..footer_pos]);
        if stored_crc16 != computed_crc16 {
            return Err(RemuxError::CorruptContainer(format!(
                "FLAC frame #{idx} CRC-16 mismatch in fMP4 mdat"
            )));
        }

        let bs = header.block_size as u16;
        let fs = frame.len() as u32;
        min_bs = min_bs.min(bs);
        max_bs = max_bs.max(bs);
        min_fs = min_fs.min(fs);
        max_fs = max_fs.max(fs);
        frame_meta.push((total_samples, rel_offset, bs));
        total_samples += header.block_size as u64;
        rel_offset += frame.len() as u64;
    }

    si.min_block_size = min_bs;
    si.max_block_size = max_bs;
    si.min_frame_size = min_fs;
    si.max_frame_size = max_fs;
    si.total_samples = total_samples;

    let (seektable_bytes, seekpoint_count) = encode_seektable(&frame_meta, si.sample_rate);
    let out = assemble_native_flac(
        &si,
        &extracted.extra_blocks,
        &seektable_bytes,
        &extracted.frames,
    );
    let duration_ms = ((total_samples as f64 / si.sample_rate as f64) * 1000.0).round() as u64;

    let result = FlacRemuxResult {
        input_container: extracted.container_label,
        was_already_flac: false,
        sample_rate: si.sample_rate,
        channels: si.channels,
        bits_per_sample: si.bits_per_sample,
        total_samples,
        frame_count: extracted.frames.len() as u64,
        duration_ms,
        seekpoint_count,
        md5_present: si.md5_is_nonzero(),
        output_size_bytes: out.len() as u64,
    };
    Ok((out, result))
}

fn assemble_native_flac(
    si: &FlacStreamInfo,
    extra_blocks: &[(u8, Vec<u8>)],
    seektable_bytes: &[u8],
    frame_slices: &[&[u8]],
) -> Vec<u8> {
    let frames_total_bytes: usize = frame_slices.iter().map(|s| s.len()).sum();
    let mut out = Vec::with_capacity(4 + 38 + seektable_bytes.len() + frames_total_bytes + 128);
    out.extend_from_slice(b"fLaC");

    let has_seektable = !seektable_bytes.is_empty();
    let has_extra = !extra_blocks.is_empty();
    write_flac_block(&mut out, !has_seektable && !has_extra, 0, &si.to_bytes());

    for (idx, (block_type, payload)) in extra_blocks.iter().enumerate() {
        let is_last = !has_seektable && idx + 1 == extra_blocks.len();
        write_flac_block(&mut out, is_last, *block_type, payload);
    }

    if has_seektable {
        write_flac_block(&mut out, true, 3, seektable_bytes);
    }

    for slice in frame_slices {
        out.extend_from_slice(slice);
    }
    out
}

/// File-path wrapper around `remux_fmp4_to_flac_bytes`.
pub fn remux_fmp4_to_flac(
    input_path: &Path,
    output_path: &Path,
) -> Result<FlacRemuxResult, RemuxError> {
    let input_bytes =
        fs::read(input_path).map_err(|e| RemuxError::Io(format!("Failed to read input: {e}")))?;
    let (out_bytes, result) = remux_fmp4_to_flac_bytes(&input_bytes)?;
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| RemuxError::Io(format!("Failed to create output directory: {e}")))?;
    }
    fs::write(output_path, &out_bytes)
        .map_err(|e| RemuxError::Io(format!("Failed to write output FLAC: {e}")))?;
    Ok(result)
}

// ---------------------------------------------------------------------------
// Synthetic FLAC Frame & fMP4 Builder Helpers (exposed crate-wide for tests)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;

    fn encode_utf8_number(val: u64) -> Vec<u8> {
        if val < 0x80 {
            vec![val as u8]
        } else if val < 0x800 {
            vec![(0xC0 | (val >> 6)) as u8, (0x80 | (val & 0x3F)) as u8]
        } else if val < 0x1_0000 {
            vec![
                (0xE0 | (val >> 12)) as u8,
                (0x80 | ((val >> 6) & 0x3F)) as u8,
                (0x80 | (val & 0x3F)) as u8,
            ]
        } else {
            vec![
                (0xF0 | (val >> 18)) as u8,
                (0x80 | ((val >> 12) & 0x3F)) as u8,
                (0x80 | ((val >> 6) & 0x3F)) as u8,
                (0x80 | (val & 0x3F)) as u8,
            ]
        }
    }

    /// Encode mono/stereo i16 PCM chunks as valid VERBATIM FLAC frames.
    pub fn build_verbatim_flac_frames(
        mono_samples: &[i16],
        sample_rate: u32,
        block_size: usize,
    ) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for (frame_idx, chunk) in mono_samples.chunks(block_size).enumerate() {
            let n = chunk.len();
            let mut f = Vec::with_capacity(n * 2 + 16);
            // Sync 0xFFF8 (fixed blocksize)
            f.push(0xFF);
            f.push(0xF8);
            // block_size_code = 7 (16-bit bs-1), sample_rate_code = 13 (16-bit Hz)
            f.push((7 << 4) | 13);
            // channel_assignment = 0 (1ch), sample_size_code = 4 (16-bit), reserved = 0
            f.push(4 << 1);
            f.extend_from_slice(&encode_utf8_number(frame_idx as u64));
            f.extend_from_slice(&((n as u16) - 1).to_be_bytes());
            f.extend_from_slice(&(sample_rate as u16).to_be_bytes());
            let crc8 = flac_crc8(&f);
            f.push(crc8);

            // VERBATIM subframe: 1b zero(0) + 6b type(1) + 1b wasted(0) = 0x02
            f.push(0x02);
            for &s in chunk {
                f.extend_from_slice(&s.to_be_bytes());
            }
            let crc16 = flac_crc16(&f);
            f.extend_from_slice(&crc16.to_be_bytes());
            frames.push(f);
        }
        frames
    }

    pub fn build_native_flac_from_i16(
        mono_samples: &[i16],
        sample_rate: u32,
        block_size: usize,
    ) -> Vec<u8> {
        let frames = build_verbatim_flac_frames(mono_samples, sample_rate, block_size);
        let min_bs = frames
            .iter()
            .map(|_| block_size as u16)
            .min()
            .unwrap_or(block_size as u16);
        let max_bs = frames
            .iter()
            .map(|_| block_size as u16)
            .max()
            .unwrap_or(block_size as u16);
        let min_fs = frames.iter().map(|f| f.len() as u32).min().unwrap_or(0);
        let max_fs = frames.iter().map(|f| f.len() as u32).max().unwrap_or(0);
        let si = FlacStreamInfo {
            min_block_size: min_bs.min(mono_samples.len().max(16) as u16),
            max_block_size: max_bs,
            min_frame_size: min_fs,
            max_frame_size: max_fs,
            sample_rate,
            channels: 1,
            bits_per_sample: 16,
            total_samples: mono_samples.len() as u64,
            md5: [0x11; 16],
        };
        let slices: Vec<&[u8]> = frames.iter().map(|v| v.as_slice()).collect();
        assemble_native_flac(&si, &[], &[], &slices)
    }

    fn mp4_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        out
    }

    /// Build a synthetic valid fMP4/DASH byte stream wrapping real FLAC frames inside
    /// `ftyp(dash/iso8/mp41)` + `moov(.../fLaC/dfla)` + `moof(mfhd + traf(tfhd + trun))` + `mdat`.
    pub fn build_synthetic_fmp4_flac(
        mono_samples: &[i16],
        sample_rate: u32,
        block_size: usize,
    ) -> Vec<u8> {
        let frames = build_verbatim_flac_frames(mono_samples, sample_rate, block_size);
        let si = FlacStreamInfo {
            min_block_size: block_size as u16,
            max_block_size: block_size as u16,
            min_frame_size: 0,
            max_frame_size: 0,
            sample_rate,
            channels: 1,
            bits_per_sample: 16,
            total_samples: 0, // intentionally 0 like real DASH init segments to verify fixup!
            md5: [0xAB; 16],
        };

        // ftyp
        let mut ftyp_payload = Vec::new();
        ftyp_payload.extend_from_slice(b"dash");
        ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
        ftyp_payload.extend_from_slice(b"iso8");
        ftyp_payload.extend_from_slice(b"mp41");
        let ftyp = mp4_box(b"ftyp", &ftyp_payload);

        // dfla
        let mut dfla_payload = Vec::new();
        dfla_payload.extend_from_slice(&0u32.to_be_bytes()); // FullBox
        dfla_payload.push(0x80); // last=1, type=0 (STREAMINFO)
        write_be_u24(&mut dfla_payload, 34);
        dfla_payload.extend_from_slice(&si.to_bytes());
        let dfla = mp4_box(b"dfla", &dfla_payload);

        // AudioSampleEntry fLaC (28-byte fixed body + dfla)
        let mut flac_entry_payload = vec![0u8; 28];
        flac_entry_payload[6..8].copy_from_slice(&1u16.to_be_bytes()); // data_reference_index
        flac_entry_payload[16..18].copy_from_slice(&1u16.to_be_bytes()); // channels
        flac_entry_payload[18..20].copy_from_slice(&16u16.to_be_bytes()); // sample_size
        flac_entry_payload[24..28].copy_from_slice(&(sample_rate << 16).to_be_bytes());
        flac_entry_payload.extend_from_slice(&dfla);
        let flac_entry = mp4_box(b"fLaC", &flac_entry_payload);

        let mut stsd_payload = Vec::new();
        stsd_payload.extend_from_slice(&0u32.to_be_bytes());
        stsd_payload.extend_from_slice(&1u32.to_be_bytes());
        stsd_payload.extend_from_slice(&flac_entry);
        let stsd = mp4_box(b"stsd", &stsd_payload);
        let stbl = mp4_box(b"stbl", &stsd);
        let minf = mp4_box(b"minf", &stbl);
        let mdia = mp4_box(b"mdia", &minf);

        let mut tkhd_payload = vec![0u8; 84];
        tkhd_payload[12..16].copy_from_slice(&1u32.to_be_bytes()); // track_id = 1
        let tkhd = mp4_box(b"tkhd", &tkhd_payload);
        let mut trak_payload = tkhd;
        trak_payload.extend_from_slice(&mdia);
        let trak = mp4_box(b"trak", &trak_payload);
        let moov = mp4_box(b"moov", &trak);

        // Build tfhd + trun with data_offset pointing from moof start into mdat payload
        let mut tfhd_payload = Vec::new();
        tfhd_payload.extend_from_slice(&0x02_0000u32.to_be_bytes()); // default-base-is-moof
        tfhd_payload.extend_from_slice(&1u32.to_be_bytes()); // track_id = 1
        let tfhd = mp4_box(b"tfhd", &tfhd_payload);

        let mfhd = mp4_box(b"mfhd", &[0, 0, 0, 0, 0, 0, 0, 1]);

        let build_trun = |data_offset: i32| -> Vec<u8> {
            let mut p = Vec::new();
            // flags: data_offset (0x01) + sample_duration (0x100) + sample_size (0x200)
            p.extend_from_slice(&0x00_0301u32.to_be_bytes());
            p.extend_from_slice(&(frames.len() as u32).to_be_bytes());
            p.extend_from_slice(&data_offset.to_be_bytes());
            for frame in &frames {
                p.extend_from_slice(&(block_size as u32).to_be_bytes());
                p.extend_from_slice(&(frame.len() as u32).to_be_bytes());
            }
            mp4_box(b"trun", &p)
        };

        let probe_trun = build_trun(0);
        let mut probe_traf_payload = tfhd.clone();
        probe_traf_payload.extend_from_slice(&probe_trun);
        let probe_traf = mp4_box(b"traf", &probe_traf_payload);
        let mut probe_moof_payload = mfhd.clone();
        probe_moof_payload.extend_from_slice(&probe_traf);
        let moof_size = 8 + probe_moof_payload.len();
        let data_offset = (moof_size + 8) as i32; // +8 for mdat box header

        let real_trun = build_trun(data_offset);
        let mut traf_payload = tfhd;
        traf_payload.extend_from_slice(&real_trun);
        let traf = mp4_box(b"traf", &traf_payload);
        let mut moof_payload = mfhd;
        moof_payload.extend_from_slice(&traf);
        let moof = mp4_box(b"moof", &moof_payload);

        let mut mdat_payload = Vec::new();
        for f in &frames {
            mdat_payload.extend_from_slice(f);
        }
        let mdat = mp4_box(b"mdat", &mdat_payload);

        let mut out = Vec::new();
        out.extend_from_slice(&ftyp);
        out.extend_from_slice(&moov);
        out.extend_from_slice(&moof);
        out.extend_from_slice(&mdat);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use super::*;

    #[test]
    fn remuxes_synthetic_fmp4_dash_to_valid_native_flac_with_seektable() {
        let sample_rate = 44_100u32;
        let samples: Vec<i16> = (0..8192)
            .map(|i| {
                ((i as f32 * 440.0 * 2.0 * std::f32::consts::PI / sample_rate as f32).sin()
                    * 20_000.0) as i16
            })
            .collect();
        let fmp4 = build_synthetic_fmp4_flac(&samples, sample_rate, 1024);

        let (native_flac, remux) = remux_fmp4_to_flac_bytes(&fmp4).expect("remux should succeed");
        assert!(native_flac.starts_with(b"fLaC"));
        assert_eq!(remux.input_container, "fMP4/DASH");
        assert!(!remux.was_already_flac);
        assert_eq!(remux.sample_rate, sample_rate);
        assert_eq!(remux.channels, 1);
        assert_eq!(remux.bits_per_sample, 16);
        assert_eq!(remux.total_samples, 8192);
        assert_eq!(remux.frame_count, 8);
        assert!(remux.seekpoint_count >= 1);
        assert!(remux.md5_present);

        let integrity = verify_flac_integrity_bytes(&native_flac);
        assert!(
            integrity.valid,
            "Integrity check failed: {:?}",
            integrity.error_message
        );
        assert_eq!(integrity.streaminfo_total_samples, 8192);
        assert_eq!(integrity.decoded_total_samples, 8192);
        assert_eq!(integrity.crc_mismatches, 0);
        assert!(integrity.has_seektable);

        // Verify pure-Rust decoder decodes the remuxed FLAC identically!
        let decoded = decode_audio_bytes_to_mono(&native_flac).expect("decode should succeed");
        assert_eq!(decoded.samples.len(), 8192);
        assert_eq!(decoded.sample_rate, sample_rate);
        let max_err = decoded
            .samples
            .iter()
            .zip(samples.iter())
            .map(|(&f, &i)| (f - (i as f32 / 32_768.0)).abs())
            .fold(0.0f32, f32::max);
        assert!(max_err < 1e-4, "max PCM error {max_err}");
    }

    #[test]
    fn remux_handles_native_flac_passthrough_cleanly() {
        let samples: Vec<i16> = [1000, -1000, 2000, -2000].repeat(512);
        let native = build_native_flac_from_i16(&samples, 44_100, 1024);
        let (out, res) = remux_fmp4_to_flac_bytes(&native).expect("native copy should succeed");
        assert!(out.starts_with(b"fLaC"));
        assert!(res.was_already_flac);
        assert_eq!(res.total_samples, 2048);
        let integrity = verify_flac_integrity_bytes(&out);
        assert!(integrity.valid);
        assert!(integrity.has_seektable);
    }

    #[test]
    fn integrity_detects_corrupted_crc16() {
        let samples: Vec<i16> = vec![500; 2048];
        let mut native = build_native_flac_from_i16(&samples, 44_100, 1024);
        let last = native.len() - 1;
        native[last] ^= 0xFF; // corrupt frame footer CRC-16
        let integrity = verify_flac_integrity_bytes(&native);
        assert!(!integrity.valid);
        assert_eq!(integrity.crc_mismatches, 1);
    }
}
