// Pure-Rust fMP4/DASH -> Native FLAC remuxer, FLAC frame/integrity validator,
// and lossless FLAC/WAV PCM decoder for acoustic auditing and spectrogram rendering.

use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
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

const FLAC_CRC8_TABLE: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u8;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

const FLAC_CRC16_TABLE: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[inline]
pub(crate) fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &byte in data {
        crc = FLAC_CRC8_TABLE[(crc ^ byte) as usize];
    }
    crc
}

#[inline]
pub(crate) fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc = (crc << 8) ^ FLAC_CRC16_TABLE[(((crc >> 8) as u8) ^ byte) as usize];
    }
    crc
}

#[inline]
fn read_be_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..)?.get(..2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_be_u24(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..)?.get(..3)?;
    Some(((slice[0] as u32) << 16) | ((slice[1] as u32) << 8) | (slice[2] as u32))
}

#[inline]
fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..)?.get(..4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_be_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..)?.get(..8)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[cfg(test)]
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
        if min_block_size < 16
            || max_block_size < min_block_size
            || bits_per_sample < 4
            || (max_frame_size != 0 && min_frame_size > max_frame_size)
        {
            return Err(RemuxError::CorruptContainer(
                "Invalid STREAMINFO block size, frame size, or sample width".into(),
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
    let remaining = bytes.get(offset..)?;
    let first = *remaining.first()?;
    if first & 0x80 == 0 {
        return Some((first as u64, 1));
    }
    let leading_ones = first.leading_ones() as usize;
    if !(2..=7).contains(&leading_ones) {
        return None;
    }
    let first_mask = (0xFFu16 >> (leading_ones + 1)) as u8;
    let mut value = (first & first_mask) as u64;
    for &cont in remaining.get(1..leading_ones)? {
        if (cont & 0xC0) != 0x80 {
            return None;
        }
        value = (value << 6) | ((cont & 0x3F) as u64);
    }
    let minimum = [0, 0, 1 << 7, 1 << 11, 1 << 16, 1 << 21, 1 << 26, 1 << 31];
    (value >= minimum[leading_ones]).then_some((value, leading_ones))
}

fn parse_flac_frame_header(
    bytes: &[u8],
    offset: usize,
    stream_info: &FlacStreamInfo,
) -> Result<FlacFrameHeader, RemuxError> {
    if bytes.len().saturating_sub(offset) < 6 {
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
    if !variable_block_size && coded_number > 0x7FFF_FFFF {
        return Err(RemuxError::CorruptContainer(
            "FLAC fixed-block frame number exceeds 31 bits".into(),
        ));
    }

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
        _ => {
            return Err(RemuxError::CorruptContainer(
                "Invalid FLAC block size code".into(),
            ));
        }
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

    if block_size > u32::from(stream_info.max_block_size)
        || sample_rate != stream_info.sample_rate
        || channels != stream_info.channels
        || bits_per_sample != stream_info.bits_per_sample
    {
        return Err(RemuxError::CorruptContainer(
            "FLAC frame format disagrees with STREAMINFO".into(),
        ));
    }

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
        Ok(self.read_bits(n)? as u32)
    }

    fn read_bits(&mut self, n: u8) -> Result<u64, RemuxError> {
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
        Ok(acc)
    }

    fn read_signed_bits(&mut self, n: u8) -> Result<i64, RemuxError> {
        if n == 0 {
            return Ok(0);
        }
        let raw = self.read_bits(n)?;
        let shift = 64 - n;
        Ok(((raw << shift) as i64) >> shift)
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

    fn read_rice_signed(&mut self, param: u8) -> Result<i64, RemuxError> {
        let msb = self.read_unary_zeros()?;
        let lsb = self.read_bits_u32(param)?;
        let folded = (u64::from(msb) << param) | u64::from(lsb);
        let folded = u32::try_from(folded)
            .map_err(|_| RemuxError::Decode("FLAC residual exceeds signed 32-bit range".into()))?;
        Ok(i64::from(folded >> 1) ^ -i64::from(folded & 1))
    }

    fn skip_bits(&mut self, mut n: usize) -> Result<(), RemuxError> {
        while n > 0 {
            if self.byte_pos >= self.data.len() {
                return Err(RemuxError::Decode(
                    "Unexpected EOF reading FLAC bits".into(),
                ));
            }
            let avail = usize::from(8 - self.bit_pos);
            if n >= avail {
                n -= avail;
                self.bit_pos = 0;
                self.byte_pos += 1;
                let full_bytes = n / 8;
                if full_bytes > 0 {
                    if full_bytes > self.data.len() - self.byte_pos {
                        return Err(RemuxError::Decode(
                            "Unexpected EOF reading FLAC bits".into(),
                        ));
                    }
                    self.byte_pos += full_bytes;
                    n %= 8;
                }
            } else {
                self.bit_pos += n as u8;
                n = 0;
            }
        }
        Ok(())
    }

    fn align_to_byte(&mut self) -> Result<usize, RemuxError> {
        if self.bit_pos != 0 {
            let rem = 8 - self.bit_pos;
            let pad = self.read_bits_u32(rem)?;
            if pad != 0 {
                return Err(RemuxError::Decode("Nonzero FLAC frame padding".into()));
            }
        }
        Ok(self.byte_pos)
    }
}

fn decode_residuals(
    br: &mut BitReader<'_>,
    block_size: usize,
    predictor_order: usize,
    out: &mut [i64],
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
    if partition_samples < predictor_order {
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
                out[idx] = br.read_signed_bits(raw_bits)?;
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

fn skip_residuals(
    br: &mut BitReader<'_>,
    block_size: usize,
    predictor_order: usize,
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
    if partition_samples < predictor_order {
        return Err(RemuxError::Decode(
            "Invalid FLAC partition size < predictor order".into(),
        ));
    }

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
            let raw_bits = br.read_bits_u32(5)? as usize;
            let total_bits = count
                .checked_mul(raw_bits)
                .ok_or_else(|| RemuxError::Decode("FLAC escape residual length overflow".into()))?;
            br.skip_bits(total_bits)?;
        } else {
            let p = rice_param as u8;
            for _ in 0..count {
                let msb = br.read_unary_zeros()?;
                let lsb = br.read_bits_u32(p)?;
                let folded = (u64::from(msb) << p) | u64::from(lsb);
                u32::try_from(folded).map_err(|_| {
                    RemuxError::Decode("FLAC residual exceeds signed 32-bit range".into())
                })?;
            }
        }
    }
    Ok(())
}

fn skip_subframe(
    br: &mut BitReader<'_>,
    block_size: usize,
    channel_bps: u8,
) -> Result<(), RemuxError> {
    let zero_pad = br.read_bit()?;
    if zero_pad != 0 {
        return Err(RemuxError::Decode(
            "Subframe header leading padding bit is non-zero".into(),
        ));
    }
    let subframe_type = br.read_bits_u32(6)?;
    let has_wasted_bits = br.read_bit()? != 0;
    let wasted_bits = if has_wasted_bits {
        br.read_unary_zeros()? + 1
    } else {
        0
    };
    if wasted_bits >= u32::from(channel_bps) {
        return Err(RemuxError::Decode(
            "Wasted bits exhaust channel sample width".into(),
        ));
    }
    let effective_bps = (channel_bps - wasted_bits as u8) as usize;

    match subframe_type {
        // CONSTANT
        0 => br.skip_bits(effective_bps)?,
        // VERBATIM
        1 => {
            let total_bits = block_size
                .checked_mul(effective_bps)
                .ok_or_else(|| RemuxError::Decode("FLAC verbatim subframe overflow".into()))?;
            br.skip_bits(total_bits)?;
        }
        // FIXED (type 8..=12 => order 0..=4)
        8..=12 => {
            let order = (subframe_type - 8) as usize;
            if order > block_size {
                return Err(RemuxError::Decode("FIXED order > block_size".into()));
            }
            let warmup_bits = order
                .checked_mul(effective_bps)
                .ok_or_else(|| RemuxError::Decode("FLAC FIXED warmup overflow".into()))?;
            br.skip_bits(warmup_bits)?;
            skip_residuals(br, block_size, order)?;
        }
        // LPC (type 32..=63 => order 1..=32)
        32..=63 => {
            let order = (subframe_type - 31) as usize;
            if order > block_size {
                return Err(RemuxError::Decode("LPC order > block_size".into()));
            }
            let warmup_bits = order
                .checked_mul(effective_bps)
                .ok_or_else(|| RemuxError::Decode("FLAC LPC warmup overflow".into()))?;
            br.skip_bits(warmup_bits)?;
            let precision = (br.read_bits_u32(4)? + 1) as usize;
            if precision == 16 {
                return Err(RemuxError::Decode("Invalid LPC precision 16".into()));
            }
            let shift = br.read_signed_bits(5)?;
            if shift < 0 {
                return Err(RemuxError::Decode(format!(
                    "Negative LPC quantization shift {shift}"
                )));
            }
            let coeff_bits = order
                .checked_mul(precision)
                .ok_or_else(|| RemuxError::Decode("FLAC LPC coeff overflow".into()))?;
            br.skip_bits(coeff_bits)?;
            skip_residuals(br, block_size, order)?;
        }
        other => {
            return Err(RemuxError::Decode(format!(
                "Reserved FLAC subframe type {other}"
            )));
        }
    }
    Ok(())
}

fn validate_sample(value: i64, bits: u8) -> Result<i64, RemuxError> {
    let limit = 1i64 << (bits - 1);
    if !(-limit..limit).contains(&value) {
        return Err(RemuxError::Decode(
            "FLAC sample exceeds its declared width".into(),
        ));
    }
    Ok(value)
}

fn decode_subframe(
    br: &mut BitReader<'_>,
    block_size: usize,
    channel_bps: u8,
) -> Result<Vec<i64>, RemuxError> {
    let zero_pad = br.read_bit()?;
    if zero_pad != 0 {
        return Err(RemuxError::Decode(
            "Subframe header leading padding bit is non-zero".into(),
        ));
    }
    let subframe_type = br.read_bits_u32(6)?;
    let has_wasted_bits = br.read_bit()? != 0;
    let wasted_bits = if has_wasted_bits {
        br.read_unary_zeros()? + 1
    } else {
        0
    };
    if wasted_bits >= u32::from(channel_bps) {
        return Err(RemuxError::Decode(
            "Wasted bits exhaust channel sample width".into(),
        ));
    }
    let effective_bps = channel_bps - wasted_bits as u8;

    let mut samples = vec![0i64; block_size];
    match subframe_type {
        // CONSTANT
        0 => {
            let val = br.read_signed_bits(effective_bps)?;
            samples.fill(val);
        }
        // VERBATIM
        1 => {
            for s in &mut samples {
                *s = br.read_signed_bits(effective_bps)?;
            }
        }
        // FIXED (type 8..=12 => order 0..=4)
        8..=12 => {
            let order = (subframe_type - 8) as usize;
            if order > block_size {
                return Err(RemuxError::Decode("FIXED order > block_size".into()));
            }
            for s in samples.iter_mut().take(order) {
                *s = br.read_signed_bits(effective_bps)?;
            }
            decode_residuals(br, block_size, order, &mut samples)?;
            for i in order..block_size {
                let pred: i64 = match order {
                    0 => 0,
                    1 => samples[i - 1],
                    2 => 2 * samples[i - 1] - samples[i - 2],
                    3 => 3 * samples[i - 1] - 3 * samples[i - 2] + samples[i - 3],
                    4 => {
                        4 * samples[i - 1] - 6 * samples[i - 2] + 4 * samples[i - 3]
                            - samples[i - 4]
                    }
                    _ => {
                        return Err(RemuxError::Decode(
                            "Invalid FLAC fixed predictor order".into(),
                        ));
                    }
                };
                samples[i] = validate_sample(samples[i] + pred, effective_bps)?;
            }
        }
        // LPC (type 32..=63 => order 1..=32)
        32..=63 => {
            let order = (subframe_type - 31) as usize;
            if order > block_size {
                return Err(RemuxError::Decode("LPC order > block_size".into()));
            }
            for s in samples.iter_mut().take(order) {
                *s = br.read_signed_bits(effective_bps)?;
            }
            let precision = (br.read_bits_u32(4)? + 1) as u8;
            if precision == 16 {
                return Err(RemuxError::Decode("Invalid LPC precision 16".into()));
            }
            let shift = br.read_signed_bits(5)?;
            if shift < 0 {
                return Err(RemuxError::Decode(format!(
                    "Negative LPC quantization shift {shift}"
                )));
            }
            let mut coeffs = Vec::with_capacity(order);
            for _ in 0..order {
                coeffs.push(br.read_signed_bits(precision)?);
            }
            decode_residuals(br, block_size, order, &mut samples)?;
            for i in order..block_size {
                let mut sum: i64 = 0;
                for (k, &c) in coeffs.iter().enumerate() {
                    sum += c * samples[i - k - 1];
                }
                let pred = sum >> (shift as u32);
                samples[i] = validate_sample(samples[i] + pred, effective_bps)?;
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

type DecodedFlacFrame = (usize, FlacFrameHeader, Vec<Vec<i64>>, bool);

/// Parse and validate one complete FLAC frame without allocating or reconstructing PCM.
fn scan_single_flac_frame_with_header(
    bytes: &[u8],
    offset: usize,
    header: &FlacFrameHeader,
) -> Result<(usize, bool), RemuxError> {
    let mut br = BitReader::new(bytes, offset + header.header_len);
    let block_size = header.block_size as usize;

    for ch in 0..header.channels {
        let extra_bit = match header.channel_assignment {
            8 if ch == 1 => 1,  // left/side -> side has +1 bit
            9 if ch == 0 => 1,  // right/side -> side has +1 bit
            10 if ch == 1 => 1, // mid/side -> side has +1 bit
            _ => 0,
        };
        let bps = (header.bits_per_sample as u8).saturating_add(extra_bit);
        skip_subframe(&mut br, block_size, bps)?;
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
    Ok((frame_end, stored_crc16 == computed_crc16))
}

fn scan_single_flac_frame(
    bytes: &[u8],
    offset: usize,
    stream_info: &FlacStreamInfo,
) -> Result<(usize, FlacFrameHeader, bool), RemuxError> {
    let header = parse_flac_frame_header(bytes, offset, stream_info)?;
    let (frame_end, crc_ok) = scan_single_flac_frame_with_header(bytes, offset, &header)?;
    Ok((frame_end, header, crc_ok))
}

/// Parse and decode one complete FLAC frame starting at `offset`, returning
/// `(frame_end_offset, header, per_channel_samples, crc_ok)`.
fn decode_single_flac_frame_with_header(
    bytes: &[u8],
    offset: usize,
    header: FlacFrameHeader,
) -> Result<DecodedFlacFrame, RemuxError> {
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

    let bps = header.bits_per_sample as u8;
    if ch_samples.len() == 2 {
        match header.channel_assignment {
            // Left / Side: right = left - side
            8 => {
                let (left, side) = ch_samples.split_at_mut(1);
                for (l, s) in left[0].iter().zip(side[0].iter_mut()) {
                    *s = validate_sample(*l - *s, bps)?;
                }
            }
            // Side / Right: left = side + right
            9 => {
                let (side, right) = ch_samples.split_at_mut(1);
                for (s, r) in side[0].iter_mut().zip(right[0].iter()) {
                    *s = validate_sample(*s + *r, bps)?;
                }
            }
            // Mid / Side: mid_shifted = (mid << 1) | (side & 1)
            10 => {
                let (mid, side) = ch_samples.split_at_mut(1);
                for (m, s) in mid[0].iter_mut().zip(side[0].iter_mut()) {
                    let s_val = *s;
                    let m_val = (*m << 1) | (s_val & 1);
                    let left = (m_val + s_val) >> 1;
                    let right = (m_val - s_val) >> 1;
                    *m = validate_sample(left, bps)?;
                    *s = validate_sample(right, bps)?;
                }
            }
            _ => {}
        }
    }

    Ok((frame_end, header, ch_samples, crc_ok))
}

fn decode_single_flac_frame(
    bytes: &[u8],
    offset: usize,
    stream_info: &FlacStreamInfo,
) -> Result<DecodedFlacFrame, RemuxError> {
    let header = parse_flac_frame_header(bytes, offset, stream_info)?;
    decode_single_flac_frame_with_header(bytes, offset, header)
}

// ---------------------------------------------------------------------------
// Native FLAC Integrity Verifier & Metadata Scanner
// ---------------------------------------------------------------------------

pub(crate) struct ParsedNativeFlac<'a> {
    stream_info: FlacStreamInfo,
    has_seektable: bool,
    pub(crate) other_blocks: Vec<(u8, &'a [u8])>,
    pub(crate) frames_offset: usize,
}

pub(crate) fn parse_native_flac_headers(bytes: &[u8]) -> Result<ParsedNativeFlac<'_>, RemuxError> {
    let Some(blocks) = bytes.strip_prefix(b"fLaC") else {
        return Err(RemuxError::UnsupportedFormat(
            "Not a native FLAC stream (missing fLaC magic)".into(),
        ));
    };
    let mut parsed = parse_flac_metadata_blocks(blocks)?;
    parsed.frames_offset += 4;
    Ok(parsed)
}

fn parse_flac_metadata_blocks(bytes: &[u8]) -> Result<ParsedNativeFlac<'_>, RemuxError> {
    let mut cursor = 0usize;
    let mut is_last = false;
    let mut stream_info: Option<FlacStreamInfo> = None;
    let mut has_seektable = false;
    let mut other_blocks = Vec::new();

    while !is_last {
        let Some(header) = bytes.get(cursor..).and_then(|remaining| remaining.get(..4)) else {
            return Err(RemuxError::CorruptContainer(
                "Truncated FLAC metadata block header".into(),
            ));
        };
        let header_byte = header[0];
        is_last = (header_byte & 0x80) != 0;
        let block_type = header_byte & 0x7F;
        if block_type == 127 || (cursor == 0 && block_type != 0) {
            return Err(RemuxError::CorruptContainer(
                "Invalid FLAC metadata block type or missing leading STREAMINFO".into(),
            ));
        }
        let block_len = read_be_u24(header, 1).unwrap_or(0) as usize;
        cursor += 4;
        let Some(payload) = bytes
            .get(cursor..)
            .and_then(|remaining| remaining.get(..block_len))
        else {
            return Err(RemuxError::CorruptContainer(
                "Truncated FLAC metadata block payload".into(),
            ));
        };
        match block_type {
            0 => {
                if stream_info.is_some() {
                    return Err(RemuxError::CorruptContainer(
                        "Duplicate STREAMINFO block in FLAC".into(),
                    ));
                }
                stream_info = Some(FlacStreamInfo::parse(payload)?);
            }
            4 if crate::embedded_lyrics::vorbis_comments(payload, 0).is_none() => {
                return Err(RemuxError::CorruptContainer(
                    "Invalid FLAC Vorbis comment lengths".into(),
                ));
            }
            3 => {
                if has_seektable || !payload.len().is_multiple_of(18) {
                    return Err(RemuxError::CorruptContainer(
                        "Invalid FLAC SEEKTABLE".into(),
                    ));
                }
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

const FLAC_STREAM_INITIAL_BUF: usize = 256 * 1024;
const FLAC_STREAM_REFILL_THRESHOLD: usize = 64 * 1024;
const FLAC_STREAM_MAX_FRAME_BUF: usize = 16 * 1024 * 1024 + 64;
const FLAC_STREAM_MAX_KEPT_METADATA: usize = 64 * 1024 * 1024;

struct OwnedParsedNativeFlac {
    stream_info: FlacStreamInfo,
    has_seektable: bool,
    extra_blocks: Vec<(u8, Vec<u8>)>,
    frames_offset: u64,
}

fn read_exact_or_eof(file: &mut fs::File, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => return Ok(false),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn read_native_flac_headers_from_file(
    file: &mut fs::File,
    file_size: u64,
    keep_extra_blocks: bool,
) -> Result<OwnedParsedNativeFlac, RemuxError> {
    let mut magic = [0u8; 4];
    if !read_exact_or_eof(file, &mut magic)
        .map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?
        || &magic != b"fLaC"
    {
        return Err(RemuxError::UnsupportedFormat(
            "Not a native FLAC stream (missing fLaC magic)".into(),
        ));
    }

    let mut pos: u64 = 4;
    let mut is_last = false;
    let mut is_first_block = true;
    let mut stream_info: Option<FlacStreamInfo> = None;
    let mut has_seektable = false;
    let mut extra_blocks: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut kept_bytes: usize = 0;

    while !is_last {
        let mut header = [0u8; 4];
        if !read_exact_or_eof(file, &mut header)
            .map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?
        {
            return Err(RemuxError::CorruptContainer(
                "Truncated FLAC metadata block header".into(),
            ));
        }
        pos += 4;
        let header_byte = header[0];
        is_last = (header_byte & 0x80) != 0;
        let block_type = header_byte & 0x7F;
        if block_type == 127 || (is_first_block && block_type != 0) {
            return Err(RemuxError::CorruptContainer(
                "Invalid FLAC metadata block type or missing leading STREAMINFO".into(),
            ));
        }
        let block_len = read_be_u24(&header, 1).unwrap_or(0) as usize;
        let Some(next_pos) = pos.checked_add(block_len as u64) else {
            return Err(RemuxError::CorruptContainer(
                "Truncated FLAC metadata block payload".into(),
            ));
        };
        if next_pos > file_size {
            return Err(RemuxError::CorruptContainer(
                "Truncated FLAC metadata block payload".into(),
            ));
        }

        match block_type {
            0 => {
                if stream_info.is_some() {
                    return Err(RemuxError::CorruptContainer(
                        "Duplicate STREAMINFO block in FLAC".into(),
                    ));
                }
                let mut payload = vec![0u8; block_len];
                if !read_exact_or_eof(file, &mut payload)
                    .map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?
                {
                    return Err(RemuxError::CorruptContainer(
                        "Truncated FLAC metadata block payload".into(),
                    ));
                }
                stream_info = Some(FlacStreamInfo::parse(&payload)?);
            }
            4 => {
                let mut payload = vec![0u8; block_len];
                if !read_exact_or_eof(file, &mut payload)
                    .map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?
                {
                    return Err(RemuxError::CorruptContainer(
                        "Truncated FLAC metadata block payload".into(),
                    ));
                }
                if crate::embedded_lyrics::vorbis_comments(&payload, 0).is_none() {
                    return Err(RemuxError::CorruptContainer(
                        "Invalid FLAC Vorbis comment lengths".into(),
                    ));
                }
                if keep_extra_blocks {
                    kept_bytes = kept_bytes.saturating_add(block_len);
                    if kept_bytes > FLAC_STREAM_MAX_KEPT_METADATA {
                        return Err(RemuxError::InvalidInput(
                            "FLAC metadata blocks exceed streaming limit".into(),
                        ));
                    }
                    extra_blocks.push((block_type, payload));
                }
            }
            3 => {
                if has_seektable || !block_len.is_multiple_of(18) {
                    return Err(RemuxError::CorruptContainer(
                        "Invalid FLAC SEEKTABLE".into(),
                    ));
                }
                has_seektable = true;
                file.seek(SeekFrom::Start(next_pos))
                    .map_err(|e| RemuxError::Io(format!("Failed to seek FLAC: {e}")))?;
            }
            _ => {
                if keep_extra_blocks && block_type != 1 {
                    kept_bytes = kept_bytes.saturating_add(block_len);
                    if kept_bytes > FLAC_STREAM_MAX_KEPT_METADATA {
                        return Err(RemuxError::InvalidInput(
                            "FLAC metadata blocks exceed streaming limit".into(),
                        ));
                    }
                    let mut payload = vec![0u8; block_len];
                    if !read_exact_or_eof(file, &mut payload)
                        .map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?
                    {
                        return Err(RemuxError::CorruptContainer(
                            "Truncated FLAC metadata block payload".into(),
                        ));
                    }
                    extra_blocks.push((block_type, payload));
                } else {
                    file.seek(SeekFrom::Start(next_pos))
                        .map_err(|e| RemuxError::Io(format!("Failed to seek FLAC: {e}")))?;
                }
            }
        }
        pos = next_pos;
        is_first_block = false;
    }

    let stream_info = stream_info
        .ok_or_else(|| RemuxError::CorruptContainer("Missing FLAC STREAMINFO block".into()))?;

    Ok(OwnedParsedNativeFlac {
        stream_info,
        has_seektable,
        extra_blocks,
        frames_offset: pos,
    })
}

fn is_truncated_frame_error(err: &RemuxError) -> bool {
    let msg = match err {
        RemuxError::Decode(m) | RemuxError::CorruptContainer(m) => m.as_str(),
        _ => return false,
    };
    msg.contains("EOF")
        || msg.contains("Truncated")
        || msg.contains("truncated")
        || msg.contains("Missing CRC-8")
}

struct FlacFrameReader {
    file: fs::File,
    buf: Vec<u8>,
    cursor: usize,
    stream_offset: u64,
    target_cap: usize,
    eof: bool,
}

impl FlacFrameReader {
    fn new(file: fs::File, max_frame_size_hint: u32) -> Self {
        let hint = (max_frame_size_hint as usize).saturating_add(64);
        let target_cap = hint.clamp(FLAC_STREAM_INITIAL_BUF, FLAC_STREAM_MAX_FRAME_BUF);
        Self {
            file,
            buf: Vec::with_capacity(target_cap),
            cursor: 0,
            stream_offset: 0,
            target_cap,
            eof: false,
        }
    }

    fn compact(&mut self) {
        if self.cursor > 0 {
            let remaining = self.buf.len() - self.cursor;
            if remaining > 0 {
                self.buf.copy_within(self.cursor.., 0);
            }
            self.buf.truncate(remaining);
            self.cursor = 0;
        }
    }

    fn read_up_to(&mut self, target_len: usize) -> Result<usize, RemuxError> {
        if self.eof {
            return Ok(0);
        }
        let desired = target_len.min(FLAC_STREAM_MAX_FRAME_BUF);
        if self.buf.len() >= desired {
            return Ok(0);
        }
        let old_len = self.buf.len();
        self.buf.resize(desired, 0);
        let mut total_read = 0usize;
        while old_len + total_read < desired {
            match self.file.read(&mut self.buf[old_len + total_read..desired]) {
                Ok(0) => {
                    self.eof = true;
                    break;
                }
                Ok(n) => total_read += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.buf.truncate(old_len + total_read);
                    return Err(RemuxError::Io(format!("Failed to read FLAC stream: {e}")));
                }
            }
        }
        self.buf.truncate(old_len + total_read);
        Ok(total_read)
    }

    fn ensure_buffered(&mut self) -> Result<bool, RemuxError> {
        let remaining = self.buf.len() - self.cursor;
        if !self.eof && remaining < FLAC_STREAM_REFILL_THRESHOLD {
            self.compact();
            let target = self
                .target_cap
                .max(self.buf.len() + FLAC_STREAM_REFILL_THRESHOLD);
            self.read_up_to(target)?;
        }
        Ok(self.cursor < self.buf.len())
    }

    fn grow_and_read_more(&mut self) -> Result<bool, RemuxError> {
        if self.eof {
            return Ok(false);
        }
        self.compact();
        if self.buf.len() >= FLAC_STREAM_MAX_FRAME_BUF {
            return Ok(false);
        }
        let next_target = (self.buf.len().max(self.target_cap) * 2).min(FLAC_STREAM_MAX_FRAME_BUF);
        let next_target = if next_target <= self.buf.len() {
            FLAC_STREAM_MAX_FRAME_BUF
        } else {
            next_target
        };
        let n = self.read_up_to(next_target)?;
        Ok(n > 0)
    }

    fn next_frame<T>(
        &mut self,
        mut parse_fn: impl FnMut(&[u8], usize, u64) -> Result<(usize, T), RemuxError>,
    ) -> Result<Option<(u64, usize, T)>, RemuxError> {
        if !self.ensure_buffered()? {
            return Ok(None);
        }
        loop {
            match parse_fn(&self.buf, self.cursor, self.stream_offset) {
                Ok((end, val)) => {
                    let frame_len = end - self.cursor;
                    let frame_offset = self.stream_offset;
                    self.cursor = end;
                    self.stream_offset += frame_len as u64;
                    return Ok(Some((frame_offset, frame_len, val)));
                }
                Err(err) if !self.eof && is_truncated_frame_error(&err) => {
                    if self.grow_and_read_more()? {
                        continue;
                    }
                    return Err(err);
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn into_file(self) -> fs::File {
        self.file
    }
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
        match scan_single_flac_frame(bytes, cursor, si) {
            Ok((end, header, crc_ok)) => {
                if !crc_ok {
                    crc_mismatches = crc_mismatches.saturating_add(1);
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

    let sample_count_matches = validate_total_samples(si, decoded_total_samples).is_ok();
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

/// Streaming file-path verifier for native `.flac` structural and frame-level integrity
/// (headers, CRC-8, CRC-16, sample count) using a bounded sliding read buffer.
pub fn verify_flac_integrity(path: &Path) -> Result<FlacIntegrityResult, RemuxError> {
    let mut file =
        fs::File::open(path).map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?;
    let file_size = file
        .metadata()
        .map_err(|e| RemuxError::Io(format!("Failed to read FLAC: {e}")))?
        .len();

    let parsed = match read_native_flac_headers_from_file(&mut file, file_size, false) {
        Ok(p) => p,
        Err(RemuxError::Io(msg)) => return Err(RemuxError::Io(msg)),
        Err(err) => {
            return Ok(FlacIntegrityResult {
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
            });
        }
    };

    let si = &parsed.stream_info;
    let mut reader = FlacFrameReader::new(file, si.max_frame_size);
    let mut frame_count: u64 = 0;
    let mut decoded_total_samples: u64 = 0;
    let mut crc_mismatches: u32 = 0;

    loop {
        match reader.next_frame(|buf, cursor, _stream_off| {
            let (end, header, crc_ok) = scan_single_flac_frame(buf, cursor, si)?;
            Ok((end, (header, crc_ok)))
        }) {
            Ok(Some((_off, _len, (header, crc_ok)))) => {
                if !crc_ok {
                    crc_mismatches = crc_mismatches.saturating_add(1);
                }
                frame_count += 1;
                decoded_total_samples += header.block_size as u64;
            }
            Ok(None) => break,
            Err(RemuxError::Io(msg)) => return Err(RemuxError::Io(msg)),
            Err(err) => {
                return Ok(FlacIntegrityResult {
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
                });
            }
        }
    }

    let sample_count_matches = validate_total_samples(si, decoded_total_samples).is_ok();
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

    Ok(FlacIntegrityResult {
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
    })
}

// ---------------------------------------------------------------------------
// Native FLAC / WAV / fMP4-FLAC Decoder -> Mono f32 PCM
// ---------------------------------------------------------------------------

fn validate_total_samples(info: &FlacStreamInfo, total: u64) -> Result<(), RemuxError> {
    if total == 0
        || total > 0xF_FFFF_FFFF
        || (info.total_samples != 0 && info.total_samples != total)
    {
        return Err(RemuxError::CorruptContainer(format!(
            "Invalid FLAC sample count: decoded {total}, STREAMINFO declared {}",
            info.total_samples
        )));
    }
    Ok(())
}

const MAX_MONO_SAMPLES: usize = 64 * 1024 * 1024;

fn check_mono_sample_count(count: u64) -> Result<(), RemuxError> {
    if count > MAX_MONO_SAMPLES as u64 {
        return Err(RemuxError::InvalidInput(
            "Decoded mono PCM exceeds the 64 Mi sample limit".into(),
        ));
    }
    Ok(())
}

fn decode_flac_frames_to_mono<'a>(
    stream_info: &FlacStreamInfo,
    buffers: impl IntoIterator<Item = &'a [u8]>,
    one_frame_per_buffer: bool,
) -> Result<DecodedPcmMono, RemuxError> {
    check_mono_sample_count(stream_info.total_samples)?;
    let mut mono = Vec::new();
    let scale = 1.0f32 / ((1i64 << (stream_info.bits_per_sample.saturating_sub(1))) as f32);
    for frames_bytes in buffers {
        let mut cursor = 0usize;
        while cursor < frames_bytes.len() {
            let (end, header, ch_samples, crc_ok) =
                decode_single_flac_frame(frames_bytes, cursor, stream_info)?;
            if !crc_ok {
                return Err(RemuxError::Decode(format!(
                    "FLAC frame CRC-16 mismatch at byte offset {cursor}"
                )));
            }
            if one_frame_per_buffer && end != frames_bytes.len() {
                return Err(RemuxError::Decode(
                    "An MP4 sample must contain one complete FLAC frame".into(),
                ));
            }
            let n = header.block_size as usize;
            let new_len = mono.len() + n;
            check_mono_sample_count(new_len as u64)?;
            if stream_info.total_samples != 0 && new_len as u64 > stream_info.total_samples {
                return Err(RemuxError::CorruptContainer(
                    "Decoded FLAC exceeds the STREAMINFO sample count".into(),
                ));
            }
            if new_len > mono.capacity() {
                let capacity = (mono.capacity() * 2).max(new_len).min(MAX_MONO_SAMPLES);
                mono.try_reserve_exact(capacity - mono.len())
                    .map_err(|err| {
                        RemuxError::Decode(format!("Cannot allocate mono PCM: {err}"))
                    })?;
            }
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
    }

    let total_samples_per_channel = mono.len() as u64;
    validate_total_samples(stream_info, total_samples_per_channel)?;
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

struct WavInfo<'a> {
    audio_format: u16,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    bps_bytes: usize,
    frame_stride: usize,
    frame_count: usize,
    data: &'a [u8],
}

fn parse_wav_info(bytes: &[u8]) -> Result<WavInfo<'_>, RemuxError> {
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
        let chunk_end = cursor
            .checked_add(size)
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| RemuxError::CorruptContainer("Truncated WAV chunk".into()))?;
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

    if !matches!(
        (audio_format, bits_per_sample),
        (1, 8 | 16 | 24 | 32) | (3, 32)
    ) {
        return Err(RemuxError::UnsupportedFormat(format!(
            "Unsupported WAV format={audio_format}, bits={bits_per_sample}"
        )));
    }
    let bps_bytes = (bits_per_sample as usize) / 8;
    let frame_stride = bps_bytes * (channels as usize);
    if data.is_empty() || !data.len().is_multiple_of(frame_stride) {
        return Err(RemuxError::CorruptContainer(
            "WAV contains empty or partial PCM frames".into(),
        ));
    }
    let frame_count = data.len() / frame_stride;
    Ok(WavInfo {
        audio_format,
        channels,
        sample_rate,
        bits_per_sample,
        bps_bytes,
        frame_stride,
        frame_count,
        data,
    })
}

#[inline]
fn decode_wav_frame_mono(info: &WavInfo<'_>, frame_idx: usize) -> Result<f32, RemuxError> {
    let mut sum = 0.0f64;
    let base = frame_idx * info.frame_stride;
    for c in 0..(info.channels as usize) {
        let off = base + c * info.bps_bytes;
        let sample = match (info.audio_format, info.bits_per_sample) {
            (1, 8) => ((info.data[off] as i16) - 128) as f32 / 128.0,
            (1, 16) => {
                let v = i16::from_le_bytes([info.data[off], info.data[off + 1]]);
                v as f32 / 32_768.0
            }
            (1, 24) => {
                let b0 = info.data[off] as i32;
                let b1 = info.data[off + 1] as i32;
                let b2 = (info.data[off + 2] as i8) as i32;
                let v = (b2 << 16) | (b1 << 8) | b0;
                v as f32 / 8_388_608.0
            }
            (1, 32) => {
                let v = i32::from_le_bytes([
                    info.data[off],
                    info.data[off + 1],
                    info.data[off + 2],
                    info.data[off + 3],
                ]);
                (v as f64 / 2_147_483_648.0) as f32
            }
            (3, 32) => f32::from_le_bytes([
                info.data[off],
                info.data[off + 1],
                info.data[off + 2],
                info.data[off + 3],
            ]),
            _ => {
                return Err(RemuxError::UnsupportedFormat(format!(
                    "Unsupported WAV format={}, bits={}",
                    info.audio_format, info.bits_per_sample
                )));
            }
        };
        if !sample.is_finite() {
            return Err(RemuxError::CorruptContainer(
                "WAV contains non-finite PCM samples".into(),
            ));
        }
        sum += f64::from(sample);
    }
    Ok((sum / f64::from(info.channels)) as f32)
}

pub(crate) fn decode_wav_bytes_to_mono(bytes: &[u8]) -> Result<DecodedPcmMono, RemuxError> {
    let info = parse_wav_info(bytes)?;
    check_mono_sample_count(info.frame_count as u64)?;
    let mut mono = Vec::new();
    mono.try_reserve_exact(info.frame_count)
        .map_err(|err| RemuxError::Decode(format!("Cannot allocate mono PCM: {err}")))?;

    for f in 0..info.frame_count {
        mono.push(decode_wav_frame_mono(&info, f)?);
    }

    let total_samples_per_channel = mono.len() as u64;
    Ok(DecodedPcmMono {
        samples: mono,
        sample_rate: info.sample_rate,
        channels: info.channels as u32,
        bit_depth: info.bits_per_sample as u32,
        container: "WAV".to_string(),
        codec: if info.audio_format == 3 {
            "PCM Float"
        } else {
            "PCM"
        }
        .to_string(),
        total_samples_per_channel,
    })
}

fn decode_wav_windows_for_audit(
    bytes: &[u8],
    window_len: usize,
    select_offsets: impl FnOnce(usize) -> Vec<usize>,
) -> Result<Option<AuditPcmWindows>, RemuxError> {
    if window_len == 0 {
        return Ok(None);
    }
    let info = parse_wav_info(bytes)?;
    let offsets = select_offsets(info.frame_count);
    let mut windows = Vec::with_capacity(offsets.len());
    for start in offsets {
        let len = info.frame_count.saturating_sub(start).min(window_len);
        let mut win = Vec::with_capacity(len);
        for f in start..start + len {
            win.push(decode_wav_frame_mono(&info, f)?);
        }
        windows.push(win);
    }
    Ok(Some(AuditPcmWindows {
        windows,
        sample_rate: info.sample_rate,
        bit_depth: info.bits_per_sample as u32,
        container: "WAV".to_string(),
        codec: if info.audio_format == 3 {
            "PCM Float"
        } else {
            "PCM"
        }
        .to_string(),
        total_samples_per_channel: info.frame_count as u64,
    }))
}

pub(crate) struct AuditPcmWindows {
    pub(crate) windows: Vec<Vec<f32>>,
    pub(crate) sample_rate: u32,
    pub(crate) bit_depth: u32,
    pub(crate) container: String,
    pub(crate) codec: String,
    pub(crate) total_samples_per_channel: u64,
}

fn decode_flac_windows_for_audit<'a>(
    stream_info: &FlacStreamInfo,
    buffers: impl IntoIterator<Item = &'a [u8]>,
    one_frame_per_buffer: bool,
    window_len: usize,
    select_offsets: impl FnOnce(usize) -> Vec<usize>,
) -> Result<Option<AuditPcmWindows>, RemuxError> {
    if stream_info.total_samples == 0 || window_len == 0 {
        return Ok(None);
    }
    let declared_total = usize::try_from(stream_info.total_samples).map_err(|_| {
        RemuxError::InvalidInput("FLAC sample count exceeds platform bounds".into())
    })?;
    let offsets = select_offsets(declared_total);
    let mut windows: Vec<Vec<f32>> = offsets
        .iter()
        .map(|&start| {
            let len = declared_total.saturating_sub(start).min(window_len);
            vec![0.0f32; len]
        })
        .collect();

    let scale = 1.0f32 / ((1i64 << (stream_info.bits_per_sample.saturating_sub(1))) as f32);
    let mut first_active = 0usize;
    let mut frame_start = 0usize;

    for frames_bytes in buffers {
        let mut cursor = 0usize;
        while cursor < frames_bytes.len() {
            let header = parse_flac_frame_header(frames_bytes, cursor, stream_info)?;
            let n = header.block_size as usize;
            let frame_end_sample = frame_start
                .checked_add(n)
                .ok_or_else(|| RemuxError::CorruptContainer("FLAC sample count overflow".into()))?;
            if frame_end_sample > declared_total {
                return Err(RemuxError::CorruptContainer(
                    "Decoded FLAC exceeds the STREAMINFO sample count".into(),
                ));
            }
            while first_active < offsets.len()
                && offsets[first_active].saturating_add(windows[first_active].len()) <= frame_start
            {
                first_active += 1;
            }
            let overlaps = first_active < offsets.len() && offsets[first_active] < frame_end_sample;

            let end = if overlaps {
                let (end, _header, ch_samples, crc_ok) =
                    decode_single_flac_frame_with_header(frames_bytes, cursor, header)?;
                if !crc_ok {
                    return Err(RemuxError::Decode(format!(
                        "FLAC frame CRC-16 mismatch at byte offset {cursor}"
                    )));
                }
                let ch_count = ch_samples.len().max(1) as f32;
                for w_idx in first_active..offsets.len() {
                    let w_start = offsets[w_idx];
                    if w_start >= frame_end_sample {
                        break;
                    }
                    let w_end = w_start + windows[w_idx].len();
                    let copy_start = frame_start.max(w_start);
                    let copy_end = frame_end_sample.min(w_end);
                    for s in copy_start..copy_end {
                        let f_i = s - frame_start;
                        let mut sum = 0.0f32;
                        for ch in &ch_samples {
                            sum += (ch[f_i] as f32) * scale;
                        }
                        windows[w_idx][s - w_start] = sum / ch_count;
                    }
                }
                end
            } else {
                let (end, crc_ok) =
                    scan_single_flac_frame_with_header(frames_bytes, cursor, &header)?;
                if !crc_ok {
                    return Err(RemuxError::Decode(format!(
                        "FLAC frame CRC-16 mismatch at byte offset {cursor}"
                    )));
                }
                end
            };

            if one_frame_per_buffer && end != frames_bytes.len() {
                return Err(RemuxError::Decode(
                    "An MP4 sample must contain one complete FLAC frame".into(),
                ));
            }
            frame_start = frame_end_sample;
            cursor = end;
        }
    }

    let total_samples_per_channel = frame_start as u64;
    validate_total_samples(stream_info, total_samples_per_channel)?;
    Ok(Some(AuditPcmWindows {
        windows,
        sample_rate: stream_info.sample_rate,
        bit_depth: stream_info.bits_per_sample,
        container: "Native FLAC".to_string(),
        codec: "FLAC".to_string(),
        total_samples_per_channel,
    }))
}

/// Decode only the requested PCM windows from FLAC / fMP4-FLAC containers for acoustic audit.
/// Returns `Ok(None)` when the container should fall back to `decode_audio_bytes_to_mono`
/// (e.g., WAV or FLAC with unknown STREAMINFO `total_samples == 0`).
pub(crate) fn decode_flac_audit_windows(
    bytes: &[u8],
    window_len: usize,
    select_offsets: impl FnOnce(usize) -> Vec<usize>,
) -> Result<Option<AuditPcmWindows>, RemuxError> {
    if bytes.starts_with(b"fLaC") {
        let parsed = parse_native_flac_headers(bytes)?;
        return decode_flac_windows_for_audit(
            &parsed.stream_info,
            [&bytes[parsed.frames_offset..]],
            false,
            window_len,
            select_offsets,
        );
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return decode_wav_windows_for_audit(bytes, window_len, select_offsets);
    }
    if is_mp4_container(bytes) {
        let extracted = extract_flac_from_fmp4(bytes)?;
        let Some(mut decoded) = decode_flac_windows_for_audit(
            &extracted.stream_info,
            extracted.frames,
            true,
            window_len,
            select_offsets,
        )?
        else {
            return Ok(None);
        };
        decoded.container = extracted.container_label;
        return Ok(Some(decoded));
    }
    Err(RemuxError::UnsupportedFormat(
        "Unsupported audio bitstream for pure-Rust PCM decoding".into(),
    ))
}

struct StreamWavInfo {
    audio_format: u16,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    bps_bytes: usize,
    frame_stride: usize,
    frame_count: usize,
    data_offset: u64,
}

fn parse_wav_info_from_file(
    file: &mut fs::File,
    file_size: u64,
) -> Result<StreamWavInfo, RemuxError> {
    let mut riff = [0u8; 12];
    if file_size < 44
        || !read_exact_or_eof(file, &mut riff)
            .map_err(|e| RemuxError::Io(format!("Failed to read WAV header: {e}")))?
        || &riff[0..4] != b"RIFF"
        || &riff[8..12] != b"WAVE"
    {
        return Err(RemuxError::UnsupportedFormat("Not a RIFF/WAVE file".into()));
    }

    let mut pos: u64 = 12;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_span: Option<(u64, u64)> = None;

    while pos + 8 <= file_size {
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| RemuxError::Io(format!("Failed to seek WAV chunk: {e}")))?;
        let mut hdr = [0u8; 8];
        if !read_exact_or_eof(file, &mut hdr)
            .map_err(|e| RemuxError::Io(format!("Failed to read WAV chunk header: {e}")))?
        {
            break;
        }
        let id = &hdr[0..4];
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let payload_start = pos + 8;
        let chunk_end = payload_start
            .checked_add(size)
            .filter(|&end| end <= file_size)
            .ok_or_else(|| RemuxError::CorruptContainer("Truncated WAV chunk".into()))?;
        if id == b"fmt " && size >= 16 {
            let to_read = (size as usize).min(40);
            let mut fmt_buf = [0u8; 40];
            if !read_exact_or_eof(file, &mut fmt_buf[..to_read])
                .map_err(|e| RemuxError::Io(format!("Failed to read WAV fmt chunk: {e}")))?
            {
                return Err(RemuxError::CorruptContainer("Truncated WAV chunk".into()));
            }
            audio_format = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
            sample_rate = u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
            if audio_format == 0xFFFE && to_read >= 40 {
                audio_format = u16::from_le_bytes([fmt_buf[24], fmt_buf[25]]);
            }
        } else if id == b"data" {
            data_span = Some((payload_start, size));
        }
        pos = chunk_end.saturating_add(size & 1);
    }

    let (data_offset, data_len_u64) =
        data_span.ok_or_else(|| RemuxError::CorruptContainer("WAV missing data chunk".into()))?;
    if channels == 0 || sample_rate == 0 {
        return Err(RemuxError::CorruptContainer("Invalid WAV fmt chunk".into()));
    }
    if !matches!(
        (audio_format, bits_per_sample),
        (1, 8 | 16 | 24 | 32) | (3, 32)
    ) {
        return Err(RemuxError::UnsupportedFormat(format!(
            "Unsupported WAV format={audio_format}, bits={bits_per_sample}"
        )));
    }
    let bps_bytes = (bits_per_sample as usize) / 8;
    let frame_stride = bps_bytes * (channels as usize);
    let data_len = usize::try_from(data_len_u64)
        .map_err(|_| RemuxError::InvalidInput("WAV data chunk exceeds platform bounds".into()))?;
    if data_len == 0 || !data_len.is_multiple_of(frame_stride) {
        return Err(RemuxError::CorruptContainer(
            "WAV contains empty or partial PCM frames".into(),
        ));
    }
    let frame_count = data_len / frame_stride;
    Ok(StreamWavInfo {
        audio_format,
        channels,
        sample_rate,
        bits_per_sample,
        bps_bytes,
        frame_stride,
        frame_count,
        data_offset,
    })
}

fn decode_wav_windows_for_audit_file(
    file: &mut fs::File,
    file_size: u64,
    window_len: usize,
    select_offsets: impl FnOnce(usize) -> Vec<usize>,
) -> Result<Option<AuditPcmWindows>, RemuxError> {
    if window_len == 0 {
        return Ok(None);
    }
    let info = parse_wav_info_from_file(file, file_size)?;
    let offsets = select_offsets(info.frame_count);
    let mut windows = Vec::with_capacity(offsets.len());
    let mut raw_buf = Vec::new();
    for start in offsets {
        let len = info.frame_count.saturating_sub(start).min(window_len);
        let byte_len = len * info.frame_stride;
        raw_buf.resize(byte_len, 0);
        let seek_pos = info.data_offset + (start as u64) * (info.frame_stride as u64);
        file.seek(SeekFrom::Start(seek_pos))
            .map_err(|e| RemuxError::Io(format!("Failed to seek WAV data: {e}")))?;
        if !read_exact_or_eof(file, &mut raw_buf)
            .map_err(|e| RemuxError::Io(format!("Failed to read WAV PCM window: {e}")))?
        {
            return Err(RemuxError::CorruptContainer("Truncated WAV chunk".into()));
        }
        let slice_info = WavInfo {
            audio_format: info.audio_format,
            channels: info.channels,
            sample_rate: info.sample_rate,
            bits_per_sample: info.bits_per_sample,
            bps_bytes: info.bps_bytes,
            frame_stride: info.frame_stride,
            frame_count: len,
            data: &raw_buf,
        };
        let mut win = Vec::with_capacity(len);
        for f in 0..len {
            win.push(decode_wav_frame_mono(&slice_info, f)?);
        }
        windows.push(win);
    }
    Ok(Some(AuditPcmWindows {
        windows,
        sample_rate: info.sample_rate,
        bit_depth: info.bits_per_sample as u32,
        container: "WAV".to_string(),
        codec: if info.audio_format == 3 {
            "PCM Float"
        } else {
            "PCM"
        }
        .to_string(),
        total_samples_per_channel: info.frame_count as u64,
    }))
}

fn decode_native_flac_windows_for_audit_file(
    file: fs::File,
    file_size: u64,
    window_len: usize,
    select_offsets: impl FnOnce(usize) -> Vec<usize>,
) -> Result<Option<AuditPcmWindows>, RemuxError> {
    let mut file = file;
    let parsed = read_native_flac_headers_from_file(&mut file, file_size, false)?;
    let stream_info = &parsed.stream_info;
    if stream_info.total_samples == 0 || window_len == 0 {
        return Ok(None);
    }
    let declared_total = usize::try_from(stream_info.total_samples).map_err(|_| {
        RemuxError::InvalidInput("FLAC sample count exceeds platform bounds".into())
    })?;
    let offsets = select_offsets(declared_total);
    let mut windows: Vec<Vec<f32>> = offsets
        .iter()
        .map(|&start| {
            let len = declared_total.saturating_sub(start).min(window_len);
            vec![0.0f32; len]
        })
        .collect();

    let scale = 1.0f32 / ((1i64 << (stream_info.bits_per_sample.saturating_sub(1))) as f32);
    let mut first_active = 0usize;
    let mut frame_start = 0usize;
    let mut reader = FlacFrameReader::new(file, stream_info.max_frame_size);

    while let Some((_off, _len, (frame_end_sample, decoded_ch))) =
        reader.next_frame(|buf, cursor, stream_off| {
            let header = parse_flac_frame_header(buf, cursor, stream_info)?;
            let n = header.block_size as usize;
            let frame_end_sample = frame_start
                .checked_add(n)
                .ok_or_else(|| RemuxError::CorruptContainer("FLAC sample count overflow".into()))?;
            if frame_end_sample > declared_total {
                return Err(RemuxError::CorruptContainer(
                    "Decoded FLAC exceeds the STREAMINFO sample count".into(),
                ));
            }
            let mut active = first_active;
            while active < offsets.len()
                && offsets[active].saturating_add(windows[active].len()) <= frame_start
            {
                active += 1;
            }
            let overlaps = active < offsets.len() && offsets[active] < frame_end_sample;
            if overlaps {
                let (end, _header, ch_samples, crc_ok) =
                    decode_single_flac_frame_with_header(buf, cursor, header)?;
                if !crc_ok {
                    return Err(RemuxError::Decode(format!(
                        "FLAC frame CRC-16 mismatch at byte offset {stream_off}"
                    )));
                }
                Ok((end, (frame_end_sample, Some(ch_samples))))
            } else {
                let (end, crc_ok) = scan_single_flac_frame_with_header(buf, cursor, &header)?;
                if !crc_ok {
                    return Err(RemuxError::Decode(format!(
                        "FLAC frame CRC-16 mismatch at byte offset {stream_off}"
                    )));
                }
                Ok((end, (frame_end_sample, None)))
            }
        })?
    {
        while first_active < offsets.len()
            && offsets[first_active].saturating_add(windows[first_active].len()) <= frame_start
        {
            first_active += 1;
        }
        if let Some(ch_samples) = decoded_ch {
            let ch_count = ch_samples.len().max(1) as f32;
            for w_idx in first_active..offsets.len() {
                let w_start = offsets[w_idx];
                if w_start >= frame_end_sample {
                    break;
                }
                let w_end = w_start + windows[w_idx].len();
                let copy_start = frame_start.max(w_start);
                let copy_end = frame_end_sample.min(w_end);
                for s in copy_start..copy_end {
                    let f_i = s - frame_start;
                    let mut sum = 0.0f32;
                    for ch in &ch_samples {
                        sum += (ch[f_i] as f32) * scale;
                    }
                    windows[w_idx][s - w_start] = sum / ch_count;
                }
            }
        }
        frame_start = frame_end_sample;
    }

    let total_samples_per_channel = frame_start as u64;
    validate_total_samples(stream_info, total_samples_per_channel)?;
    Ok(Some(AuditPcmWindows {
        windows,
        sample_rate: stream_info.sample_rate,
        bit_depth: stream_info.bits_per_sample,
        container: "Native FLAC".to_string(),
        codec: "FLAC".to_string(),
        total_samples_per_channel,
    }))
}

/// Stream only the requested PCM windows from native FLAC or RIFF/WAVE files on disk
/// without loading the entire audio file into memory.
/// Returns `Ok(None)` when the caller should fall back to bounded in-memory decoding
/// (e.g., FLAC with `total_samples == 0` or non-streaming containers like fMP4-FLAC).
pub(crate) fn decode_flac_audit_windows_file(
    path: &Path,
    window_len: usize,
    select_offsets: impl FnOnce(usize) -> Vec<usize>,
) -> Result<Option<AuditPcmWindows>, RemuxError> {
    let mut file =
        fs::File::open(path).map_err(|e| RemuxError::Io(format!("Failed to open audio: {e}")))?;
    let file_size = file
        .metadata()
        .map_err(|e| RemuxError::Io(format!("Failed to stat audio: {e}")))?
        .len();
    let mut sniff = [0u8; 12];
    let sniff_len = file
        .read(&mut sniff)
        .map_err(|e| RemuxError::Io(format!("Failed to sniff audio header: {e}")))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| RemuxError::Io(format!("Failed to rewind audio: {e}")))?;

    if sniff_len >= 4 && &sniff[0..4] == b"fLaC" {
        return decode_native_flac_windows_for_audit_file(
            file,
            file_size,
            window_len,
            select_offsets,
        );
    }
    if sniff_len >= 12 && &sniff[0..4] == b"RIFF" && &sniff[8..12] == b"WAVE" {
        return decode_wav_windows_for_audit_file(&mut file, file_size, window_len, select_offsets);
    }
    Ok(None)
}

/// Decode supported lossless container bytes (`Native FLAC`, `fMP4/DASH FLAC`, or `WAV`) to mono `f32` PCM.
/// The decoded output is bounded to 64 Mi samples.
pub fn decode_audio_bytes_to_mono(bytes: &[u8]) -> Result<DecodedPcmMono, RemuxError> {
    if bytes.starts_with(b"fLaC") {
        let parsed = parse_native_flac_headers(bytes)?;
        return decode_flac_frames_to_mono(
            &parsed.stream_info,
            [&bytes[parsed.frames_offset..]],
            false,
        );
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return decode_wav_bytes_to_mono(bytes);
    }
    if is_mp4_container(bytes) {
        let extracted = extract_flac_from_fmp4(bytes)?;
        let mut decoded =
            decode_flac_frames_to_mono(&extracted.stream_info, extracted.frames, true)?;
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
pub(crate) struct Mp4Box<'a> {
    pub(crate) box_type: [u8; 4],
    file_offset: usize,
    pub(crate) payload_offset: usize,
    pub(crate) payload: &'a [u8],
}

pub(crate) fn read_mp4_box(bytes: &[u8], start: usize, end: usize) -> Option<(Mp4Box<'_>, usize)> {
    let remaining = bytes.get(start..end)?;
    let size32 = read_be_u32(remaining, 0)? as usize;
    let box_type: [u8; 4] = remaining.get(4..8)?.try_into().ok()?;

    let (box_size, mut header_size) = if size32 == 1 {
        let size64 = usize::try_from(read_be_u64(remaining, 8)?).ok()?;
        (size64, 16usize)
    } else if size32 == 0 {
        (remaining.len(), 8usize)
    } else {
        (size32, 8usize)
    };

    if &box_type == b"uuid" {
        header_size += 16;
    }
    let payload = remaining.get(header_size..box_size)?;

    Some((
        Mp4Box {
            box_type,
            file_offset: start,
            payload_offset: start + header_size,
            payload,
        },
        start + box_size,
    ))
}

fn read_mp4_boxes(bytes: &[u8]) -> Option<Vec<Mp4Box<'_>>> {
    let mut boxes = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let (bx, next) = read_mp4_box(bytes, cursor, bytes.len())?;
        boxes.push(bx);
        cursor = next;
    }
    Some(boxes)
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
    let mut is_dash_brand = false;
    let mut has_moof_or_sidx = false;
    let mut has_flac_entry = false;

    let is_dash = |brand: &[u8]| {
        matches!(
            brand,
            b"dash" | b"cmfc" | b"iso5" | b"iso6" | b"iso8" | b"mp41" | b"msdh" | b"msix"
        )
    };
    let mut cursor = 0;
    while let Some((bx, next)) = read_mp4_box(bytes, cursor, bytes.len()) {
        if &bx.box_type == b"ftyp" && bx.payload.len() >= 8 {
            is_dash_brand |= is_dash(&bx.payload[..4])
                || bx.payload[8..]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|brand| is_dash(brand));
        } else if &bx.box_type == b"moof" || &bx.box_type == b"sidx" || &bx.box_type == b"styp" {
            has_moof_or_sidx = true;
        } else if &bx.box_type == b"moov" {
            has_flac_entry |= matches!(find_flac_dfla_in_moov(bx.payload), Ok(Some(_)));
        }
        cursor = next;
    }

    if has_moof_or_sidx || is_dash_brand {
        "fMP4/DASH".to_string()
    } else if has_flac_entry {
        "M4A/FLAC".to_string()
    } else {
        "M4A/AAC".to_string()
    }
}

struct DflaMetadata<'a> {
    stream_info: FlacStreamInfo,
    extra_blocks: Vec<(u8, &'a [u8])>,
}

fn parse_dfla_payload(payload: &[u8]) -> Option<DflaMetadata<'_>> {
    let blocks = payload.strip_prefix(&[0; 4])?;
    let mut parsed = parse_flac_metadata_blocks(blocks).ok()?;
    if parsed.frames_offset != blocks.len() {
        return None;
    }
    parsed
        .other_blocks
        .retain(|(kind, _)| !matches!(kind, 1 | 3));
    Some(DflaMetadata {
        stream_info: parsed.stream_info,
        extra_blocks: parsed.other_blocks,
    })
}

fn corrupt_mp4(message: &str) -> RemuxError {
    RemuxError::CorruptContainer(message.into())
}

fn find_dfla_in_stsd(stsd_payload: &[u8]) -> Result<Option<DflaMetadata<'_>>, RemuxError> {
    let entry_count = read_be_u32(stsd_payload, 4)
        .ok_or_else(|| corrupt_mp4("Truncated MP4 sample description"))?
        as usize;
    let entries = read_mp4_boxes(&stsd_payload[8..])
        .ok_or_else(|| corrupt_mp4("Invalid MP4 sample description entries"))?;
    if entry_count != entries.len() {
        return Err(corrupt_mp4("Incorrect MP4 sample description entry count"));
    }
    let Some(entry) = entries.iter().find(|entry| &entry.box_type == b"fLaC") else {
        return Ok(None);
    };
    let children = entry
        .payload
        .get(28..)
        .and_then(read_mp4_boxes)
        .ok_or_else(|| corrupt_mp4("Invalid fLaC sample entry"))?;
    let mut configs = children
        .iter()
        .filter(|child| matches!(&child.box_type, b"dfLa" | b"dfla"));
    let config = configs
        .next()
        .ok_or_else(|| corrupt_mp4("fLaC sample entry is missing dfLa metadata"))?;
    if configs.next().is_some() {
        return Err(corrupt_mp4("fLaC sample entry has duplicate dfLa metadata"));
    }
    let dfla = parse_dfla_payload(config.payload)
        .ok_or_else(|| corrupt_mp4("Invalid dfLa metadata or FLAC STREAMINFO"))?;
    let info = &dfla.stream_info;
    let channels = u16::from_be_bytes([entry.payload[16], entry.payload[17]]);
    let bits = u16::from_be_bytes([entry.payload[18], entry.payload[19]]);
    let rate_field =
        read_be_u32(entry.payload, 24).ok_or_else(|| corrupt_mp4("Truncated fLaC sample rate"))?;
    let rate = rate_field >> 16;
    // The 16.16 field cannot represent higher rates exactly. ISO FLAC allows
    // an integer divisor of the actual rate, or 65535 as a fallback.
    let valid_rate = rate_field & 0xFFFF == 0
        && rate != 0
        && (rate == info.sample_rate
            || (info.sample_rate > u32::from(u16::MAX)
                && (rate == u32::from(u16::MAX) || info.sample_rate.is_multiple_of(rate))));
    if !valid_rate
        || u32::from(channels) != info.channels
        || u32::from(bits) != info.bits_per_sample
    {
        return Err(corrupt_mp4(
            "fLaC sample rate, channel count, or bit depth disagrees with STREAMINFO",
        ));
    }
    Ok(Some(dfla))
}

#[derive(Debug, Clone, Default)]
struct NonFragmentedTables<'a> {
    sample_sizes: SampleSizes<'a>,
    chunk_offsets: Vec<u64>,
    stsc: Vec<(u32, u32)>, // (first_chunk_1based, samples_per_chunk)
}

struct MoovTrackFlac<'a> {
    track_id: u32,
    dfla: DflaMetadata<'a>,
    trex_default_size: u32,
    non_frag: Option<NonFragmentedTables<'a>>,
}

#[derive(Debug, Clone, Default)]
struct SampleSizes<'a> {
    count: usize,
    fixed_size: u32,
    entries: &'a [u8],
}

impl SampleSizes<'_> {
    fn get(&self, index: usize) -> Option<u32> {
        if index >= self.count {
            None
        } else if self.fixed_size != 0 {
            Some(self.fixed_size)
        } else {
            read_be_u32(self.entries, index * 4)
        }
    }
}

fn parse_stsz(payload: &[u8]) -> Option<SampleSizes<'_>> {
    let fixed_size = read_be_u32(payload, 4)?;
    let count = read_be_u32(payload, 8)? as usize;
    let entries = payload.get(12..)?;
    let entry_width = if fixed_size == 0 { 4 } else { 0 };
    (count.checked_mul(entry_width)? == entries.len()).then_some(SampleSizes {
        count,
        fixed_size,
        entries,
    })
}

fn parse_stco(payload: &[u8]) -> Option<Vec<u64>> {
    if payload.len() < 8 {
        return None;
    }
    let count = read_be_u32(payload, 4)? as usize;
    if (payload.len() - 8) != count.checked_mul(4)? {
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
    if (payload.len() - 8) != count.checked_mul(8)? {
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
    if (payload.len() - 8) != count.checked_mul(12)? {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let first_chunk = read_be_u32(payload, 8 + i * 12)?;
        let samples_per_chunk = read_be_u32(payload, 12 + i * 12)?;
        out.push((first_chunk, samples_per_chunk));
    }
    if out.first().is_some_and(|&(first, _)| first != 1)
        || out.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        || out.iter().any(|&(_, samples)| samples == 0)
    {
        return None;
    }
    Some(out)
}

fn find_flac_dfla_in_moov(moov_payload: &[u8]) -> Result<Option<MoovTrackFlac<'_>>, RemuxError> {
    let children =
        read_mp4_boxes(moov_payload).ok_or_else(|| corrupt_mp4("Invalid MP4 moov box"))?;
    for trak in children.iter().filter(|bx| &bx.box_type == b"trak") {
        let track_children =
            read_mp4_boxes(trak.payload).ok_or_else(|| corrupt_mp4("Invalid MP4 trak box"))?;
        let Some(mdia) = track_children.iter().find(|bx| &bx.box_type == b"mdia") else {
            continue;
        };
        let Some(minf) = read_mp4_boxes(mdia.payload)
            .ok_or_else(|| corrupt_mp4("Invalid MP4 mdia box"))?
            .into_iter()
            .find(|bx| &bx.box_type == b"minf")
        else {
            continue;
        };
        let Some(stbl) = read_mp4_boxes(minf.payload)
            .ok_or_else(|| corrupt_mp4("Invalid MP4 minf box"))?
            .into_iter()
            .find(|bx| &bx.box_type == b"stbl")
        else {
            continue;
        };
        let tables =
            read_mp4_boxes(stbl.payload).ok_or_else(|| corrupt_mp4("Invalid MP4 stbl box"))?;
        let Some(stsd) = tables.iter().find(|bx| &bx.box_type == b"stsd") else {
            continue;
        };
        let Some(dfla) = find_dfla_in_stsd(stsd.payload)? else {
            continue;
        };

        let tkhd = track_children
            .iter()
            .find(|bx| &bx.box_type == b"tkhd")
            .ok_or_else(|| corrupt_mp4("FLAC track is missing its MP4 track header"))?;
        let track_id = match tkhd.payload.first() {
            Some(0) => read_be_u32(tkhd.payload, 12),
            Some(1) => read_be_u32(tkhd.payload, 20),
            _ => None,
        }
        .filter(|&id| id != 0)
        .ok_or_else(|| corrupt_mp4("Invalid FLAC track ID in MP4 track header"))?;
        let mut non_frag = NonFragmentedTables::default();
        for table in tables {
            match &table.box_type {
                b"stsz" => {
                    non_frag.sample_sizes = parse_stsz(table.payload)
                        .ok_or_else(|| corrupt_mp4("Invalid MP4 stsz box"))?
                }
                b"stco" => {
                    non_frag.chunk_offsets = parse_stco(table.payload)
                        .ok_or_else(|| corrupt_mp4("Invalid MP4 stco box"))?
                }
                b"co64" => {
                    non_frag.chunk_offsets = parse_co64(table.payload)
                        .ok_or_else(|| corrupt_mp4("Invalid MP4 co64 box"))?
                }
                b"stsc" => {
                    non_frag.stsc = parse_stsc(table.payload)
                        .ok_or_else(|| corrupt_mp4("Invalid MP4 stsc box"))?
                }
                _ => {}
            }
        }

        let mut trex_default_size = 0;
        if let Some(mvex) = children.iter().find(|bx| &bx.box_type == b"mvex") {
            for trex in read_mp4_boxes(mvex.payload)
                .ok_or_else(|| corrupt_mp4("Invalid MP4 mvex box"))?
                .into_iter()
                .filter(|bx| &bx.box_type == b"trex")
            {
                if trex.payload.len() != 24 {
                    return Err(corrupt_mp4("Invalid track defaults in MP4 trex box"));
                }
                if read_be_u32(trex.payload, 4) == Some(track_id) {
                    trex_default_size = read_be_u32(trex.payload, 16)
                        .ok_or_else(|| corrupt_mp4("Truncated trex sample size"))?;
                    break;
                }
            }
        }

        return Ok(Some(MoovTrackFlac {
            track_id,
            dfla,
            trex_default_size,
            non_frag: (non_frag.sample_sizes.count != 0).then_some(non_frag),
        }));
    }
    Ok(None)
}

pub(crate) fn mp4_flac_stream_info(bytes: &[u8]) -> Option<FlacStreamInfo> {
    let mut cursor = 0;
    while let Some((bx, next)) = read_mp4_box(bytes, cursor, bytes.len()) {
        if &bx.box_type == b"moov" {
            return Some(
                find_flac_dfla_in_moov(bx.payload)
                    .ok()
                    .flatten()?
                    .dfla
                    .stream_info,
            );
        }
        cursor = next;
    }
    None
}

struct ExtractedFmp4Flac<'a> {
    container_label: String,
    stream_info: FlacStreamInfo,
    extra_blocks: Vec<(u8, &'a [u8])>,
    frames: Vec<&'a [u8]>,
}

struct TrackFragmentHeader {
    track_id: u32,
    base_data_offset: Option<u64>,
    default_base_is_moof: bool,
    default_size: Option<u32>,
    duration_is_empty: bool,
}

fn parse_tfhd(payload: &[u8]) -> Option<TrackFragmentHeader> {
    let flags = read_be_u32(payload, 0)?;
    const KNOWN_FLAGS: u32 = 0x03_003B;
    if flags & !KNOWN_FLAGS != 0 {
        return None;
    }
    let track_id = read_be_u32(payload, 4)?;
    let mut cursor = 8;
    let base_data_offset = if flags & 1 != 0 {
        let offset = read_be_u64(payload, cursor)?;
        cursor += 8;
        Some(offset)
    } else {
        None
    };
    for flag in [0x02, 0x08] {
        if flags & flag != 0 {
            cursor += 4;
        }
    }
    let default_size = if flags & 0x10 != 0 {
        let size = read_be_u32(payload, cursor)?;
        cursor += 4;
        Some(size)
    } else {
        None
    };
    if flags & 0x20 != 0 {
        cursor += 4;
    }
    (track_id != 0 && cursor == payload.len()).then_some(TrackFragmentHeader {
        track_id,
        base_data_offset,
        default_base_is_moof: flags & 0x02_0000 != 0,
        default_size,
        duration_is_empty: flags & 0x01_0000 != 0,
    })
}

struct TrackRun<'a> {
    count: usize,
    data_offset: Option<i32>,
    default_size: u32,
    sizes: Option<(usize, usize, &'a [u8])>,
}

impl TrackRun<'_> {
    fn sample_size(&self, index: usize) -> Option<u32> {
        if let Some((offset, stride, entries)) = self.sizes {
            read_be_u32(entries, offset.checked_add(index.checked_mul(stride)?)?)
        } else {
            Some(self.default_size)
        }
    }
}

fn parse_trun(payload: &[u8], default_size: u32) -> Option<TrackRun<'_>> {
    let flags = read_be_u32(payload, 0)?;
    const KNOWN_FLAGS: u32 = 0x0100_0F05;
    if flags & !KNOWN_FLAGS != 0 {
        return None;
    }
    let count = read_be_u32(payload, 4)? as usize;
    let mut cursor = 8;
    let data_offset = if flags & 1 != 0 {
        let offset = read_be_u32(payload, cursor)? as i32;
        cursor += 4;
        Some(offset)
    } else {
        None
    };
    if flags & 4 != 0 {
        cursor += 4;
    }
    let entries = payload.get(cursor..)?;
    let stride = ((flags & 0xF00).count_ones() as usize) * 4;
    if count.checked_mul(stride)? != entries.len() {
        return None;
    }
    let size_offset = if flags & 0x100 != 0 { 4 } else { 0 };
    Some(TrackRun {
        count,
        data_offset,
        default_size,
        sizes: (flags & 0x200 != 0).then_some((size_offset, stride, entries)),
    })
}

fn extract_flac_from_fmp4(bytes: &[u8]) -> Result<ExtractedFmp4Flac<'_>, RemuxError> {
    let corrupt = |message: &str| RemuxError::CorruptContainer(message.into());
    let top_boxes = read_mp4_boxes(bytes).ok_or_else(|| corrupt("Truncated or invalid MP4 box"))?;
    let moov = top_boxes
        .iter()
        .find(|bx| &bx.box_type == b"moov")
        .ok_or_else(|| corrupt("MP4 missing moov box"))?;
    let trk = find_flac_dfla_in_moov(moov.payload)?.ok_or_else(|| {
        RemuxError::UnsupportedFormat(
            "MP4 lacks a valid fLaC sample entry with dfLa metadata".into(),
        )
    })?;

    const MAX_MP4_FLAC_SAMPLES: usize = 500_000;
    let mdat_ranges: Vec<_> = top_boxes
        .iter()
        .filter(|bx| &bx.box_type == b"mdat" && !bx.payload.is_empty())
        .map(|bx| (bx.payload_offset, bx.payload_offset + bx.payload.len()))
        .collect();
    let total_mdat_bytes: usize = mdat_ranges
        .iter()
        .fold(0usize, |acc, &(s, e)| acc.saturating_add(e - s));
    let mut frames = Vec::new();
    let mut used = std::collections::BTreeMap::new();
    let mut emitted_samples = 0usize;
    let mut push_sample = |offset: usize, size: u32| -> Result<usize, RemuxError> {
        if frames.len() >= MAX_MP4_FLAC_SAMPLES || frames.len() >= total_mdat_bytes {
            return Err(corrupt("MP4 FLAC sample count exceeds limit"));
        }
        let end = offset
            .checked_add(size as usize)
            .ok_or_else(|| corrupt("MP4 sample offset overflow"))?;
        let range = mdat_ranges.partition_point(|&(_, end)| end <= offset);
        if size == 0
            || !mdat_ranges
                .get(range)
                .is_some_and(|&(start, stop)| start <= offset && end <= stop)
            || used
                .range(..end)
                .next_back()
                .is_some_and(|(_, &stop)| stop > offset)
        {
            return Err(corrupt("Empty, overlapping, or out-of-mdat FLAC sample"));
        }
        used.insert(offset, end);
        frames.push(&bytes[offset..end]);
        Ok(end)
    };

    if top_boxes.iter().any(|bx| &bx.box_type == b"moof") {
        let mut moofs = top_boxes
            .iter()
            .filter(|bx| &bx.box_type == b"moof")
            .peekable();
        while let Some(moof) = moofs.next() {
            let next_moof = moofs.peek().map_or(bytes.len(), |next| next.file_offset);
            let default_mdat = mdat_ranges
                .get(mdat_ranges.partition_point(|&(start, _)| start <= moof.file_offset))
                .filter(|&&(start, _)| start < next_moof)
                .map(|&(start, _)| start);
            let children =
                read_mp4_boxes(moof.payload).ok_or_else(|| corrupt("Invalid box in moof"))?;
            let mut trafs = children
                .iter()
                .filter(|bx| &bx.box_type == b"traf")
                .peekable();
            if trafs.peek().is_none() {
                return Err(corrupt("Missing traf in moof"));
            }
            let mut previous_traf_end = None;
            for traf in trafs {
                let boxes =
                    read_mp4_boxes(traf.payload).ok_or_else(|| corrupt("Invalid box in traf"))?;
                let mut tfhds = boxes.iter().filter(|bx| &bx.box_type == b"tfhd");
                let header = tfhds
                    .next()
                    .and_then(|bx| parse_tfhd(bx.payload))
                    .filter(|_| tfhds.next().is_none())
                    .ok_or_else(|| corrupt("Missing or invalid tfhd"))?;
                if header.track_id != trk.track_id {
                    previous_traf_end = None;
                    continue;
                }

                let mut run_end = None;
                let base = header.base_data_offset.unwrap_or_else(|| {
                    if header.default_base_is_moof {
                        moof.file_offset as u64
                    } else {
                        previous_traf_end.unwrap_or(moof.file_offset) as u64
                    }
                });
                let mut runs = boxes.iter().filter(|bx| &bx.box_type == b"trun").peekable();
                if runs.peek().is_none() && !header.duration_is_empty {
                    return Err(corrupt("Missing trun in FLAC traf"));
                }
                for bx in runs {
                    let run = parse_trun(
                        bx.payload,
                        header.default_size.unwrap_or(trk.trex_default_size),
                    )
                    .ok_or_else(|| corrupt("Invalid or truncated trun"))?;
                    if header.duration_is_empty && run.count != 0 {
                        return Err(corrupt("Samples in an empty FLAC traf"));
                    }
                    if run.count == 0 && run.data_offset.is_none() {
                        continue;
                    }
                    let mut offset = if let Some(delta) = run.data_offset {
                        base.checked_add_signed(i64::from(delta))
                            .and_then(|offset| usize::try_from(offset).ok())
                    } else if let Some(end) = run_end {
                        Some(end)
                    } else if let Some(offset) = header.base_data_offset {
                        usize::try_from(offset).ok()
                    } else if header.default_base_is_moof {
                        default_mdat
                    } else {
                        previous_traf_end.or(default_mdat)
                    }
                    .ok_or_else(|| corrupt("Invalid trun data offset"))?;

                    if run.count > bytes.len().saturating_sub(offset)
                        || run.count > MAX_MP4_FLAC_SAMPLES.saturating_sub(emitted_samples)
                    {
                        return Err(corrupt("MP4 sample count exceeds remaining bytes"));
                    }
                    for index in 0..run.count {
                        let size = run
                            .sample_size(index)
                            .ok_or_else(|| corrupt("Truncated trun sample size"))?;
                        offset = push_sample(offset, size)?;
                        emitted_samples += 1;
                    }
                    run_end = Some(offset);
                }
                previous_traf_end = run_end.or(previous_traf_end);
            }
        }
    } else if let Some(tables) = trk.non_frag {
        if tables.sample_sizes.count > total_mdat_bytes
            || tables.sample_sizes.count > MAX_MP4_FLAC_SAMPLES
        {
            return Err(corrupt("MP4 sample count exceeds limit"));
        }
        let mut sample_index = 0;
        let mut entries = tables.stsc.iter().copied().peekable();
        let mut samples_per_chunk = 1;
        for (index, &offset) in tables.chunk_offsets.iter().enumerate() {
            if let Some(&(first, count)) = entries.peek()
                && first as usize == index + 1
            {
                samples_per_chunk = count;
                entries.next();
            }
            if (samples_per_chunk as usize) > tables.sample_sizes.count.saturating_sub(sample_index)
            {
                return Err(corrupt("MP4 chunk table declares too many samples"));
            }
            let mut offset =
                usize::try_from(offset).map_err(|_| corrupt("MP4 chunk offset overflow"))?;
            for _ in 0..samples_per_chunk {
                let size = tables
                    .sample_sizes
                    .get(sample_index)
                    .ok_or_else(|| corrupt("MP4 chunk table declares too many samples"))?;
                offset = push_sample(offset, size)?;
                sample_index += 1;
            }
        }
        if sample_index != tables.sample_sizes.count || entries.peek().is_some() {
            return Err(corrupt("Incomplete MP4 chunk table"));
        }
    }

    if frames.is_empty() {
        return Err(corrupt("No FLAC frames found in MP4 container"));
    }

    Ok(ExtractedFmp4Flac {
        container_label: detect_mp4_container_label(bytes),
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

fn write_flac_block_to<W: std::io::Write>(
    writer: &mut W,
    is_last: bool,
    block_type: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let len = payload.len() as u32;
    let header = [
        (if is_last { 0x80 } else { 0x00 }) | (block_type & 0x7F),
        ((len >> 16) & 0xFF) as u8,
        ((len >> 8) & 0xFF) as u8,
        (len & 0xFF) as u8,
    ];
    writer.write_all(&header)?;
    writer.write_all(payload)
}

struct PreparedFlacRemux<'a> {
    stream_info: FlacStreamInfo,
    extra_blocks: Vec<(u8, &'a [u8])>,
    seektable_bytes: Vec<u8>,
    frame_slices: Vec<&'a [u8]>,
    result: FlacRemuxResult,
}

fn compute_native_flac_output_size(
    extra_blocks: &[(u8, &[u8])],
    seektable_bytes: &[u8],
    frame_slices: &[&[u8]],
) -> u64 {
    let mut size: u64 = 4 + 4 + 34; // "fLaC" + STREAMINFO header + 34-byte payload
    for (_, payload) in extra_blocks {
        size += 4 + payload.len() as u64;
    }
    if !seektable_bytes.is_empty() {
        size += 4 + seektable_bytes.len() as u64;
    }
    for slice in frame_slices {
        size += slice.len() as u64;
    }
    size
}

fn write_native_flac_to<W: std::io::Write>(
    writer: &mut W,
    prepared: &PreparedFlacRemux<'_>,
) -> std::io::Result<()> {
    writer.write_all(b"fLaC")?;

    let has_seektable = !prepared.seektable_bytes.is_empty();
    let has_extra = !prepared.extra_blocks.is_empty();
    write_flac_block_to(
        writer,
        !has_seektable && !has_extra,
        0,
        &prepared.stream_info.to_bytes(),
    )?;

    for (idx, (block_type, payload)) in prepared.extra_blocks.iter().enumerate() {
        let is_last = !has_seektable && idx + 1 == prepared.extra_blocks.len();
        write_flac_block_to(writer, is_last, *block_type, payload)?;
    }

    if has_seektable {
        write_flac_block_to(writer, true, 3, &prepared.seektable_bytes)?;
    }

    for slice in &prepared.frame_slices {
        writer.write_all(slice)?;
    }
    Ok(())
}

fn prepare_remux_fmp4_to_flac<'a>(bytes: &'a [u8]) -> Result<PreparedFlacRemux<'a>, RemuxError> {
    if bytes.starts_with(b"fLaC") {
        let parsed = parse_native_flac_headers(bytes)?;
        let mut si = parsed.stream_info.clone();
        let frames_slice = &bytes[parsed.frames_offset..];
        let mut cursor = 0usize;
        let mut frame_slices: Vec<&[u8]> = Vec::new();
        let mut frame_meta: Vec<(u64, u64, u16)> = Vec::new();
        let mut total_samples: u64 = 0;
        let mut min_fs = u32::MAX;
        let mut max_fs = 0u32;

        while cursor < frames_slice.len() {
            let (end, header, crc_ok) = scan_single_flac_frame(frames_slice, cursor, &si)?;
            if !crc_ok {
                return Err(RemuxError::CorruptContainer(format!(
                    "Native FLAC frame CRC-16 mismatch at byte offset {cursor}"
                )));
            }
            let frame_len = flac_frame_size(end - cursor)?;
            let bs = header.block_size as u16;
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

        validate_total_samples(&si, total_samples)?;
        si.total_samples = total_samples;
        si.min_frame_size = min_fs;
        si.max_frame_size = max_fs;

        let extra: Vec<_> = parsed
            .other_blocks
            .into_iter()
            .filter(|(bt, _)| *bt != 1 && *bt != 3)
            .collect();
        let (seektable_bytes, seekpoint_count) = encode_seektable(&frame_meta, si.sample_rate);
        let output_size_bytes =
            compute_native_flac_output_size(&extra, &seektable_bytes, &frame_slices);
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
            output_size_bytes,
        };
        return Ok(PreparedFlacRemux {
            stream_info: si,
            extra_blocks: extra,
            seektable_bytes,
            frame_slices,
            result,
        });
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
    let mut first_header: Option<FlacFrameHeader> = None;

    for (idx, frame) in extracted.frames.iter().enumerate() {
        let (end, header, crc_ok) = scan_single_flac_frame(frame, 0, &si).map_err(|e| {
            RemuxError::CorruptContainer(format!("Invalid FLAC frame #{idx} in fMP4 mdat: {e}"))
        })?;
        if end != frame.len() {
            return Err(RemuxError::CorruptContainer(format!(
                "Trailing bytes in FLAC sample #{idx} in fMP4 mdat"
            )));
        }
        if !crc_ok {
            return Err(RemuxError::CorruptContainer(format!(
                "FLAC frame #{idx} CRC-16 mismatch in fMP4 mdat"
            )));
        }
        if let Some(first) = &first_header {
            let is_last = idx + 1 == extracted.frames.len();
            if header.variable_block_size != first.variable_block_size
                || (!header.variable_block_size
                    && (header.block_size > first.block_size
                        || (!is_last && header.block_size != first.block_size)))
            {
                return Err(RemuxError::CorruptContainer(format!(
                    "Inconsistent FLAC blocking strategy or block size in sample #{idx}"
                )));
            }
        }

        let bs = header.block_size as u16;
        let fs = flac_frame_size(frame.len())?;
        if header.variable_block_size || idx == 0 {
            min_bs = min_bs.min(bs.max(16));
            max_bs = max_bs.max(bs.max(16));
        }
        min_fs = min_fs.min(fs);
        max_fs = max_fs.max(fs);
        frame_meta.push((total_samples, rel_offset, bs));
        total_samples += header.block_size as u64;
        rel_offset += frame.len() as u64;
        first_header.get_or_insert(header);
    }

    validate_total_samples(&si, total_samples)?;
    si.min_block_size = min_bs;
    si.max_block_size = max_bs;
    si.min_frame_size = min_fs;
    si.max_frame_size = max_fs;
    si.total_samples = total_samples;

    let (seektable_bytes, seekpoint_count) = encode_seektable(&frame_meta, si.sample_rate);
    let output_size_bytes = compute_native_flac_output_size(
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
        output_size_bytes,
    };
    Ok(PreparedFlacRemux {
        stream_info: si,
        extra_blocks: extracted.extra_blocks,
        seektable_bytes,
        frame_slices: extracted.frames,
        result,
    })
}

/// Remux fMP4/DASH (`mp41`/`dash`/`cmfc`/`iso8`/etc. containing a FLAC track) OR clean/copy
/// an already-native `.flac` stream into a 100% valid native `.flac` buffer with accurate
/// `STREAMINFO` + `SEEKTABLE` + untouched FLAC audio frames.
pub fn remux_fmp4_to_flac_bytes(bytes: &[u8]) -> Result<(Vec<u8>, FlacRemuxResult), RemuxError> {
    let prepared = prepare_remux_fmp4_to_flac(bytes)?;
    let cap = usize::try_from(prepared.result.output_size_bytes).unwrap_or(0);
    let mut out = Vec::with_capacity(cap);
    write_native_flac_to(&mut out, &prepared)
        .map_err(|e| RemuxError::Io(format!("Failed to assemble FLAC buffer: {e}")))?;
    Ok((out, prepared.result))
}

fn flac_frame_size(len: usize) -> Result<u32, RemuxError> {
    if len > 0xFF_FFFF {
        return Err(RemuxError::CorruptContainer(
            "FLAC frame exceeds 24-bit STREAMINFO size".into(),
        ));
    }
    Ok(len as u32)
}

fn remux_native_flac_file_streaming(
    mut file: fs::File,
    file_size: u64,
    output_path: &Path,
) -> Result<FlacRemuxResult, RemuxError> {
    let parsed = read_native_flac_headers_from_file(&mut file, file_size, true)?;
    let mut si = parsed.stream_info.clone();
    let frames_offset = parsed.frames_offset;
    let mut reader = FlacFrameReader::new(file, si.max_frame_size);

    let mut frame_meta: Vec<(u64, u64, u16)> = Vec::new();
    let mut frame_count: u64 = 0;
    let mut total_samples: u64 = 0;
    let mut min_fs = u32::MAX;
    let mut max_fs = 0u32;
    let mut frames_bytes_total: u64 = 0;

    while let Some((stream_off, frame_len_usize, (header, crc_ok))) =
        reader.next_frame(|buf, cursor, _off| {
            let (end, header, crc_ok) = scan_single_flac_frame(buf, cursor, &si)?;
            Ok((end, (header, crc_ok)))
        })?
    {
        if !crc_ok {
            return Err(RemuxError::CorruptContainer(format!(
                "Native FLAC frame CRC-16 mismatch at byte offset {stream_off}"
            )));
        }
        let frame_len = flac_frame_size(frame_len_usize)?;
        let bs = header.block_size as u16;
        min_fs = min_fs.min(frame_len);
        max_fs = max_fs.max(frame_len);
        frame_meta.push((total_samples, stream_off, bs));
        total_samples += header.block_size as u64;
        frame_count += 1;
        frames_bytes_total += frame_len_usize as u64;
    }

    if frame_count == 0 {
        return Err(RemuxError::CorruptContainer(
            "Native FLAC stream contains zero frames".into(),
        ));
    }

    validate_total_samples(&si, total_samples)?;
    si.total_samples = total_samples;
    si.min_frame_size = min_fs;
    si.max_frame_size = max_fs;

    let (seektable_bytes, seekpoint_count) = encode_seektable(&frame_meta, si.sample_rate);
    let mut output_size_bytes: u64 = 4 + 4 + 34;
    for (_, payload) in &parsed.extra_blocks {
        output_size_bytes += 4 + payload.len() as u64;
    }
    if !seektable_bytes.is_empty() {
        output_size_bytes += 4 + seektable_bytes.len() as u64;
    }
    output_size_bytes += frames_bytes_total;
    let duration_ms = ((total_samples as f64 / si.sample_rate as f64) * 1000.0).round() as u64;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| RemuxError::Io(format!("Failed to create output directory: {e}")))?;
    }

    let mut input_file = reader.into_file();
    input_file
        .seek(SeekFrom::Start(frames_offset))
        .map_err(|e| RemuxError::Io(format!("Failed to seek input FLAC frames: {e}")))?;

    crate::audio_tags::write_file_atomic_with(output_path, |writer| {
        use std::io::Write as _;
        writer.write_all(b"fLaC")?;
        let has_seektable = !seektable_bytes.is_empty();
        let has_extra = !parsed.extra_blocks.is_empty();
        write_flac_block_to(writer, !has_seektable && !has_extra, 0, &si.to_bytes())?;
        for (idx, (block_type, payload)) in parsed.extra_blocks.iter().enumerate() {
            let is_last = !has_seektable && idx + 1 == parsed.extra_blocks.len();
            write_flac_block_to(writer, is_last, *block_type, payload)?;
        }
        if has_seektable {
            write_flac_block_to(writer, true, 3, &seektable_bytes)?;
        }
        let copied = std::io::copy(&mut input_file, writer)?;
        if copied != frames_bytes_total {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!(
                    "Copied {copied} FLAC frame bytes, expected {frames_bytes_total} (file changed during remux)"
                ),
            ));
        }
        Ok(())
    })
    .map_err(|e| RemuxError::Io(format!("Failed to write output FLAC: {e}")))?;

    Ok(FlacRemuxResult {
        input_container: "Native FLAC".to_string(),
        was_already_flac: true,
        sample_rate: si.sample_rate,
        channels: si.channels,
        bits_per_sample: si.bits_per_sample,
        total_samples,
        frame_count,
        duration_ms,
        seekpoint_count,
        md5_present: si.md5_is_nonzero(),
        output_size_bytes,
    })
}

