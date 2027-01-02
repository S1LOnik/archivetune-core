// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history
// Do not remove or alter this notice. - Per GPL-3.0 Section 4 & Section 5

use std::borrow::Cow;
use std::fmt;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::embedded_lyrics::vorbis_comments;
use crate::flac_remux::{
    FlacStreamInfo, mp4_flac_stream_info, parse_native_flac_headers, read_mp4_box,
};
use crate::ttml_parser::push_json_str;

/// Maximum payload size of a FLAC metadata block, including picture headers.
pub const MAX_FLAC_METADATA_BLOCK: usize = 0xff_ffff;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AudioTagMetadata {
    pub container: &'static str,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub track_number: Option<i32>,
    pub disc_number: Option<i32>,
    pub year: Option<i32>,
    pub duration_ms: Option<i64>,
    pub sample_rate: Option<i32>,
    pub channels: Option<i32>,
    pub bits_per_sample: Option<i32>,
    pub bitrate_kbps: Option<i32>,
    pub lyrics: Option<String>,
    pub artwork_offset: Option<usize>,
    pub artwork_len: Option<usize>,
    pub artwork_mime: Option<String>,
}

/// Parses embedded container metadata, artwork bounds, and audio stream properties
/// directly from container bytes (ID3v2/MP3, FLAC, Ogg Vorbis/Opus, MP4/M4A, WAV).
pub fn parse_audio_tags(data: &[u8]) -> Option<AudioTagMetadata> {
    parse_audio_tags_with_size(data, data.len() as u64)
}

fn parse_audio_tags_with_size(data: &[u8], actual_file_size: u64) -> Option<AudioTagMetadata> {
    if data.len() < 12 {
        return None;
    }
    if data.starts_with(b"fLaC") {
        return parse_flac(data);
    }
    if data.starts_with(b"OggS") {
        return parse_ogg(data);
    }
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE") {
        return parse_wav(data);
    }
    if data.get(4..8) == Some(b"ftyp") {
        return parse_mp4(data);
    }
    if data.starts_with(b"ID3") {
        return parse_mp3_with_id3_with_size(data, actual_file_size);
    }
    if looks_like_mpeg_sync(data) {
        return parse_mpeg_audio_only_with_size(data, 0, actual_file_size);
    }
    None
}

