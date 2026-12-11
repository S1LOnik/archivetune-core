fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn encode_utf8_be_num(val: u64) -> Vec<u8> {
    if val < 0x80 {
        vec![val as u8]
    } else if val < 0x800 {
        vec![0xC0 | ((val >> 6) as u8), 0x80 | ((val & 0x3F) as u8)]
    } else {
        vec![
            0xE0 | ((val >> 12) as u8),
            0x80 | (((val >> 6) & 0x3F) as u8),
            0x80 | ((val & 0x3F) as u8),
        ]
    }
}

pub fn build_verbatim_mono_4096_frame(frame_index: u64, samples: &[i16]) -> Vec<u8> {
    assert_eq!(samples.len(), 4096);
    let mut frame = Vec::with_capacity(16 + samples.len() * 2);
    // Sync code 0xFFF8 (fixed blocksize)
    frame.push(0xFF);
    frame.push(0xF8);
    // blocksize code 0b1100 (4096 samples) + sample rate 0b1001 (44100 Hz)
    frame.push(0xC9);
    // channel assignment 0b0000 (1ch mono) + sample size 0b100 (16-bit) + reserved 0
    frame.push(0x08);
    frame.extend_from_slice(&encode_utf8_be_num(frame_index));
    frame.push(flac_crc8(&frame));
    // Subframe header: 0 (pad) + 000001 (VERBATIM) + 0 (no wasted bits) = 0x02
    frame.push(0x02);
    for &s in samples {
        frame.extend_from_slice(&s.to_be_bytes());
    }
    let crc16 = flac_crc16(&frame);
    frame.extend_from_slice(&crc16.to_be_bytes());
    frame
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn mp4_full_box(fourcc: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(4 + payload.len());
    full.push(version);
    full.push(((flags >> 16) & 0xFF) as u8);
    full.push(((flags >> 8) & 0xFF) as u8);
    full.push((flags & 0xFF) as u8);
    full.extend_from_slice(payload);
    mp4_box(fourcc, &full)
}

pub fn build_synthetic_fmp4_flac(frames: &[Vec<u8>], total_samples: u64) -> Vec<u8> {
    let mut streaminfo = [0u8; 34];
    streaminfo[0..2].copy_from_slice(&4096u16.to_be_bytes());
    streaminfo[2..4].copy_from_slice(&4096u16.to_be_bytes());
    let sr = 44_100u32;
    let packed: u64 = ((sr as u64) << 44) | ((15u64) << 36) | (total_samples & 0xF_FFFF_FFFF);
    streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());

    let mut dfla_payload = vec![0u8; 4];
    dfla_payload.push(0x80);
    dfla_payload.extend_from_slice(&34u32.to_be_bytes()[1..4]);
    dfla_payload.extend_from_slice(&streaminfo);
    let dfla = mp4_box(b"dfla", &dfla_payload);

    let mut flac_entry = Vec::new();
    flac_entry.extend_from_slice(&[0u8; 6]);
    flac_entry.extend_from_slice(&1u16.to_be_bytes());
    flac_entry.extend_from_slice(&[0u8; 8]);
    flac_entry.extend_from_slice(&1u16.to_be_bytes());
    flac_entry.extend_from_slice(&16u16.to_be_bytes());
    flac_entry.extend_from_slice(&[0u8; 4]);
    flac_entry.extend_from_slice(&(sr << 16).to_be_bytes());
    flac_entry.extend_from_slice(&dfla);
    let flac_box = mp4_box(b"fLaC", &flac_entry);

    let mut stsd_payload = Vec::new();
    stsd_payload.extend_from_slice(&1u32.to_be_bytes());
    stsd_payload.extend_from_slice(&flac_box);
    let stsd = mp4_full_box(b"stsd", 0, 0, &stsd_payload);
    let stbl = mp4_box(b"stbl", &stsd);
    let minf = mp4_box(b"minf", &stbl);
    let mdhd = mp4_full_box(b"mdhd", 0, 0, &[0u8; 12]);
    let mut mdia_payload = Vec::new();
    mdia_payload.extend_from_slice(&mdhd);
    mdia_payload.extend_from_slice(&minf);
    let mdia = mp4_box(b"mdia", &mdia_payload);
    let mut tkhd_body = [0u8; 72];
    tkhd_body[8..12].copy_from_slice(&1u32.to_be_bytes());
    let tkhd = mp4_full_box(b"tkhd", 0, 0x03, &tkhd_body);
    let mut trak_payload = Vec::new();
    trak_payload.extend_from_slice(&tkhd);
    trak_payload.extend_from_slice(&mdia);
    let trak = mp4_box(b"trak", &trak_payload);
    let moov = mp4_box(b"moov", &trak);

    let tfhd = mp4_full_box(b"tfhd", 0, 0x02_0000, &1u32.to_be_bytes());
    let mut trun_payload = Vec::new();
    trun_payload.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    for f in frames {
        trun_payload.extend_from_slice(&(f.len() as u32).to_be_bytes());
    }
    let trun = mp4_full_box(b"trun", 0, 0x0200, &trun_payload);
    let mut traf_payload = Vec::new();
    traf_payload.extend_from_slice(&tfhd);
    traf_payload.extend_from_slice(&trun);
    let traf = mp4_box(b"traf", &traf_payload);
    let moof = mp4_box(b"moof", &traf);

    let mut mdat_payload = Vec::new();
    for f in frames {
        mdat_payload.extend_from_slice(f);
    }
    let mdat = mp4_box(b"mdat", &mdat_payload);

    let mut ftyp_payload = Vec::new();
    ftyp_payload.extend_from_slice(b"dash");
    ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
    ftyp_payload.extend_from_slice(b"iso6mp41");
    let ftyp = mp4_box(b"ftyp", &ftyp_payload);

    let mut out = Vec::new();
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    out.extend_from_slice(&moof);
    out.extend_from_slice(&mdat);
    out
}