/// File-path wrapper around `remux_fmp4_to_flac_bytes` that streams native FLAC input
/// and output frames directly to an atomic temporary file without loading full audio payloads.
pub fn remux_fmp4_to_flac(
    input_path: &Path,
    output_path: &Path,
) -> Result<FlacRemuxResult, RemuxError> {
    let mut input_file = fs::File::open(input_path)
        .map_err(|e| RemuxError::Io(format!("Failed to read input: {e}")))?;
    let file_size = input_file
        .metadata()
        .map_err(|e| RemuxError::Io(format!("Failed to read input: {e}")))?
        .len();
    let mut magic = [0u8; 4];
    if read_exact_or_eof(&mut input_file, &mut magic)
        .map_err(|e| RemuxError::Io(format!("Failed to read input: {e}")))?
        && &magic == b"fLaC"
    {
        input_file
            .seek(SeekFrom::Start(0))
            .map_err(|e| RemuxError::Io(format!("Failed to seek input: {e}")))?;
        return remux_native_flac_file_streaming(input_file, file_size, output_path);
    }
    drop(input_file);

    let input_bytes =
        crate::audio_tags::read_file_bounded(input_path, crate::audio_tags::MAX_AUDIO_FILE_BYTES)
            .map_err(|e| RemuxError::Io(format!("Failed to read input: {e}")))?;
    let prepared = prepare_remux_fmp4_to_flac(&input_bytes)?;
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| RemuxError::Io(format!("Failed to create output directory: {e}")))?;
    }
    crate::audio_tags::write_file_atomic_with(output_path, |writer| {
        write_native_flac_to(writer, &prepared)
    })
    .map_err(|e| RemuxError::Io(format!("Failed to write output FLAC: {e}")))?;
    Ok(prepared.result)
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
        let output_size_bytes = compute_native_flac_output_size(&[], &[], &slices);
        let prepared = PreparedFlacRemux {
            stream_info: si,
            extra_blocks: Vec::new(),
            seektable_bytes: Vec::new(),
            frame_slices: slices,
            result: FlacRemuxResult {
                input_container: "Native FLAC".to_string(),
                was_already_flac: true,
                sample_rate,
                channels: 1,
                bits_per_sample: 16,
                total_samples: mono_samples.len() as u64,
                frame_count: frames.len() as u64,
                duration_ms: 0,
                seekpoint_count: 0,
                md5_present: true,
                output_size_bytes,
            },
        };
        let mut out = Vec::new();
        write_native_flac_to(&mut out, &prepared).expect("vec write cannot fail");
        out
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
        build_fmp4_with_fragments(mono_samples, sample_rate, block_size, usize::MAX)
    }

    pub(super) fn build_fmp4_with_fragments(
        mono_samples: &[i16],
        sample_rate: u32,
        block_size: usize,
        frames_per_fragment: usize,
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

        let mut out = ftyp;
        out.extend_from_slice(&moov);
        for (index, fragment_frames) in frames.chunks(frames_per_fragment).enumerate() {
            out.extend_from_slice(&build_fragment(
                fragment_frames,
                block_size,
                index as u32 + 1,
            ));
        }
        out
    }

    fn build_fragment(frames: &[Vec<u8>], block_size: usize, sequence: u32) -> Vec<u8> {
        // Build tfhd + trun with data_offset pointing from moof start into mdat payload
        let mut tfhd_payload = Vec::new();
        tfhd_payload.extend_from_slice(&0x02_0000u32.to_be_bytes()); // default-base-is-moof
        tfhd_payload.extend_from_slice(&1u32.to_be_bytes()); // track_id = 1
        let tfhd = mp4_box(b"tfhd", &tfhd_payload);

        let mut mfhd_payload = vec![0; 4];
        mfhd_payload.extend_from_slice(&sequence.to_be_bytes());
        let mfhd = mp4_box(b"mfhd", &mfhd_payload);

        let build_trun = |data_offset: i32| -> Vec<u8> {
            let mut p = Vec::new();
            // flags: data_offset (0x01) + sample_duration (0x100) + sample_size (0x200)
            p.extend_from_slice(&0x00_0301u32.to_be_bytes());
            p.extend_from_slice(&(frames.len() as u32).to_be_bytes());
            p.extend_from_slice(&data_offset.to_be_bytes());
            for frame in frames {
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
        let mut out = mp4_box(b"moof", &moof_payload);

        let mut mdat_payload = Vec::new();
        for f in frames {
            mdat_payload.extend_from_slice(f);
        }
        let mdat = mp4_box(b"mdat", &mdat_payload);

        out.extend_from_slice(&mdat);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use super::*;

    #[test]
    fn dash_fragments_with_either_dfla_spelling_preserve_frames_and_seek_offsets() {
        let samples: Vec<i16> = (0..397).map(|i| i * 31 - 7000).collect();
        let original = build_fmp4_with_fragments(&samples, 44_100, 64, 3);
        let boxes = read_mp4_boxes(&original).unwrap();
        let mdats: Vec<_> = boxes
            .iter()
            .filter(|bx| &bx.box_type == b"mdat")
            .map(|bx| bx.payload)
            .collect();
        assert_eq!(mdats.len(), 3);
        assert_eq!(boxes.iter().filter(|bx| &bx.box_type == b"moof").count(), 3);
        let expected_frames = mdats.concat();

        for spelling in [b"dfLa", b"dfla"] {
            let mut input = original.clone();
            let dfla = input.windows(4).position(|part| part == b"dfla").unwrap();
            input[dfla..dfla + 4].copy_from_slice(spelling);
            let (output, result) = remux_fmp4_to_flac_bytes(&input).unwrap();
            assert_eq!(&output[..8], b"fLaC\x00\x00\x00\x22");
            let parsed = parse_native_flac_headers(&output).unwrap();
            assert_eq!(parsed.stream_info.total_samples, samples.len() as u64);
            assert_eq!(parsed.stream_info.min_block_size, 64);
            assert_eq!(parsed.stream_info.max_block_size, 64);
            assert_eq!(parsed.stream_info.sample_rate, 44_100);
            assert_eq!(parsed.stream_info.channels, 1);
            assert_eq!(parsed.stream_info.bits_per_sample, 16);
            assert_eq!(&output[parsed.frames_offset..], expected_frames);
            assert_eq!(result.frame_count, 7);
            assert_eq!(result.seekpoint_count, 7);
            let [(3, seektable)] = parsed.other_blocks.as_slice() else {
                panic!("expected exactly one SEEKTABLE");
            };
            assert_eq!(seektable.len(), 7 * 18);
            let mut next_offset = parsed.frames_offset;
            for (index, point) in seektable.as_chunks::<18>().0.iter().enumerate() {
                assert_eq!(read_be_u64(point, 0), Some((index * 64) as u64));
                assert_eq!(
                    read_be_u64(point, 8),
                    Some((next_offset - parsed.frames_offset) as u64)
                );
                assert_eq!(
                    read_be_u16(point, 16),
                    Some(if index < 6 { 64 } else { 13 })
                );
                next_offset = decode_single_flac_frame(&output, next_offset, &parsed.stream_info)
                    .unwrap()
                    .0;
            }
            assert_eq!(next_offset, output.len());
            assert!(verify_flac_integrity_bytes(&output).valid);
            let expected: Vec<_> = samples.iter().map(|&s| f32::from(s) / 32_768.0).collect();
            assert_eq!(
                decode_audio_bytes_to_mono(&input).unwrap().samples,
                expected
            );
            assert_eq!(
                decode_audio_bytes_to_mono(&output).unwrap().samples,
                expected
            );
        }
    }

    #[test]
    fn rejects_truncated_dash_and_malformed_atom_or_sample_layout() {
        let input = build_synthetic_fmp4_flac(&[1024; 64], 44_100, 64);
        for end in 0..input.len() {
            assert!(
                remux_fmp4_to_flac_bytes(&input[..end]).is_err(),
                "accepted prefix {end}"
            );
        }
        let ftyp_len = read_be_u32(&input, 0).unwrap() as usize;
        let mut extended = vec![0, 0, 0, 1, b'f', b't', b'y', b'p'];
        extended.extend_from_slice(&((ftyp_len + 8) as u64).to_be_bytes());
        extended.extend_from_slice(&input[8..]);
        assert!(remux_fmp4_to_flac_bytes(&extended).is_ok());
        extended[8..16].copy_from_slice(&u64::MAX.to_be_bytes());
        assert!(remux_fmp4_to_flac_bytes(&extended).is_err());

        let trun = input.windows(4).position(|part| part == b"trun").unwrap();
        let tfhd = input.windows(4).position(|part| part == b"tfhd").unwrap();
        let dfla = input.windows(4).position(|part| part == b"dfla").unwrap();
        for (offset, replacement) in [
            (trun + 8, u32::MAX.to_be_bytes()),         // count outside trun
            (trun + 12, 0i32.to_be_bytes()),            // sample inside moof
            (trun + 12, i32::MIN.to_be_bytes()),        // negative absolute offset
            (trun + 20, u32::MAX.to_be_bytes()),        // sample exceeds mdat
            (tfhd + 4, 0x02_0001u32.to_be_bytes()),     // absent base-data-offset field
            (dfla + 8, 0x80_FF_FF_FFu32.to_be_bytes()), // oversized STREAMINFO block
        ] {
            let mut malformed = input.clone();
            malformed[offset..offset + 4].copy_from_slice(&replacement);
            assert!(
                remux_fmp4_to_flac_bytes(&malformed).is_err(),
                "accepted mutation at {offset}"
            );
            assert!(decode_audio_bytes_to_mono(&malformed).is_err());
        }
        let mut empty_moof = input.clone();
        empty_moof.extend_from_slice(b"\0\0\0\x08moof");
        assert!(remux_fmp4_to_flac_bytes(&empty_moof).is_err());

        let mut corrupt_frame = input;
        *corrupt_frame.last_mut().unwrap() ^= 1;
        assert!(remux_fmp4_to_flac_bytes(&corrupt_frame).is_err());
        assert!(decode_audio_bytes_to_mono(&corrupt_frame).is_err());
    }

    #[test]
    fn rejects_inconsistent_flac_sample_entry_and_bounds_mono_output() {
        let input = build_synthetic_fmp4_flac(&[1024; 64], 44_100, 64);
        let entry = input.windows(4).position(|part| part == b"fLaC").unwrap();
        let dfla = input.windows(4).position(|part| part == b"dfla").unwrap();
        for (offset, value) in [
            (entry + 21, 0), // zero channels
            (entry + 21, 9), // too many channels
            (entry + 21, 2), // disagrees with STREAMINFO
            (entry + 23, 24),
            (entry + 28, 0), // changes the sample rate
            (entry + 31, 1), // invalid fractional sample rate
            (dfla + 4, 1),   // unsupported full box version
        ] {
            let mut malformed = input.clone();
            malformed[offset] = value;
            assert!(
                matches!(
                    remux_fmp4_to_flac_bytes(&malformed),
                    Err(RemuxError::CorruptContainer(_))
                ),
                "accepted mutation at {offset}"
            );
            assert!(matches!(
                decode_audio_bytes_to_mono(&malformed),
                Err(RemuxError::CorruptContainer(_))
            ));
        }

        assert!(check_mono_sample_count(MAX_MONO_SAMPLES as u64).is_ok());
        let mut info = parse_native_flac_headers(&build_native_flac_from_i16(&[1; 64], 44_100, 64))
            .unwrap()
            .stream_info;
        info.total_samples = MAX_MONO_SAMPLES as u64 + 1;
        assert!(matches!(
            decode_flac_frames_to_mono(&info, std::iter::empty(), false),
            Err(RemuxError::InvalidInput(_))
        ));
    }

    #[test]
    fn rejects_corrupt_streaminfo_and_empty_native_audio() {
        let empty = build_native_flac_from_i16(&[], 44_100, 64);
        assert!(!verify_flac_integrity_bytes(&empty).valid);
        assert!(decode_audio_bytes_to_mono(&empty).is_err());
        assert!(remux_fmp4_to_flac_bytes(&empty).is_err());

        let original = build_native_flac_from_i16(&[55; 128], 44_100, 64);
        for (offset, bytes) in [(8, [0, 0]), (10, [0, 16]), (18, [0, 0])] {
            let mut malformed = original.clone();
            malformed[offset..offset + 2].copy_from_slice(&bytes);
            if offset == 18 {
                malformed[20] &= 0x0F; // zero all 20 sample-rate bits
            }
            assert!(!verify_flac_integrity_bytes(&malformed).valid);
            assert!(decode_audio_bytes_to_mono(&malformed).is_err());
            assert!(remux_fmp4_to_flac_bytes(&malformed).is_err());
        }
        let end = original.len() - 1;
        assert!(!verify_flac_integrity_bytes(&original[..end]).valid);
    }

    #[test]
    fn validates_seven_byte_flac_numbers_and_rejects_overlong_codes() {
        let maximum = [0xfe, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf];
        assert_eq!(read_flac_utf8(&maximum, 0), Some(((1 << 36) - 1, 7)));
        assert_eq!(read_flac_utf8(&maximum[..6], 0), None);
        assert_eq!(read_flac_utf8(&maximum, usize::MAX), None);
        assert_eq!(read_flac_utf8(&[0xc0, 0x80], 0), None);
        assert_eq!(read_flac_utf8(&[0xe0, 0x41, 0x80], 0), None);
    }

    #[test]
    fn decodes_full_width_32_bit_stereo_with_a_33_bit_side_channel() {
        let info = FlacStreamInfo {
            min_block_size: 16,
            max_block_size: 16,
            min_frame_size: 0,
            max_frame_size: 0,
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 32,
            total_samples: 16,
            md5: [0; 16],
        };
        let mut frame = vec![0xff, 0xf8, 0x60, 0x8e, 0, 15];
        frame.push(flac_crc8(&frame));
        frame.push(0); // Constant left subframe
        frame.extend_from_slice(&i32::MAX.to_be_bytes());
        frame.push(0); // Constant side subframe
        frame.extend_from_slice(&[0x7f, 0xff, 0xff, 0xff, 0x80]); // 33-bit u32::MAX and padding
        frame.extend_from_slice(&flac_crc16(&frame).to_be_bytes());

        let (end, _, samples, crc_ok) = decode_single_flac_frame(&frame, 0, &info).unwrap();
        assert_eq!(end, frame.len());
        assert!(crc_ok);
        assert_eq!(samples[0], [i64::from(i32::MAX); 16]);
        assert_eq!(samples[1], [i64::from(i32::MIN); 16]);
    }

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

    #[test]
    fn remux_file_writes_atomically_and_preserves_existing_output_on_error() {
        let unique = format!(
            "at_remux_atomic_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();
        let good_in = dir.join("good.flac");
        let bad_in = dir.join("bad.bin");
        let out = dir.join("out.flac");

        let samples: Vec<i16> = vec![123; 2048];
        let native = build_native_flac_from_i16(&samples, 44_100, 1024);
        fs::write(&good_in, &native).unwrap();
        fs::write(&bad_in, b"not a valid flac or fmp4").unwrap();

        let res = remux_fmp4_to_flac(&good_in, &out).expect("good remux succeeds");
        assert_eq!(res.total_samples, 2048);
        let good_bytes = fs::read(&out).unwrap();
        assert!(good_bytes.starts_with(b"fLaC"));

        assert!(remux_fmp4_to_flac(&bad_in, &out).is_err());
        assert_eq!(fs::read(&out).unwrap(), good_bytes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_remux_matches_in_memory_remux_bytes() {
        let unique = format!(
            "at_remux_stream_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();
        let fmp4_path = dir.join("input.m4a");
        let out_path = dir.join("output.flac");

        let sample_rate = 48_000u32;
        let samples: Vec<i16> = (0..4096)
            .map(|i| ((i as f32 * 0.08).sin() * 12_000.0) as i16)
            .collect();
        let fmp4 = build_synthetic_fmp4_flac(&samples, sample_rate, 1024);
        fs::write(&fmp4_path, &fmp4).unwrap();

        let (expected_bytes, expected_res) =
            remux_fmp4_to_flac_bytes(&fmp4).expect("in-memory remux succeeds");
        let streamed_res =
            remux_fmp4_to_flac(&fmp4_path, &out_path).expect("streaming remux succeeds");
        let streamed_bytes = fs::read(&out_path).unwrap();

        assert_eq!(streamed_bytes, expected_bytes);
        assert_eq!(
            streamed_res.output_size_bytes,
            expected_res.output_size_bytes
        );
        assert_eq!(streamed_res.frame_count, expected_res.frame_count);
        assert_eq!(streamed_res.total_samples, expected_res.total_samples);
        assert_eq!(streamed_res.seekpoint_count, expected_res.seekpoint_count);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wav_windowed_audit_matches_full_pcm_decode() {
        let sample_rate = 44_100u32;
        let channels = 2u16;
        let total_frames = 32_768usize;
        let mut pcm_bytes = Vec::with_capacity(total_frames * channels as usize * 2);
        for i in 0..total_frames {
            let l = ((i as f32 * 0.05).sin() * 16_000.0) as i16;
            let r = ((i as f32 * 0.09).cos() * 12_000.0) as i16;
            pcm_bytes.extend_from_slice(&l.to_le_bytes());
            pcm_bytes.extend_from_slice(&r.to_le_bytes());
        }
        let byte_rate = sample_rate * channels as u32 * 2;
        let block_align = channels * 2;
        let riff_size = (36 + pcm_bytes.len()) as u32;

        let mut wav = Vec::with_capacity(44 + pcm_bytes.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_size.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm_bytes.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm_bytes);

        let full = decode_audio_bytes_to_mono(&wav).expect("full wav decode succeeds");
        let windowed = decode_flac_audit_windows(&wav, 4096, |total| {
            let span = total - 4096;
            (0..4).map(|idx| (span * idx) / 3).collect()
        })
        .expect("windowed wav decode succeeds")
        .expect("wav audit returns windows");

        assert_eq!(windowed.sample_rate, full.sample_rate);
        assert_eq!(windowed.bit_depth, full.bit_depth);
        assert_eq!(windowed.container, full.container);
        assert_eq!(windowed.codec, full.codec);
        assert_eq!(
            windowed.total_samples_per_channel,
            full.samples.len() as u64
        );
        assert_eq!(windowed.windows.len(), 4);

        let span = full.samples.len() - 4096;
        for (idx, w) in windowed.windows.iter().enumerate() {
            let start = (span * idx) / 3;
            assert_eq!(w.len(), 4096);
            let max_diff = w
                .iter()
                .zip(full.samples[start..start + 4096].iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(max_diff < 1e-6, "window {idx} diff {max_diff}");
        }
    }

    #[test]
    fn crc8_and_crc16_lut_match_bitwise_reference() {
        fn ref_crc8(data: &[u8]) -> u8 {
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

        fn ref_crc16(data: &[u8]) -> u16 {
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

        assert_eq!(flac_crc8(&[]), ref_crc8(&[]));
        assert_eq!(flac_crc16(&[]), ref_crc16(&[]));
        for b in 0u8..=255 {
            assert_eq!(flac_crc8(&[b]), ref_crc8(&[b]));
            assert_eq!(flac_crc16(&[b]), ref_crc16(&[b]));
        }

        let mut state: u64 = 0x1234_5678_9ABC_DEF0;
        let mut buf = Vec::with_capacity(4096);
        for _ in 0..4096 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            buf.push((state >> 56) as u8);
        }
        for len in [1, 2, 3, 7, 15, 16, 31, 64, 255, 513, 2048, 4096] {
            let slice = &buf[..len];
            assert_eq!(flac_crc8(slice), ref_crc8(slice), "crc8 len={len}");
            assert_eq!(flac_crc16(slice), ref_crc16(slice), "crc16 len={len}");
        }
    }

    #[test]
    fn streaming_flac_verify_remux_and_audit_windows_match_in_memory() {
        let unique = format!(
            "at_stream_flac_parity_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();

        // > 300 KiB native FLAC so FlacFrameReader exercises multiple buffer refills/compactions
        let sample_rate = 44_100u32;
        let total_samples = 180_000usize;
        let samples: Vec<i16> = (0..total_samples)
            .map(|i| ((i as f32 * 0.03).sin() * 14_000.0) as i16)
            .collect();
        let native = build_native_flac_from_i16(&samples, sample_rate, 1024);
        assert!(native.len() > FLAC_STREAM_INITIAL_BUF + FLAC_STREAM_REFILL_THRESHOLD);

        let flac_path = dir.join("large.flac");
        let remux_out = dir.join("remuxed.flac");
        let bad_crc_path = dir.join("bad_crc.flac");
        let trunc_path = dir.join("truncated.flac");
        let wav_path = dir.join("test.wav");

        fs::write(&flac_path, &native).unwrap();
        let mut bad_crc = native.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0xFF;
        fs::write(&bad_crc_path, &bad_crc).unwrap();
        fs::write(&trunc_path, &native[..native.len() - 17]).unwrap();

        // 1. verify_flac_integrity parity
        assert_eq!(
            verify_flac_integrity(&flac_path).unwrap(),
            verify_flac_integrity_bytes(&native)
        );
        assert_eq!(
            verify_flac_integrity(&bad_crc_path).unwrap(),
            verify_flac_integrity_bytes(&bad_crc)
        );
        let trunc_stream = verify_flac_integrity(&trunc_path).unwrap();
        let trunc_mem = verify_flac_integrity_bytes(&native[..native.len() - 17]);
        assert_eq!(trunc_stream.valid, trunc_mem.valid);
        assert_eq!(trunc_stream.frame_count, trunc_mem.frame_count);
        assert_eq!(
            trunc_stream.decoded_total_samples,
            trunc_mem.decoded_total_samples
        );

        // 2. native FLAC streaming remux parity
        let (expected_remux, expected_res) = remux_fmp4_to_flac_bytes(&native).unwrap();
        let streamed_res = remux_fmp4_to_flac(&flac_path, &remux_out).unwrap();
        assert_eq!(streamed_res, expected_res);
        assert_eq!(fs::read(&remux_out).unwrap(), expected_remux);

        // 3. streaming native FLAC audit windows parity
        let select = |total: usize| {
            let span = total - 4096;
            (0..6).map(|idx| (span * idx) / 5).collect::<Vec<_>>()
        };
        let mem_win = decode_flac_audit_windows(&native, 4096, select)
            .unwrap()
            .unwrap();
        let file_win = decode_flac_audit_windows_file(&flac_path, 4096, select)
            .unwrap()
            .unwrap();
        assert_eq!(file_win.sample_rate, mem_win.sample_rate);
        assert_eq!(file_win.bit_depth, mem_win.bit_depth);
        assert_eq!(
            file_win.total_samples_per_channel,
            mem_win.total_samples_per_channel
        );
        assert_eq!(file_win.windows, mem_win.windows);

        // 4. streaming WAV audit windows parity
        let wav_frames = 32_768usize;
        let mut pcm_bytes = Vec::with_capacity(wav_frames * 4);
        for i in 0..wav_frames {
            let l = ((i as f32 * 0.04).sin() * 15_000.0) as i16;
            let r = ((i as f32 * 0.07).cos() * 11_000.0) as i16;
            pcm_bytes.extend_from_slice(&l.to_le_bytes());
            pcm_bytes.extend_from_slice(&r.to_le_bytes());
        }
        let mut wav = Vec::with_capacity(44 + pcm_bytes.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((36 + pcm_bytes.len()) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm_bytes.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm_bytes);
        fs::write(&wav_path, &wav).unwrap();

        let wav_mem = decode_flac_audit_windows(&wav, 4096, select)
            .unwrap()
            .unwrap();
        let wav_file = decode_flac_audit_windows_file(&wav_path, 4096, select)
            .unwrap()
            .unwrap();
        assert_eq!(wav_file.sample_rate, wav_mem.sample_rate);
        assert_eq!(wav_file.bit_depth, wav_mem.bit_depth);
        assert_eq!(
            wav_file.total_samples_per_channel,
            wav_mem.total_samples_per_channel
        );
        assert_eq!(wav_file.windows, wav_mem.windows);

        let _ = fs::remove_dir_all(&dir);
    }
}