fn read_be_u16(b: &[u8]) -> Option<u16> {
    b.get(0..2).map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn read_le_u16(b: &[u8]) -> Option<u16> {
    b.get(0..2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn read_be_u32(b: &[u8]) -> Option<u32> {
    b.get(0..4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_le_u32(b: &[u8]) -> Option<u32> {
    b.get(0..4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_be_u64(b: &[u8]) -> Option<u64> {
    b.get(0..8)
        .map(|s| u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn read_le_u64(b: &[u8]) -> Option<u64> {
    b.get(0..8)
        .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn decode_syncsafe_u32(b: &[u8]) -> Option<u32> {
    if b.len() < 4 || b[..4].iter().any(|&x| x >= 0x80) {
        return None;
    }
    Some(((b[0] as u32) << 21) | ((b[1] as u32) << 14) | ((b[2] as u32) << 7) | (b[3] as u32))
}

fn parse_slash_int(raw: &str) -> Option<i32> {
    let head = raw.split('/').next()?.trim();
    head.parse::<i32>().ok().filter(|&v| v > 0)
}

fn parse_year_int(raw: &str) -> Option<i32> {
    let digits: String = raw
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.len() >= 4 {
        digits[..4]
            .parse::<i32>()
            .ok()
            .filter(|&y| (1..=9999).contains(&y))
    } else {
        None
    }
}

fn sanitize_tag_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "<unknown>" | "unknown" | "unknown artist" | "unknown album" | "unknown title"
    ) {
        return None;
    }
    Some(trimmed.to_string())
}

fn undo_unsync(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        out.push(bytes[i]);
        if bytes[i] == 0xFF && bytes.get(i + 1) == Some(&0x00) {
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn decode_id3_string(encoding: u8, bytes: &[u8]) -> String {
    match encoding {
        0 => bytes
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| b as char)
            .collect(),
        1 => {
            let sliced = trim_utf16_nul(bytes);
            if sliced.starts_with(&[0xFE, 0xFF]) {
                decode_utf16_be(&sliced[2..])
            } else if sliced.starts_with(&[0xFF, 0xFE]) {
                decode_utf16_le(&sliced[2..])
            } else {
                decode_utf16_le(sliced)
            }
        }
        2 => decode_utf16_be(trim_utf16_nul(bytes)),
        3 => {
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            String::from_utf8_lossy(&bytes[..end]).into_owned()
        }
        _ => String::from_utf8_lossy(bytes)
            .trim_end_matches('\0')
            .to_string(),
    }
}

fn trim_utf16_nul(bytes: &[u8]) -> &[u8] {
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == 0 && bytes[i + 1] == 0 {
            return &bytes[..i];
        }
        i += 2;
    }
    bytes
}

fn decode_utf16_le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn skip_encoded_nul(encoding: u8, bytes: &[u8]) -> usize {
    if encoding == 1 || encoding == 2 {
        let mut i = 0usize;
        while i + 1 < bytes.len() {
            if bytes[i] == 0 && bytes[i + 1] == 0 {
                return i + 2;
            }
            i += 2;
        }
        bytes.len()
    } else {
        bytes
            .iter()
            .position(|&b| b == 0)
            .map(|p| p + 1)
            .unwrap_or(bytes.len())
    }
}

fn parse_mp3_with_id3(data: &[u8]) -> Option<AudioTagMetadata> {
    parse_mp3_with_id3_with_size(data, data.len() as u64)
}

fn parse_mp3_with_id3_with_size(data: &[u8], actual_file_size: u64) -> Option<AudioTagMetadata> {
    if data.len() < 10 || &data[0..3] != b"ID3" {
        return None;
    }
    let version = data[3];
    let flags = data[5];
    let tag_size = decode_syncsafe_u32(&data[6..10])? as usize;
    let payload_end = (10usize.saturating_add(tag_size)).min(data.len());
    let mut meta = AudioTagMetadata {
        container: "mp3",
        ..AudioTagMetadata::default()
    };

    let tag_slice = &data[10..payload_end];
    let owned_unsync;
    let body: &[u8] = if (flags & 0x80) != 0 && version < 4 {
        owned_unsync = undo_unsync(tag_slice);
        &owned_unsync
    } else {
        tag_slice
    };
    let unsync_zero_offset = (flags & 0x80) == 0 || version >= 4;

    let mut pos = 0usize;
    if (flags & 0x40) != 0 && version >= 3 && body.len() >= 4 {
        let ext_len = if version == 4 {
            decode_syncsafe_u32(&body[0..4]).unwrap_or(0) as usize
        } else {
            4usize.saturating_add(read_be_u32(&body[0..4]).unwrap_or(0) as usize)
        };
        pos = ext_len.min(body.len());
    }

    while pos < body.len() {
        if body[pos] == 0 {
            break;
        }
        if version == 2 {
            if pos + 6 > body.len() {
                break;
            }
            let frame_id = std::str::from_utf8(&body[pos..pos + 3]).unwrap_or("");
            let frame_len = ((body[pos + 3] as usize) << 16)
                | ((body[pos + 4] as usize) << 8)
                | (body[pos + 5] as usize);
            pos += 6;
            if frame_len == 0 || pos + frame_len > body.len() {
                break;
            }
            let content = &body[pos..pos + frame_len];
            apply_id3_frame(
                frame_id,
                content,
                unsync_zero_offset.then_some(10 + pos),
                &mut meta,
            );
            pos += frame_len;
        } else {
            if pos + 10 > body.len() {
                break;
            }
            let frame_id = std::str::from_utf8(&body[pos..pos + 4]).unwrap_or("");
            let raw_len = if version == 4 {
                decode_syncsafe_u32(&body[pos + 4..pos + 8]).unwrap_or(0) as usize
            } else {
                read_be_u32(&body[pos + 4..pos + 8]).unwrap_or(0) as usize
            };
            let frame_flags = read_be_u16(&body[pos + 8..pos + 10]).unwrap_or(0);
            pos += 10;
            if raw_len == 0 || raw_len > body.len() - pos {
                break;
            }
            let frame_slice = &body[pos..pos + raw_len];
            let frame_unsync = version == 4 && (frame_flags & 0x0002) != 0;
            if frame_unsync {
                let decoded = undo_unsync(frame_slice);
                apply_id3_frame(frame_id, &decoded, None, &mut meta);
            } else {
                apply_id3_frame(
                    frame_id,
                    frame_slice,
                    unsync_zero_offset.then_some(10 + pos),
                    &mut meta,
                );
            }
            pos += raw_len;
        }
    }

    if let Some(mpeg) = parse_mpeg_audio_only_with_size(data, payload_end, actual_file_size) {
        if meta.duration_ms.is_none() {
            meta.duration_ms = mpeg.duration_ms;
        }
        meta.sample_rate = mpeg.sample_rate;
        meta.channels = mpeg.channels;
        meta.bitrate_kbps = mpeg.bitrate_kbps;
    }

    Some(meta)
}

fn apply_id3_frame(
    frame_id: &str,
    content: &[u8],
    abs_frame_offset: Option<usize>,
    meta: &mut AudioTagMetadata,
) {
    if content.is_empty() {
        return;
    }
    let encoding = content[0];
    match frame_id {
        "TIT2" | "TT2" => {
            if meta.title.is_none() {
                meta.title = sanitize_tag_text(&decode_id3_string(encoding, &content[1..]));
            }
        }
        "TPE1" | "TP1" => {
            if meta.artist.is_none() {
                meta.artist = sanitize_tag_text(&decode_id3_string(encoding, &content[1..]));
            }
        }
        "TPE2" | "TP2" => {
            if meta.album_artist.is_none() {
                meta.album_artist = sanitize_tag_text(&decode_id3_string(encoding, &content[1..]));
            }
        }
        "TALB" | "TAL" => {
            if meta.album.is_none() {
                meta.album = sanitize_tag_text(&decode_id3_string(encoding, &content[1..]));
            }
        }
        "TRCK" | "TRK" => {
            if meta.track_number.is_none() {
                meta.track_number = parse_slash_int(&decode_id3_string(encoding, &content[1..]));
            }
        }
        "TPOS" | "TPA" => {
            if meta.disc_number.is_none() {
                meta.disc_number = parse_slash_int(&decode_id3_string(encoding, &content[1..]));
            }
        }
        "TYER" | "TDRC" | "TYE" => {
            if meta.year.is_none() {
                meta.year = parse_year_int(&decode_id3_string(encoding, &content[1..]));
            }
        }
        "TLEN" | "TLE" => {
            if meta.duration_ms.is_none()
                && let Ok(ms) = decode_id3_string(encoding, &content[1..])
                    .trim()
                    .parse::<i64>()
                && ms > 0
            {
                meta.duration_ms = Some(ms);
            }
        }
        "USLT" | "ULT" => {
            if meta.lyrics.is_none() && content.len() > 4 {
                let desc_start = 4;
                let desc_len = skip_encoded_nul(encoding, &content[desc_start..]);
                let text_start = (desc_start + desc_len).min(content.len());
                let text = decode_id3_string(encoding, &content[text_start..]);
                meta.lyrics = sanitize_tag_text(&text);
            }
        }
        "SYLT" | "SLT" => {
            if content.len() > 6 && content[4] == 2 {
                let desc_len = skip_encoded_nul(encoding, &content[6..]);
                let body = &content[(6 + desc_len).min(content.len())..];
                if let Some(lrc) = decode_sylt_to_lrc(encoding, body) {
                    meta.lyrics = Some(lrc);
                }
            }
        }
        "APIC" | "PIC" => {
            if meta.artwork_offset.is_none()
                && let Some((rel_off, img_len, mime)) = locate_id3_picture(frame_id, content)
                && let Some(base) = abs_frame_offset
            {
                meta.artwork_offset = Some(base + rel_off);
                meta.artwork_len = Some(img_len);
                meta.artwork_mime = Some(mime);
            }
        }
        _ => {}
    }
}

fn decode_sylt_to_lrc(encoding: u8, mut body: &[u8]) -> Option<String> {
    let mut lines = Vec::new();
    while !body.is_empty() {
        let nul = skip_encoded_nul(encoding, body);
        let text = decode_id3_string(encoding, &body[..nul]);
        if body.len() < nul + 4 {
            break;
        }
        let ts_ms = read_be_u32(&body[nul..nul + 4])? as u64;
        body = &body[nul + 4..];
        let mins = ts_ms / 60_000;
        let secs = (ts_ms % 60_000) / 1000;
        let cs = (ts_ms % 1000) / 10;
        let cleaned = text.trim();
        if !cleaned.is_empty() {
            lines.push(format!("[{mins:02}:{secs:02}.{cs:02}]{cleaned}"));
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn locate_id3_picture(frame_id: &str, content: &[u8]) -> Option<(usize, usize, String)> {
    if content.len() < 4 {
        return None;
    }
    let encoding = content[0];
    if frame_id == "PIC" {
        if content.len() < 6 {
            return None;
        }
        let mime = match &content[1..4] {
            b"PNG" => "image/png".to_string(),
            _ => "image/jpeg".to_string(),
        };
        let desc_len = skip_encoded_nul(encoding, &content[5..]);
        let off = 5 + desc_len;
        if off < content.len() {
            return Some((off, content.len() - off, mime));
        }
        return None;
    }

    let mime_end = content[1..].iter().position(|&b| b == 0)?;
    let mime = String::from_utf8_lossy(&content[1..1 + mime_end]).into_owned();
    let after_mime = 1 + mime_end + 1;
    if after_mime >= content.len() {
        return None;
    }
    // skip picture type byte (1 byte) + description string
    let desc_start = after_mime + 1;
    if desc_start > content.len() {
        return None;
    }
    let desc_len = skip_encoded_nul(encoding, &content[desc_start..]);
    let off = desc_start + desc_len;
    if off < content.len() {
        Some((off, content.len() - off, mime))
    } else {
        None
    }
}

pub(crate) fn looks_like_mpeg_sync(data: &[u8]) -> bool {
    data.len() >= 4 && data[0] == 0xFF && (data[1] & 0xE0) == 0xE0
}

fn mpeg_sample_rate(version_bits: u8, sr_bits: u8) -> Option<i32> {
    let base = match sr_bits {
        0 => 44_100,
        1 => 48_000,
        2 => 32_000,
        _ => return None,
    };
    match version_bits {
        3 => Some(base),     // MPEG 1
        2 => Some(base / 2), // MPEG 2
        0 => Some(base / 4), // MPEG 2.5
        _ => None,
    }
}

fn mpeg_bitrate_kbps(version_bits: u8, layer: u8, br_bits: u8) -> Option<i32> {
    if br_bits == 0 || br_bits == 15 {
        return None;
    }
    const MPEG1_L1: [i32; 16] = [
        0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0,
    ];
    const MPEG1_L2: [i32; 16] = [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0,
    ];
    const MPEG1_L3: [i32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const MPEG2_L1: [i32; 16] = [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0,
    ];
    const MPEG2_L2_L3: [i32; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    let idx = br_bits as usize;
    match (version_bits, layer) {
        (3, 3) => Some(MPEG1_L1[idx]),
        (3, 2) => Some(MPEG1_L2[idx]),
        (3, 1) => Some(MPEG1_L3[idx]),
        (2 | 0, 3) => Some(MPEG2_L1[idx]),
        (2 | 0, 2 | 1) => Some(MPEG2_L2_L3[idx]),
        _ => None,
    }
}

fn parse_mpeg_audio_only_with_size(
    data: &[u8],
    start_offset: usize,
    actual_file_size: u64,
) -> Option<AudioTagMetadata> {
    let search_limit = start_offset
        .saturating_add(8192)
        .min(data.len().checked_sub(4)?);
    let mut header_off = None;
    let mut i = start_offset;
    while i <= search_limit {
        if data[i] == 0xFF && (data[i + 1] & 0xE0) == 0xE0 {
            let vb = (data[i + 1] >> 3) & 0x03;
            let layer = (data[i + 1] >> 1) & 0x03;
            let br_idx = (data[i + 2] >> 4) & 0x0F;
            let sr_idx = (data[i + 2] >> 2) & 0x03;
            if vb != 1 && layer != 0 && br_idx != 0 && br_idx != 15 && sr_idx != 3 {
                header_off = Some(i);
                break;
            }
        }
        i += 1;
    }
    let off = header_off?;
    let h = &data[off..off + 4];
    let version_bits = (h[1] >> 3) & 0x03;
    let layer = (h[1] >> 1) & 0x03;
    let br_bits = (h[2] >> 4) & 0x0F;
    let sr_bits = (h[2] >> 2) & 0x03;
    let ch_mode = (h[3] >> 6) & 0x03;

    let sample_rate = mpeg_sample_rate(version_bits, sr_bits)?;
    let bitrate_kbps = mpeg_bitrate_kbps(version_bits, layer, br_bits)?;
    let channels = if ch_mode == 3 { 1 } else { 2 };
    let samples_per_frame = match (version_bits, layer) {
        (_, 3) => 384,  // Layer I
        (_, 2) => 1152, // Layer II
        (3, 1) => 1152, // MPEG-1 Layer III
        _ => 576,       // MPEG-2/2.5 Layer III
    };

    // Check Xing / Info header
    let side_info = if version_bits == 3 {
        if channels == 1 { 17 } else { 32 }
    } else if channels == 1 {
        9
    } else {
        17
    };
    let xing_off = off + 4 + side_info;
    let mut duration_ms = None;
    if let Some(tag) = data.get(xing_off..xing_off + 4)
        && (tag == b"Xing" || tag == b"Info")
        && let Some(flags) = data.get(xing_off + 4..xing_off + 8).and_then(read_be_u32)
        && (flags & 0x01) != 0
        && let Some(frames) = data.get(xing_off + 8..xing_off + 12).and_then(read_be_u32)
    {
        duration_ms =
            Some(((frames as i64) * (samples_per_frame as i64) * 1000) / (sample_rate as i64));
    }

    if duration_ms.is_none() && bitrate_kbps > 0 {
        let payload_bytes = actual_file_size.saturating_sub(off as u64);
        duration_ms = Some(
            ((u128::from(payload_bytes) * 8) / (bitrate_kbps as u128)).min(i64::MAX as u128) as i64,
        );
    }

    Some(AudioTagMetadata {
        container: "mp3",
        sample_rate: Some(sample_rate),
        channels: Some(channels),
        bitrate_kbps: Some(bitrate_kbps),
        duration_ms,
        ..AudioTagMetadata::default()
    })
}

fn parse_flac(data: &[u8]) -> Option<AudioTagMetadata> {
    if data.len() < 8 || !data.starts_with(b"fLaC") {
        return None;
    }
    let mut meta = AudioTagMetadata {
        container: "flac",
        ..AudioTagMetadata::default()
    };
    let mut pos = 4usize;

    while pos + 4 <= data.len() {
        let header = data[pos];
        let is_last = (header & 0x80) != 0;
        let block_type = header & 0x7F;
        let block_len = ((data[pos + 1] as usize) << 16)
            | ((data[pos + 2] as usize) << 8)
            | (data[pos + 3] as usize);
        pos += 4;
        let Some(block) = data
            .get(pos..)
            .and_then(|remaining| remaining.get(..block_len))
        else {
            break;
        };
        match block_type {
            0 if pos == 8 => {
                if let Ok(info) = FlacStreamInfo::parse(block) {
                    meta.sample_rate = Some(info.sample_rate as i32);
                    meta.channels = Some(info.channels as i32);
                    meta.bits_per_sample = Some(info.bits_per_sample as i32);
                    if info.total_samples > 0 {
                        meta.duration_ms =
                            Some((info.total_samples * 1000 / u64::from(info.sample_rate)) as i64);
                    }
                }
            }
            4 => apply_vorbis_comment(block, &mut meta),
            6 if meta.artwork_offset.is_none() => {
                if let Some(picture) = parse_flac_picture(block) {
                    meta.artwork_offset = Some(pos + picture.offset);
                    meta.artwork_len = Some(picture.len);
                    meta.artwork_mime = Some(picture.mime.to_owned());
                }
            }
            _ => {}
        }
        pos += block_len;
        if is_last {
            break;
        }
    }

    Some(meta)
}

struct FlacPicture<'a> {
    offset: usize,
    len: usize,
    mime: &'a str,
    width: u32,
    height: u32,
}

fn parse_flac_picture(block: &[u8]) -> Option<FlacPicture<'_>> {
    let mime_len = read_be_u32(block.get(4..)?)? as usize;
    let (mime, rest) = block.get(8..)?.split_at_checked(mime_len)?;
    let desc_len = read_be_u32(rest)? as usize;
    let dimensions = rest.get(4..)?.get(desc_len..)?;
    let img_len = read_be_u32(dimensions.get(16..)?)? as usize;
    let image = dimensions.get(20..)?;
    if img_len == 0 || img_len > image.len() || !mime.iter().all(|b| (0x20..=0x7e).contains(b)) {
        return None;
    }
    Some(FlacPicture {
        offset: block.len() - image.len(),
        len: img_len,
        mime: std::str::from_utf8(mime).ok()?,
        width: read_be_u32(dimensions)?,
        height: read_be_u32(dimensions.get(4..)?)?,
    })
}

fn apply_vorbis_comment(block: &[u8], meta: &mut AudioTagMetadata) {
    for (key, value) in vorbis_comment_kv(block) {
        apply_key_value_tag(key, value, meta);
    }
}

fn apply_key_value_tag(key: &str, value: &str, meta: &mut AudioTagMetadata) {
    let Some(cleaned) = sanitize_tag_text(value) else {
        return;
    };
    match key.trim().to_ascii_uppercase().as_str() {
        "TITLE" => {
            meta.title.get_or_insert(cleaned);
        }
        "ARTIST" => {
            meta.artist.get_or_insert(cleaned);
        }
        "ALBUMARTIST" | "ALBUM ARTIST" => {
            meta.album_artist.get_or_insert(cleaned);
        }
        "ALBUM" => {
            meta.album.get_or_insert(cleaned);
        }
        "TRACKNUMBER" => {
            if meta.track_number.is_none() {
                meta.track_number = parse_slash_int(&cleaned);
            }
        }
        "DISCNUMBER" => {
            if meta.disc_number.is_none() {
                meta.disc_number = parse_slash_int(&cleaned);
            }
        }
        "DATE" | "YEAR" => {
            if meta.year.is_none() {
                meta.year = parse_year_int(&cleaned);
            }
        }
        "LYRICS" | "UNSYNCEDLYRICS" => {
            meta.lyrics.get_or_insert(cleaned);
        }
        _ => {}
    }
}

fn parse_ogg(data: &[u8]) -> Option<AudioTagMetadata> {
    let mut meta = AudioTagMetadata {
        container: "ogg",
        ..AudioTagMetadata::default()
    };
    let mut pos = 0usize;
    let mut pre_skip = 0u64;
    let mut packet_idx = 0usize;

    while pos + 27 <= data.len() && &data[pos..pos + 4] == b"OggS" && packet_idx < 6 {
        let seg_count = data[pos + 26] as usize;
        let seg_table_end = pos + 27 + seg_count;
        if seg_table_end > data.len() {
            break;
        }
        let body_len: usize = data[pos + 27..seg_table_end]
            .iter()
            .map(|&s| s as usize)
            .sum();
        let body_start = seg_table_end;
        let body_end = body_start + body_len;
        if body_end > data.len() {
            break;
        }
        let pkt = &data[body_start..body_end];

        if pkt.starts_with(b"\x01vorbis") {
            // The complete Vorbis identification header includes the framing bit.
            if pkt.len() < 30 || pkt[7..11] != [0; 4] || pkt[11] == 0 || pkt[29] & 1 == 0 {
                return None;
            }
            let rate = i32::try_from(read_le_u32(&pkt[12..16])?).ok()?;
            if rate == 0 {
                return None;
            }
            meta.container = "ogg-vorbis";
            meta.channels = Some(pkt[11] as i32);
            meta.sample_rate = Some(rate);
        } else if pkt.starts_with(b"\x03vorbis") && pkt.len() > 7 {
            apply_vorbis_comment(&pkt[7..], &mut meta);
        } else if pkt.starts_with(b"OpusHead") && pkt.len() >= 19 {
            meta.container = "opus";
            meta.channels = Some(pkt[9] as i32);
            pre_skip = read_le_u16(&pkt[10..12]).unwrap_or(0) as u64;
            meta.sample_rate = Some(48_000);
        } else if pkt.starts_with(b"OpusTags") && pkt.len() > 8 {
            apply_vorbis_comment(&pkt[8..], &mut meta);
        }

        pos = body_end;
        packet_idx += 1;
    }

    // Scan tail window for final OggS page granule position to compute accurate duration.
    let tail_start = data.len().saturating_sub(65_536);
    if let Some(last_page) = rfind_subslice(&data[tail_start..], b"OggS") {
        let abs = tail_start + last_page;
        if abs + 14 <= data.len()
            && let Some(granule) = read_le_u64(&data[abs + 6..abs + 14])
            && granule != u64::MAX
            && let Some(sr) = meta.sample_rate.filter(|&s| s > 0)
        {
            let net_samples = granule.saturating_sub(pre_skip);
            if net_samples > 0 {
                meta.duration_ms = (u128::from(net_samples) * 1000 / sr as u128)
                    .try_into()
                    .ok();
            }
        }
    }

    Some(meta)
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn parse_wav(data: &[u8]) -> Option<AudioTagMetadata> {
    if data.len() < 12 || !data.starts_with(b"RIFF") || &data[8..12] != b"WAVE" {
        return None;
    }
    let mut meta = AudioTagMetadata {
        container: "wav",
        ..AudioTagMetadata::default()
    };
    let mut byte_rate = 0u32;
    let mut data_bytes = 0u64;
    let mut pos = 12usize;

    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = read_le_u32(&data[pos + 4..pos + 8]).unwrap_or(0) as usize;
        pos += 8;
        let end = pos.checked_add(size)?;
        if id == b"data" {
            // Metadata callers can supply a header-only prefix.
            data_bytes = size as u64;
            if end > data.len() {
                break;
            }
        }
        if end > data.len() {
            return None;
        }
        let chunk = &data[pos..end];

        if id == b"fmt " && chunk.len() >= 16 {
            meta.channels = read_le_u16(&chunk[2..4]).map(|v| v as i32);
            meta.sample_rate = read_le_u32(&chunk[4..8]).map(|v| v as i32);
            byte_rate = read_le_u32(&chunk[8..12]).unwrap_or(0);
            meta.bits_per_sample = read_le_u16(&chunk[14..16]).map(|v| v as i32);
        } else if id == b"LIST" && chunk.starts_with(b"INFO") {
            parse_wav_list_info(&chunk[4..], &mut meta);
        } else if (id == b"id3 " || id == b"ID3 ")
            && chunk.starts_with(b"ID3")
            && let Some(id3_meta) = parse_mp3_with_id3(chunk)
        {
            if meta.title.is_none() {
                meta.title = id3_meta.title;
            }
            if meta.artist.is_none() {
                meta.artist = id3_meta.artist;
            }
            if meta.album.is_none() {
                meta.album = id3_meta.album;
            }
            if meta.year.is_none() {
                meta.year = id3_meta.year;
            }
        }

        pos = end + (size & 1);
    }

    if byte_rate > 0 && data_bytes > 0 {
        meta.duration_ms = Some(((data_bytes * 1000) / (byte_rate as u64)) as i64);
        meta.bitrate_kbps = Some(((u64::from(byte_rate) * 8) / 1000) as i32);
    }
    Some(meta)
}

fn parse_wav_list_info(info: &[u8], meta: &mut AudioTagMetadata) {
    let mut pos = 0usize;
    while pos + 8 <= info.len() {
        let id = &info[pos..pos + 4];
        let size = read_le_u32(&info[pos + 4..pos + 8]).unwrap_or(0) as usize;
        pos += 8;
        let Some(value) = info[pos..].get(..size) else {
            break;
        };
        let end = pos + size;
        let val = String::from_utf8_lossy(value);
        if let Some(cleaned) = sanitize_tag_text(&val) {
            match id {
                b"INAM" => meta.title.get_or_insert(cleaned),
                b"IART" => meta.artist.get_or_insert(cleaned),
                b"IPRD" => meta.album.get_or_insert(cleaned),
                b"ICRD" => {
                    if meta.year.is_none() {
                        meta.year = parse_year_int(&cleaned);
                    }
                    pos = end + (size & 1);
                    continue;
                }
                b"ITRK" => {
                    if meta.track_number.is_none() {
                        meta.track_number = parse_slash_int(&cleaned);
                    }
                    pos = end + (size & 1);
                    continue;
                }
                _ => {
                    pos = end + (size & 1);
                    continue;
                }
            };
        }
        pos = end + (size & 1);
    }
}

fn parse_mp4(data: &[u8]) -> Option<AudioTagMetadata> {
    let mut meta = AudioTagMetadata {
        container: "mp4",
        ..AudioTagMetadata::default()
    };
    walk_mp4_boxes(data, 0, data.len(), 0, &mut meta);
    Some(meta)
}

fn walk_mp4_boxes(
    data: &[u8],
    start: usize,
    end: usize,
    depth: usize,
    meta: &mut AudioTagMetadata,
) {
    if depth > 12 {
        return;
    }
    let mut pos = start;
    while let Some((atom, body_end)) = read_mp4_box(data, pos, end) {
        let body_start = atom.payload_offset;

        match &atom.box_type {
            b"moov" | b"udta" | b"trak" | b"mdia" => {
                walk_mp4_boxes(data, body_start, body_end, depth + 1, meta);
            }
            b"meta" if atom.payload.len() >= 4 => {
                walk_mp4_boxes(data, body_start + 4, body_end, depth + 1, meta);
            }
            b"ilst" => parse_mp4_ilst(data, body_start, body_end, meta),
            b"mvhd" => parse_mp4_mvhd(atom.payload, meta),
            _ => {}
        }

        pos = body_end;
    }
}

fn parse_mp4_mvhd(body: &[u8], meta: &mut AudioTagMetadata) {
    if body.len() < 20 {
        return;
    }
    let version = body[0];
    if version == 0 && body.len() >= 20 {
        let timescale = read_be_u32(&body[12..16]).unwrap_or(0) as i64;
        let duration = read_be_u32(&body[16..20]).unwrap_or(0) as i64;
        if timescale > 0 && duration > 0 {
            meta.duration_ms = Some((duration * 1000) / timescale);
        }
    } else if version == 1 && body.len() >= 32 {
        let timescale = read_be_u32(&body[20..24]).unwrap_or(0) as i64;
        let duration = read_be_u64(&body[24..32]).unwrap_or(0);
        if timescale > 0 && duration > 0 && duration != u64::MAX {
            meta.duration_ms = i64::try_from(u128::from(duration) * 1000 / timescale as u128).ok();
        }
    }
}

fn parse_mp4_ilst(data: &[u8], start: usize, end: usize, meta: &mut AudioTagMetadata) {
    let mut pos = start;
    while let Some((atom, atom_end)) = read_mp4_box(data, pos, end) {
        let mut inner = atom.payload_offset;
        while let Some((item, next)) = read_mp4_box(data, inner, atom_end) {
            if &item.box_type == b"data"
                && let Some(payload) = item.payload.get(8..)
            {
                let data_type = read_be_u32(item.payload).unwrap_or(0);
                let payload_start = item.payload_offset + 8;
                match &atom.box_type {
                    b"\xA9nam" => {
                        meta.title = sanitize_tag_text(&String::from_utf8_lossy(payload));
                    }
                    b"\xA9ART" => {
                        meta.artist = sanitize_tag_text(&String::from_utf8_lossy(payload));
                    }
                    b"aART" => {
                        meta.album_artist = sanitize_tag_text(&String::from_utf8_lossy(payload));
                    }
                    b"\xA9alb" => {
                        meta.album = sanitize_tag_text(&String::from_utf8_lossy(payload));
                    }
                    b"\xA9day" => {
                        meta.year = parse_year_int(&String::from_utf8_lossy(payload));
                    }
                    b"\xA9lyr" => {
                        meta.lyrics = sanitize_tag_text(&String::from_utf8_lossy(payload));
                    }
                    b"trkn" if payload.len() >= 4 => {
                        if let Some(t) = read_be_u16(&payload[2..4]).filter(|&n| n > 0) {
                            meta.track_number = Some(t as i32);
                        }
                    }
                    b"disk" if payload.len() >= 4 => {
                        if let Some(d) = read_be_u16(&payload[2..4]).filter(|&n| n > 0) {
                            meta.disc_number = Some(d as i32);
                        }
                    }
                    b"covr" if meta.artwork_offset.is_none() => {
                        let mime = if data_type == 14 {
                            "image/png"
                        } else {
                            "image/jpeg"
                        };
                        meta.artwork_offset = Some(payload_start);
                        meta.artwork_len = Some(payload.len());
                        meta.artwork_mime = Some(mime.to_string());
                    }
                    _ => {}
                }
            }
            inner = next;
        }
        pos = atom_end;
    }
}

/// Serializes extracted container metadata into JSON for Kotlin `LocalAudioMetadataReader`.
pub fn parse_audio_tags_to_json(data: &[u8]) -> Option<String> {
    let meta = parse_audio_tags(data)?;
    let mut out = String::with_capacity(256);
    out.push_str("{\"container\":");
    push_json_str(&mut out, meta.container);
    if let Some(v) = &meta.title {
        out.push_str(",\"title\":");
        push_json_str(&mut out, v);
    }
    if let Some(v) = &meta.artist {
        out.push_str(",\"artist\":");
        push_json_str(&mut out, v);
    }
    if let Some(v) = &meta.album_artist {
        out.push_str(",\"albumArtist\":");
        push_json_str(&mut out, v);
    }
    if let Some(v) = &meta.album {
        out.push_str(",\"album\":");
        push_json_str(&mut out, v);
    }
    if let Some(v) = meta.track_number {
        let _ = write!(out, ",\"trackNumber\":{v}");
    }
    if let Some(v) = meta.disc_number {
        let _ = write!(out, ",\"discNumber\":{v}");
    }
    if let Some(v) = meta.year {
        let _ = write!(out, ",\"year\":{v}");
    }
    if let Some(v) = meta.duration_ms {
        let _ = write!(out, ",\"durationMs\":{v}");
    }
    if let Some(v) = meta.sample_rate {
        let _ = write!(out, ",\"sampleRate\":{v}");
    }
    if let Some(v) = meta.channels {
        let _ = write!(out, ",\"channels\":{v}");
    }
    if let Some(v) = meta.bits_per_sample {
        let _ = write!(out, ",\"bitsPerSample\":{v}");
    }
    if let Some(v) = meta.bitrate_kbps {
        let _ = write!(out, ",\"bitrateKbps\":{v}");
    }
    if let Some(v) = &meta.lyrics {
        out.push_str(",\"lyrics\":");
        push_json_str(&mut out, v);
    }
    if let Some(v) = meta.artwork_offset {
        let _ = write!(out, ",\"artworkOffset\":{v}");
    }
    if let Some(v) = meta.artwork_len {
        let _ = write!(out, ",\"artworkLength\":{v}");
    }
    if let Some(v) = &meta.artwork_mime {
        out.push_str(",\"artworkMime\":");
        push_json_str(&mut out, v);
    }
    out.push('}');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_syncsafe(val: u32) -> [u8; 4] {
        [
            ((val >> 21) & 0x7F) as u8,
            ((val >> 14) & 0x7F) as u8,
            ((val >> 7) & 0x7F) as u8,
            (val & 0x7F) as u8,
        ]
    }

    #[test]
    fn empty_and_oversized_id3_frames_are_ignored() {
        assert!(parse_audio_tags(&[]).is_none());
        let data = b"ID3\x03\0\0\0\0\0\x0aTIT2\xff\xff\xff\xff\0\0";
        assert!(parse_audio_tags(data).unwrap().title.is_none());
        scan_id3_extra(data, &mut ExtraTags::default());
    }

    #[test]
    fn parses_synthetic_id3v24_frames() {
        let mut frames = Vec::new();
        for (id, val) in [
            (b"TIT2", "Группа крови 🎶"),
            (b"TPE1", "Кино"),
            (b"TRCK", "04/12"),
            (b"TDRC", "2026-05-01"),
        ] {
            frames.extend_from_slice(id);
            let len = (1 + val.len()) as u32;
            frames.extend_from_slice(&encode_syncsafe(len));
            frames.extend_from_slice(&[0, 0]);
            frames.push(3); // UTF-8
            frames.extend_from_slice(val.as_bytes());
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(b"ID3\x04\x00\x00");
        buf.extend_from_slice(&encode_syncsafe(frames.len() as u32));
        buf.extend_from_slice(&frames);

        let parsed = parse_audio_tags(&buf).unwrap();
        assert_eq!(parsed.container, "mp3");
        assert_eq!(parsed.title.as_deref(), Some("Группа крови 🎶"));
        assert_eq!(parsed.artist.as_deref(), Some("Кино"));
        assert_eq!(parsed.track_number, Some(4));
        assert_eq!(parsed.year, Some(2026));
    }

    #[test]
    fn parses_synthetic_flac_streaminfo_and_vorbis_comment() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"fLaC");
        // STREAMINFO (type 0, length 34)
        buf.push(0x00);
        buf.extend_from_slice(&[0, 0, 34]);
        let mut si = [0u8; 34];
        si[..4].copy_from_slice(&[0x10, 0, 0x10, 0]); // 4096 samples per block
        // 44100 Hz, 2 ch, 16 bps, 441000 samples (= 10s)
        let packed: u64 = (44_100u64 << 44) | ((2 - 1) << 41) | ((16 - 1) << 36) | 441_000u64;
        si[10..18].copy_from_slice(&packed.to_be_bytes());
        buf.extend_from_slice(&si);

        // VORBIS_COMMENT (type 4, is_last = true)
        let mut vc = Vec::new();
        vc.extend_from_slice(&4u32.to_le_bytes());
        vc.extend_from_slice(b"test");
        vc.extend_from_slice(&2u32.to_le_bytes());
        for kv in [b"TITLE=Nightfall".as_slice(), b"ALBUM=Midnight".as_slice()] {
            vc.extend_from_slice(&(kv.len() as u32).to_le_bytes());
            vc.extend_from_slice(kv);
        }
        buf.push(0x84);
        buf.push(((vc.len() >> 16) & 0xFF) as u8);
        buf.push(((vc.len() >> 8) & 0xFF) as u8);
        buf.push((vc.len() & 0xFF) as u8);
        buf.extend_from_slice(&vc);

        let parsed = parse_audio_tags(&buf).unwrap();
        assert_eq!(parsed.sample_rate, Some(44_100));
        assert_eq!(parsed.channels, Some(2));
        assert_eq!(parsed.bits_per_sample, Some(16));
        assert_eq!(parsed.duration_ms, Some(10_000));
        assert_eq!(parsed.title.as_deref(), Some("Nightfall"));
        assert_eq!(parsed.album.as_deref(), Some("Midnight"));
    }

    #[test]
    fn parses_synthetic_wav_pcm_duration_and_info() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&2u16.to_le_bytes()); // 2 ch
        buf.extend_from_slice(&48_000u32.to_le_bytes());
        buf.extend_from_slice(&192_000u32.to_le_bytes()); // byte rate
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&1_920_000u32.to_le_bytes()); // 10 seconds

        let parsed = parse_audio_tags(&buf).unwrap();
        assert_eq!(parsed.sample_rate, Some(48_000));
        assert_eq!(parsed.duration_ms, Some(10_000));
    }

    #[test]
    fn ogg_granule_duration_uses_wide_arithmetic() {
        let mut page = vec![0; 28 + 19];
        page[..4].copy_from_slice(b"OggS");
        page[26..28].copy_from_slice(&[1, 19]);
        page[28..36].copy_from_slice(b"OpusHead");
        page[36..38].copy_from_slice(&[1, 2]);
        page[6..14].copy_from_slice(&i64::MAX.to_le_bytes());
        assert_eq!(
            parse_audio_tags(&page).unwrap().duration_ms,
            Some(i64::MAX / 48)
        );
        page[6..14].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(parse_audio_tags(&page).unwrap().duration_ms, None);
    }
}

/// Comprehensive container/audio/tag/replaygain/artwork/lyrics metadata for UI & diagnostics.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct RichAudioMetadata {
    /// Human-readable container label (`"Native FLAC"`, `"fMP4/DASH"`, `"Opus/OGG"`, `"M4A/AAC"`, `"MP3"`, etc.).
    pub container: String,
    pub codec: String,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub channels: u32,
    pub average_bitrate_kbps: u32,
    pub duration_ms: u64,
    pub file_size_bytes: u64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub isrc: Option<String>,
    pub replaygain_track_gain: Option<String>,
    pub replaygain_track_peak: Option<String>,
    pub replaygain_album_gain: Option<String>,
    pub replaygain_album_peak: Option<String>,
    pub integrated_lufs: Option<f32>,
    pub true_peak_db: Option<f32>,
    pub has_cover_art: bool,
    pub cover_art_width: Option<u32>,
    pub cover_art_height: Option<u32>,
    pub cover_art_mime: Option<String>,
    pub has_synced_lyrics: bool,
    pub has_plain_lyrics: bool,
    pub synced_lyrics: Option<String>,
    pub plain_lyrics: Option<String>,
}

/// Specification for lossless in-place native `.flac` metadata rewriting.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlacMetadataWriteSpec {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub isrc: Option<String>,
    pub replaygain_track_gain: Option<String>,
    pub replaygain_track_peak: Option<String>,
    pub replaygain_album_gain: Option<String>,
    pub replaygain_album_peak: Option<String>,
    pub lufs: Option<String>,
    pub true_peak: Option<String>,
    pub synced_lyrics: Option<String>,
    pub plain_lyrics: Option<String>,
    pub cover_art_bytes: Option<Vec<u8>>,
    pub cover_art_mime: Option<String>,
    /// Remove existing `PICTURE` blocks when no nonempty replacement is supplied.
    pub clear_cover_art: bool,
    /// Preserve unrelated existing Vorbis Comments rather than replacing all comments.
    pub preserve_existing_comments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataError {
    InvalidFlac(String),
    Io(String),
}

impl fmt::Display for MetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFlac(msg) => write!(f, "invalid FLAC file: {msg}"),
            Self::Io(msg) => write!(f, "metadata I/O error: {msg}"),
        }
    }
}

impl std::error::Error for MetadataError {}

/// Parse width, height, and detected MIME type directly from encoded image bytes
/// (PNG, JPEG SOF0..SOF15, WebP, GIF, BMP).
pub fn parse_image_dimensions(bytes: &[u8]) -> Option<(u32, u32, &'static str)> {
    // PNG
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h, "image/png"));
        }
    }
    // GIF
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        if w > 0 && h > 0 {
            return Some((w, h, "image/gif"));
        }
    }
    // BMP
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        if w > 0 && h > 0 {
            return Some((w, h, "image/bmp"));
        }
    }
    // WebP (RIFF....WEBP)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" && bytes.len() >= 30 {
            let w =
                1 + ((bytes[24] as u32) | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
            let h =
                1 + ((bytes[27] as u32) | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
            return Some((w, h, "image/webp"));
        }
        if chunk == b"VP8L" && bytes.len() >= 25 {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            return Some((w, h, "image/webp"));
        }
        if chunk == b"VP8 "
            && bytes.len() >= 30
            && bytes[23] == 0x9D
            && bytes[24] == 0x01
            && bytes[25] == 0x2A
        {
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            if w > 0 && h > 0 {
                return Some((w, h, "image/webp"));
            }
        }
    }
    // JPEG SOF markers
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 <= bytes.len() {
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            let is_sof = matches!(
                marker,
                0xC0 | 0xC1
                    | 0xC2
                    | 0xC3
                    | 0xC5
                    | 0xC6
                    | 0xC7
                    | 0xC9
                    | 0xCA
                    | 0xCB
                    | 0xCD
                    | 0xCE
                    | 0xCF
            );
            if is_sof && seg_len >= 7 && i + 7 <= bytes.len() {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                if w > 0 && h > 0 {
                    return Some((w, h, "image/jpeg"));
                }
            }
            i += seg_len;
        }
        return Some((0, 0, "image/jpeg"));
    }
    None
}

fn sniff_image_mime(bytes: &[u8]) -> &'static str {
    parse_image_dimensions(bytes)
        .map(|(_, _, mime)| mime)
        .unwrap_or("application/octet-stream")
}

fn parse_float_db(raw: &str) -> Option<f32> {
    let mut cleaned = raw.trim();
    for suffix in ["dBTP", "dbtp", "dB", "db", "LUFS", "lufs", "LU", "lu"] {
        if let Some(stripped) = cleaned.strip_suffix(suffix) {
            cleaned = stripped.trim();
        }
    }
    cleaned.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

#[derive(Default)]
struct ExtraTags {
    genre: Option<String>,
    isrc: Option<String>,
    rg_track_gain: Option<String>,
    rg_track_peak: Option<String>,
    rg_album_gain: Option<String>,
    rg_album_peak: Option<String>,
    integrated_lufs: Option<f32>,
    true_peak_db: Option<f32>,
    flac_picture_dims: Option<(u32, u32)>,
}

fn parse_replaygain_peak(raw: &str) -> Option<f32> {
    raw.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn apply_extra_kv(key: &str, value: &str, extra: &mut ExtraTags) {
    let Some(cleaned) = sanitize_tag_text(value) else {
        return;
    };
    let upper = key.trim().to_ascii_uppercase();
    let short_key = upper.rsplit(':').next().unwrap_or(&upper);
    match short_key {
        "GENRE" | "TCON" => {
            extra.genre.get_or_insert(cleaned);
        }
        "ISRC" | "TSRC" => {
            extra.isrc.get_or_insert(cleaned);
        }
        "REPLAYGAIN_TRACK_GAIN" => {
            if let Some(gain_db) = parse_float_db(&cleaned) {
                extra.integrated_lufs.get_or_insert(-18.0 - gain_db);
                extra.rg_track_gain.get_or_insert(cleaned);
            }
        }
        "REPLAYGAIN_TRACK_PEAK" => {
            if let Some(lin) = parse_replaygain_peak(&cleaned) {
                if lin > 0.0 {
                    extra.true_peak_db.get_or_insert(20.0 * lin.log10());
                }
                extra.rg_track_peak.get_or_insert(cleaned);
            }
        }
        "REPLAYGAIN_ALBUM_GAIN" if parse_float_db(&cleaned).is_some() => {
            extra.rg_album_gain.get_or_insert(cleaned);
        }
        "REPLAYGAIN_ALBUM_PEAK" if parse_replaygain_peak(&cleaned).is_some() => {
            extra.rg_album_peak.get_or_insert(cleaned);
        }
        "LUFS" | "INTEGRATED_LUFS" | "REPLAYGAIN_TRACK_LOUDNESS" => {
            if let Some(v) = parse_float_db(&cleaned) {
                extra.integrated_lufs = Some(v);
            }
        }
        "TRUE_PEAK" | "TRUE_PEAK_DB" | "REPLAYGAIN_TRACK_TRUE_PEAK" => {
            if let Some(v) = parse_float_db(&cleaned) {
                extra.true_peak_db = Some(v);
            }
        }
        "R128_TRACK_GAIN" => {
            if let Ok(q78) = cleaned.parse::<i16>() {
                let db = f32::from(q78) / 256.0;
                extra.integrated_lufs.get_or_insert(-23.0 - db);
                extra.rg_track_gain.get_or_insert(format!("{db:+.2} dB"));
            }
        }
        _ => {}
    }
}

fn vorbis_comment_kv(block: &[u8]) -> impl Iterator<Item = (&str, &str)> {
    vorbis_comments(block, 0)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let (key, value) = std::str::from_utf8(entry).ok()?.split_once('=')?;
            Some((key.trim(), value))
        })
}

fn scan_flac_extra_blocks(data: &[u8], extra: &mut ExtraTags) {
    if data.len() < 8 || !data.starts_with(b"fLaC") {
        return;
    }
    let mut pos = 4usize;
    while pos + 4 <= data.len() {
        let header = data[pos];
        let is_last = (header & 0x80) != 0;
        let block_type = header & 0x7F;
        let block_len = ((data[pos + 1] as usize) << 16)
            | ((data[pos + 2] as usize) << 8)
            | (data[pos + 3] as usize);
        pos += 4;
        let Some(block) = data
            .get(pos..)
            .and_then(|remaining| remaining.get(..block_len))
        else {
            break;
        };
        match block_type {
            4 => {
                for (k, v) in vorbis_comment_kv(block) {
                    apply_extra_kv(k, v, extra);
                }
            }
            6 if extra.flac_picture_dims.is_none() => {
                if let Some(picture) = parse_flac_picture(block)
                    && picture.width > 0
                    && picture.height > 0
                {
                    extra.flac_picture_dims = Some((picture.width, picture.height));
                }
            }
            _ => {}
        }
        pos += block_len;
        if is_last {
            break;
        }
    }
}

fn scan_ogg_extra(data: &[u8], extra: &mut ExtraTags) {
    let mut pos = 0usize;
    let mut packet_idx = 0usize;
    while pos + 27 <= data.len() && &data[pos..pos + 4] == b"OggS" && packet_idx < 8 {
        let seg_count = data[pos + 26] as usize;
        let seg_end = pos + 27 + seg_count;
        if seg_end > data.len() {
            break;
        }
        let body_len: usize = data[pos + 27..seg_end].iter().map(|&s| s as usize).sum();
        let body_end = seg_end + body_len;
        if body_end > data.len() {
            break;
        }
        let pkt = &data[seg_end..body_end];
        if pkt.starts_with(b"\x03vorbis") && pkt.len() > 7 {
            for (k, v) in vorbis_comment_kv(&pkt[7..]) {
                apply_extra_kv(k, v, extra);
            }
        } else if pkt.starts_with(b"OpusTags") && pkt.len() > 8 {
            for (k, v) in vorbis_comment_kv(&pkt[8..]) {
                apply_extra_kv(k, v, extra);
            }
        }
        pos = body_end;
        packet_idx += 1;
    }
}

fn scan_id3_extra(data: &[u8], extra: &mut ExtraTags) {
    if data.len() < 10 || !data.starts_with(b"ID3") {
        return;
    }
    let version = data[3];
    if !(3..=4).contains(&version) {
        return;
    }
    let Some(tag_size) = decode_syncsafe_u32(&data[6..10]).map(|v| v as usize) else {
        return;
    };
    let end = (10 + tag_size).min(data.len());
    let mut pos = 10usize;
    while pos + 10 <= end {
        let id = &data[pos..pos + 4];
        if id == b"\0\0\0\0" {
            break;
        }
        let frame_size = if version == 4 {
            decode_syncsafe_u32(&data[pos + 4..pos + 8]).unwrap_or(0) as usize
        } else {
            read_be_u32(&data[pos + 4..pos + 8]).unwrap_or(0) as usize
        };
        if frame_size == 0 || frame_size > end - pos - 10 {
            break;
        }
        let payload = &data[pos + 10..pos + 10 + frame_size];
        if let Ok(id_str) = std::str::from_utf8(id) {
            match id_str {
                "TCON" if !payload.is_empty() => {
                    let txt = decode_id3_string(payload[0], &payload[1..]);
                    if !txt.trim().is_empty() {
                        apply_extra_kv("GENRE", txt.trim(), extra);
                    }
                }
                "TSRC" if !payload.is_empty() => {
                    let txt = decode_id3_string(payload[0], &payload[1..]);
                    if !txt.trim().is_empty() {
                        apply_extra_kv("ISRC", txt.trim(), extra);
                    }
                }
                "TXXX" if payload.len() >= 2 => {
                    let enc = payload[0];
                    let body = &payload[1..];
                    let (desc, val) = decode_id3_txxx(enc, body);
                    if !desc.is_empty() && !val.is_empty() {
                        apply_extra_kv(&desc, &val, extra);
                    }
                }
                _ => {}
            }
        }
        pos += 10 + frame_size;
    }
}

fn decode_id3_txxx(encoding: u8, body: &[u8]) -> (String, String) {
    match encoding {
        0 | 3 => {
            let split = body.iter().position(|&b| b == 0).unwrap_or(body.len());
            let k = String::from_utf8_lossy(&body[..split]).trim().to_string();
            let v = if split < body.len() {
                String::from_utf8_lossy(&body[split + 1..])
                    .trim_matches('\0')
                    .trim()
                    .to_string()
            } else {
                String::new()
            };
            (k, v)
        }
        _ => {
            let s = decode_id3_string(encoding, body);
            (String::new(), s)
        }
    }
}

fn detect_mp4_audio_codec_and_container(
    data: &[u8],
) -> (String, String, Option<crate::flac_remux::FlacStreamInfo>) {
    let container_label = crate::flac_remux::detect_mp4_container_label(data);
    if let Some(si) = mp4_flac_stream_info(data) {
        return (container_label, "FLAC".to_string(), Some(si));
    }
    if mp4_has_sample_entry(data, b"fLaC") {
        return (container_label, "FLAC".to_string(), None);
    }
    if mp4_has_sample_entry(data, b"alac") {
        return ("M4A/ALAC".to_string(), "ALAC".to_string(), None);
    }
    if mp4_has_sample_entry(data, b"Opus") {
        return (container_label, "Opus".to_string(), None);
    }
    if mp4_has_sample_entry(data, b"mp4a") {
        return ("M4A/AAC".to_string(), "AAC".to_string(), None);
    }
    (container_label, "MP4".to_string(), None)
}

fn mp4_has_sample_entry(data: &[u8], target: &[u8; 4]) -> bool {
    fn find(data: &[u8], path: &[&[u8; 4]], target: &[u8; 4]) -> Option<()> {
        let mut pos = 0;
        while let Some((atom, next)) = read_mp4_box(data, pos, data.len()) {
            if let Some((expected, rest)) = path.split_first() {
                if &atom.box_type == *expected && find(atom.payload, rest, target).is_some() {
                    return Some(());
                }
            } else if &atom.box_type == b"stsd"
                && let Some(entries) = atom.payload.get(8..)
                && let Some(count) = atom.payload.get(4..8).and_then(read_be_u32)
            {
                let mut cursor = 0;
                let mut found = false;
                for _ in 0..count {
                    let (entry, end) = read_mp4_box(entries, cursor, entries.len())?;
                    found |= &entry.box_type == target && entry.payload.len() >= 28;
                    cursor = end;
                }
                if found && cursor == entries.len() {
                    return Some(());
                }
            }
            pos = next;
        }
        None
    }
    find(data, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"], target).is_some()
}

fn map_container_and_codec(
    raw_container: &str,
    data: &[u8],
) -> (String, String, Option<crate::flac_remux::FlacStreamInfo>) {
    match raw_container {
        "flac" => ("Native FLAC".to_string(), "FLAC".to_string(), None),
        "opus" => ("Opus/OGG".to_string(), "Opus".to_string(), None),
        "ogg-vorbis" => ("Ogg Vorbis".to_string(), "Vorbis".to_string(), None),
        "ogg" => ("Ogg".to_string(), "Ogg".to_string(), None),
        "mp3" => ("MP3".to_string(), "MP3".to_string(), None),
        "wav" => ("WAV".to_string(), "PCM".to_string(), None),
        "mp4" => detect_mp4_audio_codec_and_container(data),
        other => (other.to_string(), other.to_ascii_uppercase(), None),
    }
}

/// Extract full `RichAudioMetadata` from container bytes (`extension` optional for lyrics fallback).
pub fn read_audio_metadata_bytes(data: &[u8], extension: Option<&str>) -> RichAudioMetadata {
    read_audio_metadata_bytes_with_size(data, extension, data.len() as u64)
}

fn read_audio_metadata_bytes_with_size(
    data: &[u8],
    extension: Option<&str>,
    actual_file_size: u64,
) -> RichAudioMetadata {
    let base = parse_audio_tags_with_size(data, actual_file_size).unwrap_or_default();
    let mut extra = ExtraTags::default();
    if data.starts_with(b"fLaC") {
        scan_flac_extra_blocks(data, &mut extra);
    } else if data.starts_with(b"OggS") {
        scan_ogg_extra(data, &mut extra);
    } else if data.starts_with(b"ID3") {
        scan_id3_extra(data, &mut extra);
    }

    let (container, codec, fmp4_si) = map_container_and_codec(base.container, data);

    let mut sample_rate = base.sample_rate.unwrap_or(0).max(0) as u32;
    let mut bit_depth = base.bits_per_sample.unwrap_or(0).max(0) as u32;
    let mut channels = base.channels.unwrap_or(0).max(0) as u32;
    let mut duration_ms = base.duration_ms.unwrap_or(0).max(0) as u64;

    if let Some(si) = fmp4_si {
        if sample_rate == 0 {
            sample_rate = si.sample_rate;
        }
        if bit_depth == 0 {
            bit_depth = si.bits_per_sample;
        }
        if channels == 0 {
            channels = si.channels;
        }
        if duration_ms == 0 && si.sample_rate > 0 && si.total_samples > 0 {
            duration_ms = (si.total_samples * 1000) / si.sample_rate as u64;
        }
    }

    let file_size_bytes = actual_file_size;
    let average_bitrate_kbps = if let Some(b) = base.bitrate_kbps.filter(|&v| v > 0) {
        b as u32
    } else if let Some(kbps) =
        (u128::from(file_size_bytes) * 8).checked_div(u128::from(duration_ms))
    {
        u32::try_from(kbps).unwrap_or(u32::MAX)
    } else {
        0
    };

    let (cover_art_width, cover_art_height, cover_art_mime, has_cover_art) =
        if let (Some(off), Some(len)) = (base.artwork_offset, base.artwork_len)
            && let Some(img) = data.get(off..).and_then(|tail| tail.get(..len))
            && len > 0
        {
            let parsed_img = parse_image_dimensions(img);
            let mime = base
                .artwork_mime
                .clone()
                .filter(|m| !m.is_empty())
                .or_else(|| parsed_img.map(|(_, _, m)| m.to_string()));
            let dims = parsed_img
                .filter(|(w, h, _)| *w > 0 && *h > 0)
                .map(|(w, h, _)| (w, h))
                .or(extra.flac_picture_dims);
            (dims.map(|(w, _)| w), dims.map(|(_, h)| h), mime, true)
        } else {
            (None, None, None, false)
        };

    let lyrics_bd =
        crate::embedded_lyrics::extract_embedded_lyrics_breakdown(data, extension, None);

    RichAudioMetadata {
        container,
        codec,
        sample_rate,
        bit_depth,
        channels,
        average_bitrate_kbps,
        duration_ms,
        file_size_bytes,
        title: base.title,
        artist: base.artist,
        album_artist: base.album_artist,
        album: base.album,
        genre: extra.genre,
        track_number: base.track_number.filter(|&v| v > 0).map(|v| v as u32),
        disc_number: base.disc_number.filter(|&v| v > 0).map(|v| v as u32),
        year: base.year.filter(|&v| v > 0).map(|v| v as u32),
        isrc: extra.isrc,
        replaygain_track_gain: extra.rg_track_gain,
        replaygain_track_peak: extra.rg_track_peak,
        replaygain_album_gain: extra.rg_album_gain,
        replaygain_album_peak: extra.rg_album_peak,
        integrated_lufs: extra.integrated_lufs,
        true_peak_db: extra.true_peak_db,
        has_cover_art,
        cover_art_width,
        cover_art_height,
        cover_art_mime,
        has_synced_lyrics: lyrics_bd.has_synced,
        has_plain_lyrics: lyrics_bd.has_plain,
        synced_lyrics: lyrics_bd.synced_lyrics,
        plain_lyrics: lyrics_bd.plain_lyrics,
    }
}

/// Maximum audio file size read into memory by file-based `at-core` helpers (512 MiB).
pub const MAX_AUDIO_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// Read a file into memory enforcing a hard byte cap to prevent unbounded OOM spikes.
pub(crate) fn read_file_bounded(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;

    let file = fs::File::open(path)?;
    let meta_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if meta_len > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "file size ({meta_len} bytes) exceeds maximum allowed limit ({max_bytes} bytes)"
            ),
        ));
    }

    let mut buf = Vec::new();
    let reserve_hint = usize::try_from(meta_len.min(max_bytes)).unwrap_or(0);
    if reserve_hint > 0 {
        buf.try_reserve_exact(reserve_hint).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::OutOfMemory,
                format!("failed to reserve {reserve_hint} bytes: {e}"),
            )
        })?;
    }

    let limit = max_bytes.saturating_add(1);
    file.take(limit).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds maximum allowed limit ({max_bytes} bytes)"),
        ));
    }
    Ok(buf)
}

/// Extracted embedded album cover art payload and dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverArtData {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Extracts a zero-copy slice of the embedded cover artwork bytes and its MIME type
/// from container bytes (FLAC `PICTURE`, ID3v2 `APIC`/`PIC`, MP4 `covr`).
pub fn extract_artwork_bytes(data: &[u8]) -> Option<(&[u8], String)> {
    let base = parse_audio_tags(data)?;
    let off = base.artwork_offset?;
    let len = base.artwork_len?;
    if len == 0 {
        return None;
    }
    let img = data.get(off..).and_then(|tail| tail.get(..len))?;
    let mime = base
        .artwork_mime
        .filter(|m| !m.trim().is_empty())
        .or_else(|| parse_image_dimensions(img).map(|(_, _, m)| m.to_string()))
        .unwrap_or_else(|| sniff_image_mime(img).to_string());
    Some((img, mime))
}

/// Extracts embedded cover artwork bytes, MIME type, and parsed pixel dimensions
/// from container bytes.
pub fn extract_cover_art(data: &[u8]) -> Option<CoverArtData> {
    let (img, mime) = extract_artwork_bytes(data)?;
    let dims = parse_image_dimensions(img)
        .filter(|(w, h, _)| *w > 0 && *h > 0)
        .map(|(w, h, _)| (w, h))
        .or_else(|| {
            if data.starts_with(b"fLaC") {
                let mut extra = ExtraTags::default();
                scan_flac_extra_blocks(data, &mut extra);
                extra.flac_picture_dims
            } else {
                None
            }
        });
    Some(CoverArtData {
        bytes: img.to_vec(),
        mime,
        width: dims.map(|(w, _)| w),
        height: dims.map(|(_, h)| h),
    })
}

/// Maximum container metadata bytes buffered in memory during streaming file inspection (32 MiB).
const MAX_STREAM_METADATA_BYTES: usize = 32 * 1024 * 1024;
/// Extra MPEG bytes read after an ID3v2 tag (or file start) to locate the first frame + Xing header.
const MPEG_HEADER_SCAN_BYTES: usize = 8 * 1024 + 128;
/// Tail window scanned in Ogg files to locate the final `OggS` page granule position.
const OGG_TAIL_SCAN_BYTES: u64 = 65_536;

fn read_exact_or_eof(file: &mut fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read as _;
    let mut read_total = 0usize;
    while read_total < buf.len() {
        match file.read(&mut buf[read_total..]) {
            Ok(0) => break,
            Ok(n) => read_total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(read_total)
}

fn read_stream_flac_headers(
    file: &mut fs::File,
    max_bytes: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    file.seek(SeekFrom::Start(4))?;
    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(b"fLaC");

    loop {
        let mut hdr = [0u8; 4];
        let n = read_exact_or_eof(file, &mut hdr)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&hdr[..n]);
        if n < 4 {
            break;
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let block_len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);
        if out.len().saturating_add(block_len) > max_bytes {
            return Ok(None);
        }
        let prev_len = out.len();
        file.take(block_len as u64).read_to_end(&mut out)?;
        if out.len() - prev_len < block_len || is_last {
            break;
        }
    }
    Ok(Some(out))
}

fn read_stream_flac_artwork(file: &mut fs::File) -> std::io::Result<Option<CoverArtData>> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    file.seek(SeekFrom::Start(4))?;
    loop {
        let mut hdr = [0u8; 4];
        let n = read_exact_or_eof(file, &mut hdr)?;
        if n < 4 {
            return Ok(None);
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let block_type = hdr[0] & 0x7F;
        let block_len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);
        if block_type == 6 && block_len <= MAX_FLAC_METADATA_BLOCK {
            let mut synthetic = Vec::with_capacity(8 + block_len);
            synthetic.extend_from_slice(b"fLaC");
            synthetic.push(0x80 | 6);
            synthetic.extend_from_slice(&hdr[1..4]);
            let prev = synthetic.len();
            file.take(block_len as u64).read_to_end(&mut synthetic)?;
            if synthetic.len() - prev < block_len {
                return Ok(None);
            }
            if let Some(cover) = extract_cover_art(&synthetic) {
                return Ok(Some(cover));
            }
        } else {
            file.seek(SeekFrom::Current(block_len as i64))?;
        }
        if is_last {
            return Ok(None);
        }
    }
}

fn read_stream_wav_headers(
    file: &mut fs::File,
    file_size: u64,
    magic: &[u8; 12],
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(magic);
    file.seek(SeekFrom::Start(12))?;
    let mut pos = 12u64;
    let mut data_chunk_len: Option<u32> = None;

    while pos.saturating_add(8) <= file_size {
        let mut hdr = [0u8; 8];
        if read_exact_or_eof(file, &mut hdr)? < 8 {
            break;
        }
        let id = &hdr[0..4];
        let chunk_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let chunk_size_u64 = u64::from(chunk_size);
        let Some(chunk_end) = pos
            .checked_add(8)
            .and_then(|p| p.checked_add(chunk_size_u64))
        else {
            return Ok(None);
        };
        let next_pos = chunk_end.saturating_add(chunk_size_u64 & 1);

        if id == b"data" {
            data_chunk_len = Some(chunk_size);
            if chunk_end > file_size {
                break;
            }
            pos = next_pos;
            if pos < file_size {
                file.seek(SeekFrom::Start(pos))?;
            }
            continue;
        }

        if chunk_end > file_size {
            // Preserve `parse_wav`'s truncated-chunk rejection parity.
            out.extend_from_slice(&hdr);
            return Ok(Some(out));
        }

        let want_chunk = id == b"fmt " || id == b"LIST" || id == b"id3 " || id == b"ID3 ";
        if want_chunk {
            let chunk_size_usize = chunk_size as usize;
            let pad = chunk_size_usize & 1;
            if out
                .len()
                .saturating_add(8)
                .saturating_add(chunk_size_usize)
                .saturating_add(pad)
                > MAX_STREAM_METADATA_BYTES
            {
                return Ok(None);
            }
            out.extend_from_slice(&hdr);
            let prev = out.len();
            file.take(chunk_size_u64).read_to_end(&mut out)?;
            if out.len() - prev < chunk_size_usize {
                return Ok(None);
            }
            if pad == 1 {
                if next_pos <= file_size {
                    let mut pad_byte = [0u8; 1];
                    if read_exact_or_eof(file, &mut pad_byte)? == 1 {
                        out.push(pad_byte[0]);
                    }
                } else {
                    out.push(0);
                }
            }
            pos = next_pos;
        } else {
            pos = next_pos;
            if pos < file_size {
                file.seek(SeekFrom::Start(pos))?;
            }
        }
    }

    if let Some(dlen) = data_chunk_len {
        out.extend_from_slice(b"data");
        out.extend_from_slice(&dlen.to_le_bytes());
    }
    Ok(Some(out))
}

fn read_stream_ogg_headers_and_tail(
    file: &mut fs::File,
    file_size: u64,
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    file.seek(SeekFrom::Start(0))?;
    let mut out = Vec::with_capacity(8192);
    let mut pos = 0u64;
    let mut page_count = 0usize;

    while page_count < 8 && pos.saturating_add(27) <= file_size {
        let mut hdr = [0u8; 27];
        if read_exact_or_eof(file, &mut hdr)? < 27 || &hdr[0..4] != b"OggS" {
            break;
        }
        let seg_count = hdr[26] as usize;
        let mut segs = vec![0u8; seg_count];
        if read_exact_or_eof(file, &mut segs)? < seg_count {
            break;
        }
        let body_len: usize = segs.iter().map(|&s| s as usize).sum();
        let page_total = 27usize.saturating_add(seg_count).saturating_add(body_len);
        if pos.saturating_add(page_total as u64) > file_size {
            break;
        }
        if out.len().saturating_add(page_total) > MAX_STREAM_METADATA_BYTES {
            return Ok(None);
        }
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&segs);
        let prev = out.len();
        file.take(body_len as u64).read_to_end(&mut out)?;
        if out.len() - prev < body_len {
            break;
        }
        pos = pos.saturating_add(page_total as u64);
        page_count += 1;
    }

    let tail_start = file_size.saturating_sub(OGG_TAIL_SCAN_BYTES);
    if tail_start <= pos {
        let remaining = file_size.saturating_sub(pos);
        if out.len().saturating_add(remaining as usize) > MAX_STREAM_METADATA_BYTES {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(pos))?;
        file.take(remaining).read_to_end(&mut out)?;
    } else {
        // Non-OggS separator terminates prefix header scans while keeping the exact 64 KiB tail aligned.
        out.extend_from_slice(&[0u8; 4]);
        let tail_len = file_size - tail_start;
        if out.len().saturating_add(tail_len as usize) > MAX_STREAM_METADATA_BYTES {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(tail_start))?;
        file.take(tail_len).read_to_end(&mut out)?;
    }

    Ok(Some(out))
}

fn read_stream_mp4_headers(
    file: &mut fs::File,
    file_size: u64,
    need_frag_marker: bool,
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    file.seek(SeekFrom::Start(0))?;
    let mut out = Vec::with_capacity(8192);
    let mut pos = 0u64;
    let mut has_ftyp = false;
    let mut has_moov = false;
    let mut has_frag_marker = false;

    while pos.saturating_add(8) <= file_size {
        file.seek(SeekFrom::Start(pos))?;
        let mut hdr = [0u8; 8];
        if read_exact_or_eof(file, &mut hdr)? < 8 {
            break;
        }
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = if size32 == 1 {
            if pos.saturating_add(16) > file_size {
                return Ok(None);
            }
            let mut ext = [0u8; 8];
            if read_exact_or_eof(file, &mut ext)? < 8 {
                return Ok(None);
            }
            (u64::from_be_bytes(ext), 16u64)
        } else if size32 == 0 {
            (file_size - pos, 8u64)
        } else {
            (u64::from(size32), 8u64)
        };

        if box_size < header_len || pos.saturating_add(box_size) > file_size {
            return Ok(None);
        }

        if &box_type == b"ftyp" || &box_type == b"moov" {
            let Ok(box_size_usize) = usize::try_from(box_size) else {
                return Ok(None);
            };
            if out.len().saturating_add(box_size_usize) > MAX_STREAM_METADATA_BYTES {
                return Ok(None);
            }
            file.seek(SeekFrom::Start(pos))?;
            let prev = out.len();
            file.take(box_size).read_to_end(&mut out)?;
            if out.len() - prev < box_size_usize {
                return Ok(None);
            }
            if &box_type == b"ftyp" {
                has_ftyp = true;
            } else {
                has_moov = true;
            }
        } else if need_frag_marker
            && !has_frag_marker
            && (&box_type == b"moof" || &box_type == b"sidx" || &box_type == b"styp")
        {
            out.extend_from_slice(&8u32.to_be_bytes());
            out.extend_from_slice(&box_type);
            has_frag_marker = true;
        }

        pos = pos.saturating_add(box_size);
        if has_ftyp && has_moov && (!need_frag_marker || has_frag_marker) {
            break;
        }
    }

    if !has_ftyp {
        return Ok(None);
    }
    Ok(Some(out))
}

fn read_stream_metadata_bytes(
    file: &mut fs::File,
    file_size: u64,
    magic: &[u8; 12],
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    if magic.starts_with(b"fLaC") {
        return read_stream_flac_headers(file, MAX_STREAM_METADATA_BYTES);
    }
    if magic.starts_with(b"ID3") {
        let Some(tag_size) = decode_syncsafe_u32(&magic[6..10]) else {
            return Ok(None);
        };
        let want = (10u64)
            .saturating_add(u64::from(tag_size))
            .saturating_add(MPEG_HEADER_SCAN_BYTES as u64)
            .min(file_size);
        let Ok(want_usize) = usize::try_from(want) else {
            return Ok(None);
        };
        if want_usize > MAX_STREAM_METADATA_BYTES {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(0))?;
        let mut buf = Vec::with_capacity(want_usize);
        file.take(want).read_to_end(&mut buf)?;
        return Ok(Some(buf));
    }
    if looks_like_mpeg_sync(magic) {
        let want = (MPEG_HEADER_SCAN_BYTES as u64).min(file_size);
        file.seek(SeekFrom::Start(0))?;
        let mut buf = Vec::with_capacity(want as usize);
        file.take(want).read_to_end(&mut buf)?;
        return Ok(Some(buf));
    }
    if magic.starts_with(b"RIFF") && &magic[8..12] == b"WAVE" {
        return read_stream_wav_headers(file, file_size, magic);
    }
    if magic.starts_with(b"OggS") {
        return read_stream_ogg_headers_and_tail(file, file_size);
    }
    if &magic[4..8] == b"ftyp" {
        return read_stream_mp4_headers(file, file_size, true);
    }
    Ok(None)
}

/// Read full `RichAudioMetadata` from a file path on disk using streaming seek I/O.
pub fn read_audio_metadata_file(path: &Path) -> Result<RichAudioMetadata, MetadataError> {
    let ext = path.extension().and_then(|s| s.to_str());
    read_audio_metadata_file_with_ext(path, ext)
}

pub(crate) fn read_audio_metadata_file_with_ext(
    path: &Path,
    ext: Option<&str>,
) -> Result<RichAudioMetadata, MetadataError> {
    let mut file = fs::File::open(path)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    let file_size = file
        .metadata()
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?
        .len();

    let mut magic = [0u8; 12];
    let magic_len = read_exact_or_eof(&mut file, &mut magic)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    if magic_len < 12 {
        return Ok(read_audio_metadata_bytes_with_size(
            &magic[..magic_len],
            ext,
            file_size,
        ));
    }

    if let Some(header_bytes) = read_stream_metadata_bytes(&mut file, file_size, &magic)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?
    {
        return Ok(read_audio_metadata_bytes_with_size(
            &header_bytes,
            ext,
            file_size,
        ));
    }

    drop(file);
    let bytes = read_file_bounded(path, MAX_AUDIO_FILE_BYTES)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    Ok(read_audio_metadata_bytes(&bytes, ext))
}

/// Read embedded cover artwork from an audio file on disk using streaming seek I/O.
pub fn read_artwork_file(path: &Path) -> Result<Option<CoverArtData>, MetadataError> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    let mut file = fs::File::open(path)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    let file_size = file
        .metadata()
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?
        .len();

    let mut magic = [0u8; 12];
    let magic_len = read_exact_or_eof(&mut file, &mut magic)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    if magic_len < 12 {
        return Ok(None);
    }

    if magic.starts_with(b"fLaC") {
        return read_stream_flac_artwork(&mut file)
            .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())));
    }
    if magic.starts_with(b"ID3") {
        if let Some(tag_size) = decode_syncsafe_u32(&magic[6..10]) {
            let want = (10u64).saturating_add(u64::from(tag_size)).min(file_size);
            if let Ok(want_usize) = usize::try_from(want)
                && want_usize <= MAX_STREAM_METADATA_BYTES
            {
                file.seek(SeekFrom::Start(0)).map_err(|e| {
                    MetadataError::Io(format!("failed to read {}: {e}", path.display()))
                })?;
                let mut buf = Vec::with_capacity(want_usize);
                file.take(want).read_to_end(&mut buf).map_err(|e| {
                    MetadataError::Io(format!("failed to read {}: {e}", path.display()))
                })?;
                return Ok(extract_cover_art(&buf));
            }
        }
    } else if &magic[4..8] == b"ftyp" {
        if let Some(header_bytes) = read_stream_mp4_headers(&mut file, file_size, false)
            .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?
        {
            return Ok(extract_cover_art(&header_bytes));
        }
    } else if (magic.starts_with(b"RIFF") && &magic[8..12] == b"WAVE")
        || magic.starts_with(b"OggS")
        || looks_like_mpeg_sync(&magic)
    {
        return Ok(None);
    }

    drop(file);
    let bytes = read_file_bounded(path, MAX_AUDIO_FILE_BYTES)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    Ok(extract_cover_art(&bytes))
}

fn build_vorbis_comment_payload(
    comments: &[(&str, Cow<'_, str>)],
) -> Result<Vec<u8>, MetadataError> {
    let vendor = b"ArchiveTune/at-core";
    let len = comments
        .iter()
        .try_fold(8 + vendor.len(), |len, (key, value)| {
            len.checked_add(5)?
                .checked_add(key.len())?
                .checked_add(value.len())
                .filter(|&size| size <= MAX_FLAC_METADATA_BLOCK)
        })
        .ok_or_else(|| {
            MetadataError::InvalidFlac("Vorbis comments exceed the FLAC metadata block size".into())
        })?;
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    out.extend_from_slice(vendor);
    out.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for (k, v) in comments {
        let entry_len = k.len() + 1 + v.len();
        out.extend_from_slice(&(entry_len as u32).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.push(b'=');
        out.extend_from_slice(v.as_bytes());
    }
    Ok(out)
}

fn build_flac_picture_payload(
    img_bytes: &[u8],
    mime_override: Option<&str>,
) -> Result<Vec<u8>, MetadataError> {
    let mime = mime_override
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| sniff_image_mime(img_bytes));

    let len = 32usize
        .checked_add(mime.len())
        .and_then(|len| len.checked_add(img_bytes.len()))
        .filter(|&len| len <= MAX_FLAC_METADATA_BLOCK)
        .ok_or_else(|| {
            MetadataError::InvalidFlac("cover art exceeds the FLAC metadata block size".into())
        })?;
    if !mime.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err(MetadataError::InvalidFlac(
            "cover art MIME type must be printable ASCII".into(),
        ));
    }
    let (width, height) = parse_image_dimensions(img_bytes)
        .map(|(w, h, _)| (w, h))
        .unwrap_or_default();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&3u32.to_be_bytes()); // Picture type 3: Cover (front)
    out.extend_from_slice(&(mime.len() as u32).to_be_bytes());
    out.extend_from_slice(mime.as_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // Description length = 0
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&24u32.to_be_bytes()); // Color depth
    out.extend_from_slice(&0u32.to_be_bytes()); // Indexed colors
    out.extend_from_slice(&(img_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(img_bytes);
    Ok(out)
}

fn write_flac_block(out: &mut Vec<u8>, block_type: u8, is_last: bool, payload: &[u8]) {
    let header_byte = (block_type & 0x7F) | if is_last { 0x80 } else { 0x00 };
    let len = payload.len() as u32;
    out.push(header_byte);
    out.push(((len >> 16) & 0xFF) as u8);
    out.push(((len >> 8) & 0xFF) as u8);
    out.push((len & 0xFF) as u8);
    out.extend_from_slice(payload);
}

fn build_updated_flac_header_bytes<'a>(
    data: &'a [u8],
    spec: &'a FlacMetadataWriteSpec,
) -> Result<(Vec<u8>, usize), MetadataError> {
    let parsed =
        parse_native_flac_headers(data).map_err(|e| MetadataError::InvalidFlac(e.to_string()))?;
    let mut blocks: Vec<(u8, Cow<'_, [u8]>)> = vec![(0, Cow::Borrowed(&data[8..42]))];
    let mut merged_comments = Vec::new();
    let mut pictures = Vec::new();
    let replacement_cover = spec
        .cover_art_bytes
        .as_deref()
        .filter(|img| !img.is_empty());
    for (block_type, payload) in parsed.other_blocks {
        match block_type {
            1 => {}
            4 => {
                if spec.preserve_existing_comments {
                    merged_comments.extend(
                        vorbis_comment_kv(payload).map(|(key, value)| (key, Cow::Borrowed(value))),
                    );
                }
            }
            6 => {
                if !spec.clear_cover_art && replacement_cover.is_none() {
                    pictures.push(Cow::Borrowed(payload));
                }
            }
            _ => blocks.push((block_type, Cow::Borrowed(payload))),
        }
    }

    let mut set_comment = |key, aliases: &[&str], val: Option<Cow<'a, str>>| {
        if let Some(v) = val {
            merged_comments.retain(|(ek, _)| {
                !ek.eq_ignore_ascii_case(key)
                    && !aliases.iter().any(|alias| ek.eq_ignore_ascii_case(alias))
            });
            if !v.trim().is_empty() {
                merged_comments.push((key, v));
            }
        }
    };

    for (key, aliases, value) in [
        (
            "ALBUMARTIST",
            ["ALBUM ARTIST"].as_slice(),
            &spec.album_artist,
        ),
        ("SYNCEDLYRICS", &["SYNCLYRICS"], &spec.synced_lyrics),
        ("UNSYNCEDLYRICS", &["UNSYNCED LYRICS"], &spec.plain_lyrics),
    ] {
        set_comment(key, aliases, value.as_deref().map(Cow::Borrowed));
    }
    for (key, value) in [
        ("TITLE", &spec.title),
        ("ARTIST", &spec.artist),
        ("ALBUM", &spec.album),
        ("GENRE", &spec.genre),
        ("ISRC", &spec.isrc),
        ("REPLAYGAIN_TRACK_GAIN", &spec.replaygain_track_gain),
        ("REPLAYGAIN_TRACK_PEAK", &spec.replaygain_track_peak),
        ("REPLAYGAIN_ALBUM_GAIN", &spec.replaygain_album_gain),
        ("REPLAYGAIN_ALBUM_PEAK", &spec.replaygain_album_peak),
        ("LUFS", &spec.lufs),
        ("TRUE_PEAK", &spec.true_peak),
        ("LYRICS", &spec.plain_lyrics),
    ] {
        if let Some(raw) = value.as_deref().filter(|s| !s.trim().is_empty()) {
            let invalid = match key {
                "REPLAYGAIN_TRACK_GAIN" | "REPLAYGAIN_ALBUM_GAIN" | "LUFS" | "TRUE_PEAK" => {
                    parse_float_db(raw).is_none()
                }
                "REPLAYGAIN_TRACK_PEAK" | "REPLAYGAIN_ALBUM_PEAK" => {
                    parse_replaygain_peak(raw).is_none()
                }
                _ => false,
            };
            if invalid {
                return Err(MetadataError::InvalidFlac(format!(
                    "Invalid numeric value for {key}"
                )));
            }
        }
        set_comment(key, &[], value.as_deref().map(Cow::Borrowed));
    }
    for (key, aliases, value) in [
        ("TRACKNUMBER", [].as_slice(), spec.track_number),
        ("DISCNUMBER", &[], spec.disc_number),
        ("DATE", &["YEAR"], spec.year),
    ] {
        set_comment(
            key,
            aliases,
            value.map(|number| Cow::Owned(number.to_string())),
        );
    }
    blocks.push((
        4,
        Cow::Owned(build_vorbis_comment_payload(&merged_comments)?),
    ));
    if let Some(img) = replacement_cover {
        pictures.push(Cow::Owned(build_flac_picture_payload(
            img,
            spec.cover_art_mime.as_deref(),
        )?));
    }
    blocks.extend(pictures.into_iter().map(|pic| (6, pic)));

    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    let total_blocks = blocks.len();
    for (idx, (btype, payload)) in blocks.into_iter().enumerate() {
        write_flac_block(&mut out, btype, idx + 1 == total_blocks, &payload);
    }
    Ok((out, parsed.frames_offset))
}

/// Losslessly rewrite Vorbis Comments and `PICTURE` metadata blocks in native `.flac` bytes,
/// preserving `STREAMINFO`, `SEEKTABLE`, `CUESHEET`, and raw audio frames byte-for-byte.
pub fn write_flac_metadata_bytes<'a>(
    data: &'a [u8],
    spec: &'a FlacMetadataWriteSpec,
) -> Result<Vec<u8>, MetadataError> {
    let (mut out, frames_offset) = build_updated_flac_header_bytes(data, spec)?;
    out.extend_from_slice(&data[frames_offset..]);
    Ok(out)
}

pub(crate) fn write_file_atomic_with<F>(path: &Path, write_fn: F) -> std::io::Result<()>
where
    F: FnOnce(&mut std::io::BufWriter<fs::File>) -> std::io::Result<()>,
{
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.bin");
    let pid = std::process::id();

    let (tmp_path, tmp_file) = loop {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };

    let write_res = (|| {
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, tmp_file);
        write_fn(&mut writer)?;
        writer.flush()?;
        let file = writer.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

/// Losslessly update metadata blocks of a native `.flac` file on disk atomically using
/// streaming frame copy and return updated `RichAudioMetadata`.
pub fn write_flac_metadata_file(
    path: &Path,
    spec: &FlacMetadataWriteSpec,
) -> Result<RichAudioMetadata, MetadataError> {
    use std::io::{Seek as _, SeekFrom, Write as _};

    let mut file = fs::File::open(path)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    let mut magic = [0u8; 4];
    let n = read_exact_or_eof(&mut file, &mut magic)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?;
    if n < 4 || &magic != b"fLaC" {
        return Err(MetadataError::InvalidFlac(
            "Not a native FLAC stream (missing fLaC magic)".into(),
        ));
    }
    let header_cap = usize::try_from(MAX_AUDIO_FILE_BYTES).unwrap_or(usize::MAX);
    let Some(original_headers) = read_stream_flac_headers(&mut file, header_cap)
        .map_err(|e| MetadataError::Io(format!("failed to read {}: {e}", path.display())))?
    else {
        return Err(MetadataError::Io(format!(
            "failed to read {}: FLAC metadata headers exceed allowed limit",
            path.display()
        )));
    };
    let (new_header, frames_offset) = build_updated_flac_header_bytes(&original_headers, spec)?;

    let mut copied_frames = 0u64;
    write_file_atomic_with(path, |writer| {
        writer.write_all(&new_header)?;
        file.seek(SeekFrom::Start(frames_offset as u64))?;
        copied_frames = std::io::copy(&mut file, writer)?;
        Ok(())
    })
    .map_err(|e| {
        MetadataError::Io(format!(
            "failed to atomically write {}: {e}",
            path.display()
        ))
    })?;

    let final_size = (new_header.len() as u64).saturating_add(copied_frames);
    Ok(read_audio_metadata_bytes_with_size(
        &new_header,
        Some("flac"),
        final_size,
    ))
}

#[cfg(test)]
mod round_trip_tests {
    use super::*;
    use crate::flac_remux::{test_helpers, verify_flac_integrity_bytes};

    fn minimal_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]); // RGBA
        png.extend_from_slice(&0u32.to_be_bytes()); // dummy CRC for header-dim test
        png
    }

    #[test]
    fn flac_metadata_round_trip_preserves_audio_integrity_and_tags() {
        let pcm: Vec<i16> = (0..1024).map(|i| ((i * 37) % 10_000) as i16).collect();
        let flac_bytes = test_helpers::build_native_flac_from_i16(&pcm, 44_100, 256);

        let png = minimal_png_bytes(600, 600);
        let spec = FlacMetadataWriteSpec {
            title: Some("Midnight Signal".into()),
            artist: Some("ArchiveTune Ensemble".into()),
            album_artist: Some("ArchiveTune".into()),
            album: Some("Lossless Reference".into()),
            genre: Some("Electronic".into()),
            track_number: Some(3),
            disc_number: Some(1),
            year: Some(2026),
            isrc: Some("USAT12600001".into()),
            replaygain_track_gain: Some("-6.42 dB".into()),
            replaygain_track_peak: Some("0.912000".into()),
            replaygain_album_gain: Some("-6.10 dB".into()),
            replaygain_album_peak: Some("0.980000".into()),
            lufs: Some("-11.5 LUFS".into()),
            true_peak: Some("-0.8 dB".into()),
            synced_lyrics: Some("[00:01.00]First synced line\n[00:03.50]Second line".into()),
            plain_lyrics: Some("First synced line\nSecond line".into()),
            cover_art_bytes: Some(png),
            cover_art_mime: Some("image/png".into()),
            clear_cover_art: false,
            preserve_existing_comments: false,
        };

        let updated = write_flac_metadata_bytes(&flac_bytes, &spec).unwrap();
        let original_frames = parse_native_flac_headers(&flac_bytes)
            .unwrap()
            .frames_offset;
        let updated_frames = parse_native_flac_headers(&updated).unwrap().frames_offset;
        assert_eq!(&flac_bytes[original_frames..], &updated[updated_frames..]);
        let art = parse_audio_tags(&updated).unwrap();
        let start = art.artwork_offset.unwrap();
        assert_eq!(
            &updated[start..start + art.artwork_len.unwrap()],
            spec.cover_art_bytes.as_deref().unwrap()
        );
        let integrity = verify_flac_integrity_bytes(&updated);
        assert!(
            integrity.valid,
            "integrity error: {:?}",
            integrity.error_message
        );
        assert_eq!(integrity.decoded_total_samples, 1024);

        let rich = read_audio_metadata_bytes(&updated, Some("flac"));
        assert_eq!(rich.container, "Native FLAC");
        assert_eq!(rich.codec, "FLAC");
        assert_eq!(rich.sample_rate, 44_100);
        assert_eq!(rich.bit_depth, 16);
        assert_eq!(rich.title.as_deref(), Some("Midnight Signal"));
        assert_eq!(rich.artist.as_deref(), Some("ArchiveTune Ensemble"));
        assert_eq!(rich.album_artist.as_deref(), Some("ArchiveTune"));
        assert_eq!(rich.album.as_deref(), Some("Lossless Reference"));
        assert_eq!(rich.genre.as_deref(), Some("Electronic"));
        assert_eq!(rich.track_number, Some(3));
        assert_eq!(rich.disc_number, Some(1));
        assert_eq!(rich.year, Some(2026));
        assert_eq!(rich.isrc.as_deref(), Some("USAT12600001"));
        assert_eq!(rich.replaygain_track_gain.as_deref(), Some("-6.42 dB"));
        assert_eq!(rich.replaygain_track_peak.as_deref(), Some("0.912000"));
        assert_eq!(rich.replaygain_album_gain.as_deref(), Some("-6.10 dB"));
        assert_eq!(rich.replaygain_album_peak.as_deref(), Some("0.980000"));
        assert!((rich.integrated_lufs.unwrap() - (-11.5)).abs() < 0.01);
        assert!((rich.true_peak_db.unwrap() - (-0.8)).abs() < 0.01);
        assert!(rich.has_cover_art);
        assert_eq!(rich.cover_art_width, Some(600));
        assert_eq!(rich.cover_art_height, Some(600));
        assert_eq!(rich.cover_art_mime.as_deref(), Some("image/png"));
        assert!(rich.has_synced_lyrics);
        assert!(rich.has_plain_lyrics);
        assert_eq!(
            rich.synced_lyrics.as_deref(),
            Some("[00:01.00]First synced line\n[00:03.50]Second line")
        );
        assert_eq!(
            rich.plain_lyrics.as_deref(),
            Some("First synced line\nSecond line")
        );

        let empty_cover = FlacMetadataWriteSpec {
            cover_art_bytes: Some(Vec::new()),
            preserve_existing_comments: true,
            ..Default::default()
        };
        let retained = write_flac_metadata_bytes(&updated, &empty_cover).unwrap();
        let retained_tags = parse_audio_tags(&retained).unwrap();
        let start = retained_tags.artwork_offset.unwrap();
        let len = retained_tags.artwork_len.unwrap();
        assert_eq!(
            &retained[start..start + len],
            spec.cover_art_bytes.as_deref().unwrap()
        );

        let edit = FlacMetadataWriteSpec {
            title: Some("New title".into()),
            synced_lyrics: Some(String::new()),
            clear_cover_art: true,
            preserve_existing_comments: true,
            ..Default::default()
        };
        let edited = write_flac_metadata_bytes(&updated, &edit).unwrap();
        let frames_offset = parse_native_flac_headers(&edited).unwrap().frames_offset;
        assert_eq!(&edited[frames_offset..], &flac_bytes[original_frames..]);
        let rich = read_audio_metadata_bytes(&edited, Some("flac"));
        assert_eq!(rich.title.as_deref(), Some("New title"));
        assert_eq!(rich.artist.as_deref(), spec.artist.as_deref());
        assert_eq!(
            rich.replaygain_track_gain.as_deref(),
            spec.replaygain_track_gain.as_deref()
        );
        assert_eq!(
            rich.replaygain_album_peak.as_deref(),
            spec.replaygain_album_peak.as_deref()
        );
        assert_eq!(rich.plain_lyrics.as_deref(), spec.plain_lyrics.as_deref());
        assert!(!rich.has_synced_lyrics);
        assert!(!rich.has_cover_art);
    }

    #[test]
    fn malformed_comments_do_not_hide_unicode_tags_or_valid_r128_gain() {
        let original = test_helpers::build_native_flac_from_i16(&[123; 64], 44_100, 64);
        let tags: &[&[u8]] = &[
            b"TITLE=\xff",
            b"no delimiter",
            "title=夜の歌 🎶".as_bytes(),
            "SYNCEDLYRICS=[00:01.00]夜の歌".as_bytes(),
            "UNSYNCEDLYRICS=夜の歌".as_bytes(),
            b"REPLAYGAIN_TRACK_GAIN=NaN dB",
            b"REPLAYGAIN_TRACK_PEAK=inf",
            b"R128_TRACK_GAIN=NaN",
            b"R128_TRACK_GAIN=32768",
            b"R128_TRACK_GAIN=-256",
        ];
        let mut comments = Vec::new();
        comments.extend_from_slice(&0u32.to_le_bytes());
        comments.extend_from_slice(&(tags.len() as u32).to_le_bytes());
        for tag in tags {
            comments.extend_from_slice(&(tag.len() as u32).to_le_bytes());
            comments.extend_from_slice(tag);
        }
        let frames_offset = parse_native_flac_headers(&original).unwrap().frames_offset;
        let mut tagged = original[..frames_offset].to_vec();
        tagged[4] &= 0x7f;
        write_flac_block(&mut tagged, 4, true, &comments);
        tagged.extend_from_slice(&original[frames_offset..]);

        let rich = read_audio_metadata_bytes(&tagged, Some("flac"));
        assert_eq!(rich.title.as_deref(), Some("夜の歌 🎶"));
        assert_eq!(rich.synced_lyrics.as_deref(), Some("[00:01.00]夜の歌"));
        assert_eq!(rich.plain_lyrics.as_deref(), Some("夜の歌"));
        assert_eq!(rich.replaygain_track_gain.as_deref(), Some("-1.00 dB"));
        assert_eq!(rich.integrated_lufs, Some(-22.0));
        assert_eq!(rich.replaygain_track_peak, None);
        assert_eq!(rich.true_peak_db, None);
    }

    #[test]
    fn rejects_invalid_replaygain_writes_and_truncated_comment_lists() {
        let mut flac = test_helpers::build_native_flac_from_i16(&[123; 64], 44100, 64);
        for value in ["NaN", "-inf", "1e90", "-1"] {
            let spec = FlacMetadataWriteSpec {
                replaygain_album_peak: Some(value.into()),
                ..Default::default()
            };
            assert!(matches!(
                write_flac_metadata_bytes(&flac, &spec),
                Err(MetadataError::InvalidFlac(_))
            ));
        }
        flac[4] &= 0x7f;
        flac.truncate(42);
        let comments = b"\0\0\0\0\x02\0\0\0\x03\0\0\0A=B\xff\xff\xff\xff";
        write_flac_block(&mut flac, 4, true, comments);
        assert!(matches!(
            write_flac_metadata_bytes(&flac, &Default::default()),
            Err(MetadataError::InvalidFlac(_))
        ));
    }

    #[test]
    fn oversized_artwork_and_combined_comments_are_rejected() {
        let original = test_helpers::build_native_flac_from_i16(&[123; 64], 44_100, 64);
        let oversize_art = FlacMetadataWriteSpec {
            cover_art_bytes: Some(vec![0; MAX_FLAC_METADATA_BLOCK]),
            ..Default::default()
        };
        assert!(matches!(
            write_flac_metadata_bytes(&original, &oversize_art),
            Err(MetadataError::InvalidFlac(message)) if message.contains("cover art")
        ));
        let oversize_tags = FlacMetadataWriteSpec {
            plain_lyrics: Some("x".repeat(MAX_FLAC_METADATA_BLOCK / 2)),
            ..Default::default()
        };
        assert!(matches!(
            write_flac_metadata_bytes(&original, &oversize_tags),
            Err(MetadataError::InvalidFlac(message)) if message.contains("Vorbis comments")
        ));
        assert!(verify_flac_integrity_bytes(&original).valid);
    }

    #[test]
    fn malformed_picture_lengths_are_ignored_and_corrupt_streaminfo_is_rejected() {
        let mut original = test_helpers::build_native_flac_from_i16(&[123; 64], 44_100, 64);
        let spec = FlacMetadataWriteSpec {
            cover_art_bytes: Some(minimal_png_bytes(2, 3)),
            ..Default::default()
        };
        let mut tagged = write_flac_metadata_bytes(&original, &spec).unwrap();
        let art_offset = parse_audio_tags(&tagged).unwrap().artwork_offset.unwrap();
        tagged[art_offset - 4..art_offset].copy_from_slice(&u32::MAX.to_be_bytes());
        let rich = read_audio_metadata_bytes(&tagged, Some("flac"));
        assert!(!rich.has_cover_art);
        assert_eq!(rich.cover_art_width, None);

        original[8..10].fill(0);
        assert_eq!(parse_audio_tags(&original).unwrap().sample_rate, None);
        assert!(matches!(
            write_flac_metadata_bytes(&original, &spec),
            Err(MetadataError::InvalidFlac(_))
        ));
    }

    #[test]
    fn parses_jpeg_sof0_dimensions_from_image_bytes() {
        let jpg: [u8; 20] = [
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, // APP0
            0xFF, 0xC0, 0x00, 0x09, 0x08, // SOF0, len 9, prec 8
            0x04, 0xB0, // height = 1200
            0x04, 0xB0, // width = 1200
            0x03, // components
            0xFF, 0xD9, // EOI
        ];
        assert_eq!(
            parse_image_dimensions(&jpg),
            Some((1200, 1200, "image/jpeg"))
        );
    }

    #[test]
    fn parses_mpeg_layer1_layer2_and_mpeg2_layer3_bitrates_and_xing_duration() {
        // Helper to build a minimal MPEG frame with Xing frame count
        fn make_mpeg_xing(
            version_bits: u8,
            layer: u8,
            br_idx: u8,
            sr_idx: u8,
            frames: u32,
        ) -> Vec<u8> {
            let mut buf = vec![0u8; 128];
            buf[0] = 0xFF;
            buf[1] = 0xE0 | (version_bits << 3) | (layer << 1) | 0x01;
            buf[2] = (br_idx << 4) | (sr_idx << 2);
            buf[3] = 0x00; // stereo
            let side_info = if version_bits == 3 { 32 } else { 17 };
            let xing = 4 + side_info;
            buf[xing..xing + 4].copy_from_slice(b"Xing");
            buf[xing + 4..xing + 8].copy_from_slice(&1u32.to_be_bytes());
            buf[xing + 8..xing + 12].copy_from_slice(&frames.to_be_bytes());
            buf
        }

        // MPEG-1 Layer I, br_idx=4 -> 128 kbps, 44100 Hz, 384 samples/frame * 100 frames
        let l1_buf = make_mpeg_xing(3, 3, 4, 0, 100);
        let l1 = parse_mpeg_audio_only_with_size(&l1_buf, 0, l1_buf.len() as u64).unwrap();
        assert_eq!(l1.bitrate_kbps, Some(128));
        assert_eq!(l1.duration_ms, Some((100 * 384 * 1000) / 44_100));

        // MPEG-1 Layer II, br_idx=9 -> 160 kbps, 44100 Hz, 1152 samples/frame * 100 frames
        let l2_buf = make_mpeg_xing(3, 2, 9, 0, 100);
        let l2 = parse_mpeg_audio_only_with_size(&l2_buf, 0, l2_buf.len() as u64).unwrap();
        assert_eq!(l2.bitrate_kbps, Some(160));
        assert_eq!(l2.duration_ms, Some((100 * 1152 * 1000) / 44_100));

        // MPEG-2 Layer III, br_idx=8 -> 64 kbps, 22050 Hz, 576 samples/frame * 100 frames
        let m2l3_buf = make_mpeg_xing(2, 1, 8, 0, 100);
        let m2l3 = parse_mpeg_audio_only_with_size(&m2l3_buf, 0, m2l3_buf.len() as u64).unwrap();
        assert_eq!(m2l3.bitrate_kbps, Some(64));
        assert_eq!(m2l3.duration_ms, Some((100 * 576 * 1000) / 22_050));
    }

    #[test]
    fn read_file_bounded_enforces_limit_cleanly() {
        let unique = format!(
            "at_bounded_read_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        fs::write(&path, vec![0x42u8; 64]).unwrap();

        let ok = read_file_bounded(&path, 64).expect("file at exact limit succeeds");
        assert_eq!(ok.len(), 64);

        let err = read_file_bounded(&path, 63).expect_err("file over limit fails");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn extracts_cover_art_from_flac_id3_mp4_and_handles_missing_artwork() {
        let png: [u8; 24] = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, // PNG sig
            0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', // IHDR
            0x00, 0x00, 0x01, 0x90, // width = 400
            0x00, 0x00, 0x01, 0x2C, // height = 300
        ];

        // 1. FLAC without cover art -> None
        let bare_flac = test_helpers::build_native_flac_from_i16(&vec![0i16; 1024], 44_100, 512);
        assert!(extract_artwork_bytes(&bare_flac).is_none());
        assert!(extract_cover_art(&bare_flac).is_none());

        // 2. FLAC with embedded PNG PICTURE
        let spec = FlacMetadataWriteSpec {
            title: Some("Cover Test".into()),
            cover_art_bytes: Some(png.to_vec()),
            cover_art_mime: Some("image/png".into()),
            ..Default::default()
        };
        let flac_with_art = write_flac_metadata_bytes(&bare_flac, &spec).unwrap();
        let (slice, mime) = extract_artwork_bytes(&flac_with_art).expect("flac artwork slice");
        assert_eq!(slice, &png);
        assert_eq!(mime, "image/png");
        let cover = extract_cover_art(&flac_with_art).expect("flac cover art");
        assert_eq!(cover.bytes, png);
        assert_eq!(cover.mime, "image/png");
        assert_eq!(cover.width, Some(400));
        assert_eq!(cover.height, Some(300));

        // 3. Disk helper read_artwork_file
        let unique = format!(
            "at_cover_file_{}_{}.flac",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        fs::write(&path, &flac_with_art).unwrap();
        assert_eq!(read_artwork_file(&path).unwrap(), Some(cover.clone()));
        let _ = fs::remove_file(&path);

        // 4. ID3v2.3 MP3 with APIC frame
        let mut apic_body = Vec::new();
        apic_body.push(0x00); // ISO-8859-1
        apic_body.extend_from_slice(b"image/png\0");
        apic_body.push(0x03); // front cover
        apic_body.push(0x00); // empty description
        apic_body.extend_from_slice(&png);

        let mut frame = Vec::new();
        frame.extend_from_slice(b"APIC");
        frame.extend_from_slice(&(apic_body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0x00, 0x00]); // flags
        frame.extend_from_slice(&apic_body);

        let tag_size = frame.len() as u32;
        let syncsafe = [
            ((tag_size >> 21) & 0x7F) as u8,
            ((tag_size >> 14) & 0x7F) as u8,
            ((tag_size >> 7) & 0x7F) as u8,
            (tag_size & 0x7F) as u8,
        ];
        let mut mp3 = Vec::new();
        mp3.extend_from_slice(b"ID3");
        mp3.extend_from_slice(&[3, 0, 0]);
        mp3.extend_from_slice(&syncsafe);
        mp3.extend_from_slice(&frame);
        let id3_cover = extract_cover_art(&mp3).expect("id3 cover art");
        assert_eq!(id3_cover.bytes, png);
        assert_eq!(id3_cover.mime, "image/png");
        assert_eq!(id3_cover.width, Some(400));
        assert_eq!(id3_cover.height, Some(300));

        // 5. MP4 with covr atom
        fn box_bytes(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(8 + payload.len());
            out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            out
        }
        let mut data_payload = Vec::new();
        data_payload.extend_from_slice(&14u32.to_be_bytes()); // PNG type indicator
        data_payload.extend_from_slice(&0u32.to_be_bytes()); // locale
        data_payload.extend_from_slice(&png);
        let data_box = box_bytes(b"data", &data_payload);
        let covr_box = box_bytes(b"covr", &data_box);
        let ilst_box = box_bytes(b"ilst", &covr_box);
        let mut meta_payload = vec![0u8; 4]; // FullBox version/flags
        meta_payload.extend_from_slice(&ilst_box);
        let meta_box = box_bytes(b"meta", &meta_payload);
        let udta_box = box_bytes(b"udta", &meta_box);
        let moov_box = box_bytes(b"moov", &udta_box);
        let ftyp_box = box_bytes(b"ftyp", b"M4A \0\0\0\0isom");
        let mut mp4 = ftyp_box;
        mp4.extend_from_slice(&moov_box);

        let mp4_cover = extract_cover_art(&mp4).expect("mp4 cover art");
        assert_eq!(mp4_cover.bytes, png);
        assert_eq!(mp4_cover.mime, "image/png");
        assert_eq!(mp4_cover.width, Some(400));
        assert_eq!(mp4_cover.height, Some(300));
    }

    #[test]
    fn streaming_file_metadata_artwork_and_flac_write_match_in_memory_parity() {
        let base_dir = std::env::temp_dir().join(format!(
            "at_core_stream_tags_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base_dir).unwrap();

        let png = minimal_png_bytes(512, 512);

        // 1. Native FLAC with artwork, tags, lyrics, and streaming rewrite
        let pcm: Vec<i16> = (0..2048).map(|i| ((i * 53) % 12_000) as i16).collect();
        let raw_flac = test_helpers::build_native_flac_from_i16(&pcm, 48_000, 256);
        let flac_spec = FlacMetadataWriteSpec {
            title: Some("Streamed FLAC".into()),
            artist: Some("ArchiveTune".into()),
            album: Some("Seek Suite".into()),
            genre: Some("Ambient".into()),
            track_number: Some(4),
            year: Some(2026),
            isrc: Some("USAT12600099".into()),
            synced_lyrics: Some("[00:01.00]Hello stream".into()),
            cover_art_bytes: Some(png.clone()),
            cover_art_mime: Some("image/png".into()),
            ..FlacMetadataWriteSpec::default()
        };
        let flac_path = base_dir.join("track.flac");
        fs::write(&flac_path, &raw_flac).unwrap();
        let written_meta = write_flac_metadata_file(&flac_path, &flac_spec).unwrap();
        let on_disk_flac = fs::read(&flac_path).unwrap();
        assert_eq!(
            written_meta,
            read_audio_metadata_bytes(&on_disk_flac, Some("flac"))
        );
        assert_eq!(
            read_audio_metadata_file(&flac_path).unwrap(),
            read_audio_metadata_bytes(&on_disk_flac, Some("flac"))
        );
        assert_eq!(
            read_artwork_file(&flac_path).unwrap(),
            extract_cover_art(&on_disk_flac)
        );
        let integrity = verify_flac_integrity_bytes(&on_disk_flac);
        assert!(integrity.valid, "{:?}", integrity.error_message);
        assert_eq!(integrity.decoded_total_samples, 2048);

        // 2. WAV with large PCM data chunk + trailing LIST/INFO chunk after data
        let mut wav = Vec::new();
        let data_len = 256 * 1024usize;
        let info_title = b"INAM\x0e\x00\x00\x00Trailing Title";
        let list_payload_len = 4 + info_title.len();
        let riff_size = (4 + 8 + 16 + 8 + data_len + 8 + list_payload_len) as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_size.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_len as u32).to_le_bytes());
        wav.resize(wav.len() + data_len, 0x11);
        wav.extend_from_slice(b"LIST");
        wav.extend_from_slice(&(list_payload_len as u32).to_le_bytes());
        wav.extend_from_slice(b"INFO");
        wav.extend_from_slice(info_title);
        let wav_path = base_dir.join("trailing.wav");
        fs::write(&wav_path, &wav).unwrap();
        assert_eq!(
            read_audio_metadata_file(&wav_path).unwrap(),
            read_audio_metadata_bytes(&wav, Some("wav"))
        );
        assert_eq!(read_artwork_file(&wav_path).unwrap(), None);

        // 3. MP3 with ID3v2.3 APIC + CBR frames > 128 KiB (verifies exact CBR duration & size)
        let mut apic_body = vec![0x00];
        apic_body.extend_from_slice(b"image/png\0");
        apic_body.push(0x03);
        apic_body.push(0x00);
        apic_body.extend_from_slice(&png);
        let mut apic_frame = Vec::new();
        apic_frame.extend_from_slice(b"APIC");
        apic_frame.extend_from_slice(&(apic_body.len() as u32).to_be_bytes());
        apic_frame.extend_from_slice(&[0, 0]);
        apic_frame.extend_from_slice(&apic_body);
        let tag_sz = apic_frame.len() as u32;
        let syncsafe = [
            ((tag_sz >> 21) & 0x7F) as u8,
            ((tag_sz >> 14) & 0x7F) as u8,
            ((tag_sz >> 7) & 0x7F) as u8,
            (tag_sz & 0x7F) as u8,
        ];
        let mut mp3 = Vec::new();
        mp3.extend_from_slice(b"ID3");
        mp3.extend_from_slice(&[3, 0, 0]);
        mp3.extend_from_slice(&syncsafe);
        mp3.extend_from_slice(&apic_frame);
        // MPEG-1 Layer III 128 kbps 44.1 kHz stereo sync header + 200 KiB payload
        mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        mp3.resize(mp3.len() + 200 * 1024, 0xAA);
        let mp3_path = base_dir.join("cbr.mp3");
        fs::write(&mp3_path, &mp3).unwrap();
        assert_eq!(
            read_audio_metadata_file(&mp3_path).unwrap(),
            read_audio_metadata_bytes(&mp3, Some("mp3"))
        );
        assert_eq!(
            read_artwork_file(&mp3_path).unwrap(),
            extract_cover_art(&mp3)
        );

        // 4. Ogg Opus > 128 KiB (exercises prefix + 64 KiB tail seek path)
        fn ogg_page(granule: u64, body: &[u8]) -> Vec<u8> {
            let mut p = Vec::new();
            p.extend_from_slice(b"OggS");
            p.push(0); // version
            p.push(0); // header type
            p.extend_from_slice(&granule.to_le_bytes());
            p.extend_from_slice(&1u32.to_le_bytes()); // serial
            p.extend_from_slice(&0u32.to_le_bytes()); // seq
            p.extend_from_slice(&0u32.to_le_bytes()); // crc
            let mut rem = body.len();
            let mut segs = Vec::new();
            while rem >= 255 {
                segs.push(255u8);
                rem -= 255;
            }
            segs.push(rem as u8);
            p.push(segs.len() as u8);
            p.extend_from_slice(&segs);
            p.extend_from_slice(body);
            p
        }
        let mut opus_head = b"OpusHead".to_vec();
        opus_head.push(1); // version
        opus_head.push(2); // channels
        opus_head.extend_from_slice(&312u16.to_le_bytes()); // pre_skip
        opus_head.extend_from_slice(&48_000u32.to_le_bytes());
        opus_head.extend_from_slice(&0u16.to_le_bytes());
        opus_head.push(0);
        let mut opus_tags = b"OpusTags".to_vec();
        opus_tags.extend_from_slice(&4u32.to_le_bytes());
        opus_tags.extend_from_slice(b"test");
        opus_tags.extend_from_slice(&1u32.to_le_bytes());
        let comment = b"TITLE=Tail Granule Opus";
        opus_tags.extend_from_slice(&(comment.len() as u32).to_le_bytes());
        opus_tags.extend_from_slice(comment);
        let mut ogg = Vec::new();
        ogg.extend_from_slice(&ogg_page(0, &opus_head));
        ogg.extend_from_slice(&ogg_page(0, &opus_tags));
        // Middle audio pages pushing file well past 64 KiB
        let filler = vec![0x55u8; 4096];
        for i in 1..=32u64 {
            ogg.extend_from_slice(&ogg_page(i * 960, &filler));
        }
        ogg.extend_from_slice(&ogg_page(48_000 * 120 + 312, &[0x22; 64]));
        let ogg_path = base_dir.join("stream.opus");
        fs::write(&ogg_path, &ogg).unwrap();
        let ogg_meta = read_audio_metadata_file(&ogg_path).unwrap();
        assert_eq!(ogg_meta, read_audio_metadata_bytes(&ogg, Some("opus")));
        assert_eq!(ogg_meta.duration_ms, 120_000);
        assert_eq!(ogg_meta.title.as_deref(), Some("Tail Granule Opus"));

        // 5. MP4/M4A with large mdat BEFORE trailing moov containing covr + metadata
        fn mp4_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(8 + payload.len());
            out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            out
        }
        let mut covr_data = Vec::new();
        covr_data.extend_from_slice(&14u32.to_be_bytes());
        covr_data.extend_from_slice(&0u32.to_be_bytes());
        covr_data.extend_from_slice(&png);
        let covr = mp4_box(b"covr", &mp4_box(b"data", &covr_data));
        let ilst = mp4_box(b"ilst", &covr);
        let mut meta_payload = vec![0u8; 4];
        meta_payload.extend_from_slice(&ilst);
        let udta = mp4_box(b"udta", &mp4_box(b"meta", &meta_payload));
        let moov = mp4_box(b"moov", &udta);
        let ftyp = mp4_box(b"ftyp", b"M4A \0\0\0\0isom");
        let mdat = mp4_box(b"mdat", &vec![0x77u8; 192 * 1024]);
        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&ftyp);
        mp4.extend_from_slice(&mdat);
        mp4.extend_from_slice(&moov);
        let mp4_path = base_dir.join("trailing_moov.m4a");
        fs::write(&mp4_path, &mp4).unwrap();
        assert_eq!(
            read_audio_metadata_file(&mp4_path).unwrap(),
            read_audio_metadata_bytes(&mp4, Some("m4a"))
        );
        assert_eq!(
            read_artwork_file(&mp4_path).unwrap(),
            extract_cover_art(&mp4)
        );

        let _ = fs::remove_dir_all(&base_dir);
    }
}
