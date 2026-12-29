use anyhow::{Context, Result, bail};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Default)]
pub struct DsdMetadata {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub duration_ms: u64,
    pub bitrate_kbps: u32,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artist_sort: Option<String>,
    pub album_artist: Option<String>,
    pub album_artist_sort: Option<String>,
    pub album: Option<String>,
    pub album_sort: Option<String>,
    pub composer: Option<String>,
    pub conductor: Option<String>,
    pub work: Option<String>,
    pub genre: Option<String>,
    pub style: Option<String>,
    pub year: Option<i32>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub disc_total: Option<u32>,
    pub compilation: bool,
    pub artwork: Option<(Vec<u8>, String)>,
}

/// Fast zero-overhead DSF parser (Sony DSD Stream File specification).
/// Reads only the 80-byte DSD+fmt header and jumps directly to the trailing ID3v2 chunk if present.
pub fn parse_dsf(path: &Path) -> Result<DsdMetadata> {
    let mut f = File::open(path).with_context(|| format!("open DSF {}", path.display()))?;
    let file_len = f.metadata()?.len();

    let mut hdr = [0u8; 80];
    f.read_exact(&mut hdr)?;
    if &hdr[0..4] != b"DSD " {
        bail!("invalid DSF magic");
    }
    let metadata_offset = u64::from_le_bytes(hdr[20..28].try_into()?);

    if &hdr[28..32] != b"fmt " {
        bail!("missing DSF fmt chunk");
    }
    let channels = u32::from_le_bytes(hdr[52..56].try_into()?) as u16;
    let sample_rate = u32::from_le_bytes(hdr[56..60].try_into()?);
    let bits_per_sample = u32::from_le_bytes(hdr[60..64].try_into()?) as u16;
    let sample_count = u64::from_le_bytes(hdr[64..72].try_into()?);

    let duration_ms = if sample_rate > 0 {
        (sample_count as u128 * 1000 / sample_rate as u128) as u64
    } else {
        0
    };
    let bitrate_kbps =
        (sample_rate as u64 * channels as u64 * bits_per_sample.max(1) as u64 / 1000) as u32;

    let mut meta = DsdMetadata {
        sample_rate,
        channels,
        bits_per_sample: bits_per_sample.max(1),
        duration_ms,
        bitrate_kbps,
        ..Default::default()
    };

    if metadata_offset > 80 && metadata_offset < file_len {
        let id3_len = (file_len - metadata_offset).min(16 * 1024 * 1024) as usize;
        if id3_len >= 10 {
            f.seek(SeekFrom::Start(metadata_offset))?;
            let mut buf = vec![0u8; id3_len];
            if f.read_exact(&mut buf).is_ok() {
                apply_id3v2_bytes(&buf, &mut meta);
            }
        }
    }

    Ok(meta)
}

/// Fast DSDIFF (.dff) parser supporting FRM8/DSD container chunks (FS, CHNL, DSD, DIIN, ID3).
pub fn parse_dff(path: &Path) -> Result<DsdMetadata> {
    let mut f = File::open(path).with_context(|| format!("open DFF {}", path.display()))?;
    let file_len = f.metadata()?.len();

    let mut top = [0u8; 16];
    f.read_exact(&mut top)?;
    if &top[0..4] != b"FRM8" || &top[12..16] != b"DSD " {
        bail!("invalid DFF magic");
    }

    let mut meta = DsdMetadata {
        bits_per_sample: 1,
        ..Default::default()
    };
    let mut dsd_data_bytes: u64 = 0;

    let mut pos: u64 = 16;
    while pos + 12 <= file_len {
        f.seek(SeekFrom::Start(pos))?;
        let mut ch = [0u8; 12];
        if f.read_exact(&mut ch).is_err() {
            break;
        }
        let id = &ch[0..4];
        let chunk_size = u64::from_be_bytes(ch[4..12].try_into()?);
        let data_start = pos + 12;
        let next_pos = data_start
            .saturating_add(chunk_size)
            .saturating_add(chunk_size & 1);

        match id {
            b"PROP" if chunk_size >= 4 => {
                let mut ptype = [0u8; 4];
                if f.read_exact(&mut ptype).is_ok() && &ptype == b"SND " {
                    let mut p = data_start + 4;
                    let end = data_start.saturating_add(chunk_size).min(file_len);
                    while p + 12 <= end {
                        f.seek(SeekFrom::Start(p))?;
                        let mut sub = [0u8; 12];
                        if f.read_exact(&mut sub).is_err() {
                            break;
                        }
                        let sid = &sub[0..4];
                        let ssz = u64::from_be_bytes(sub[4..12].try_into()?);
                        if sid == b"FS  " && ssz >= 4 {
                            let mut b4 = [0u8; 4];
                            if f.read_exact(&mut b4).is_ok() {
                                meta.sample_rate = u32::from_be_bytes(b4);
                            }
                        } else if sid == b"CHNL" && ssz >= 2 {
                            let mut b2 = [0u8; 2];
                            if f.read_exact(&mut b2).is_ok() {
                                meta.channels = u16::from_be_bytes(b2);
                            }
                        }
                        p = (p + 12).saturating_add(ssz).saturating_add(ssz & 1);
                    }
                }
            }
            b"DSD " => {
                dsd_data_bytes = chunk_size;
            }
            b"DIIN" => {
                let mut p = data_start;
                let end = data_start.saturating_add(chunk_size).min(file_len);
                while p + 12 <= end {
                    f.seek(SeekFrom::Start(p))?;
                    let mut sub = [0u8; 12];
                    if f.read_exact(&mut sub).is_err() {
                        break;
                    }
                    let sid = &sub[0..4];
                    let ssz = u64::from_be_bytes(sub[4..12].try_into()?);
                    if (sid == b"DIAR" || sid == b"DITI") && ssz >= 4 && ssz <= 4096 {
                        let mut len_b = [0u8; 4];
                        if f.read_exact(&mut len_b).is_ok() {
                            let slen = (u32::from_be_bytes(len_b) as usize).min((ssz - 4) as usize);
                            let mut text = vec![0u8; slen];
                            if f.read_exact(&mut text).is_ok() {
                                let val = String::from_utf8_lossy(&text).trim().to_string();
                                if !val.is_empty() {
                                    if sid == b"DIAR" {
                                        meta.artist = Some(val);
                                    } else {
                                        meta.title = Some(val);
                                    }
                                }
                            }
                        }
                    }
                    p = (p + 12).saturating_add(ssz).saturating_add(ssz & 1);
                }
            }
            b"ID3 " if chunk_size >= 10 && chunk_size <= 16 * 1024 * 1024 => {
                let mut buf = vec![0u8; chunk_size as usize];
                if f.read_exact(&mut buf).is_ok() {
                    apply_id3v2_bytes(&buf, &mut meta);
                }
            }
            _ => {}
        }

        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    if meta.sample_rate > 0 && meta.channels > 0 && dsd_data_bytes > 0 {
        let total_bits = dsd_data_bytes as u128 * 8;
        let samples_per_ch = total_bits / meta.channels as u128;
        meta.duration_ms = (samples_per_ch * 1000 / meta.sample_rate as u128) as u64;
        meta.bitrate_kbps = (meta.sample_rate as u64 * meta.channels as u64 / 1000) as u32;
    }

    Ok(meta)
}

/// Fast pure-Rust ID3v2.3 / ID3v2.4 parser for DSF/DFF embedded metadata and APIC artwork.
fn apply_id3v2_bytes(buf: &[u8], meta: &mut DsdMetadata) {
    if buf.len() < 10 || &buf[0..3] != b"ID3" {
        return;
    }
    let major = buf[3];
    if major != 3 && major != 4 {
        return;
    }
    let tag_size = read_syncsafe(&buf[6..10]) as usize;
    let end = (10 + tag_size).min(buf.len());
    let mut pos = 10;

    // Skip extended header if present (bit 6 of flags)
    if (buf[5] & 0x40) != 0 && pos + 4 <= end {
        let ext_sz = if major == 4 {
            read_syncsafe(&buf[pos..pos + 4]) as usize
        } else {
            u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap_or([0; 4])) as usize + 4
        };
        pos = pos.saturating_add(ext_sz);
    }

    while pos + 10 <= end {
        let fid = &buf[pos..pos + 4];
        if fid[0] == 0 {
            break;
        }
        let fsize = if major == 4 {
            read_syncsafe(&buf[pos + 4..pos + 8]) as usize
        } else {
            u32::from_be_bytes(buf[pos + 4..pos + 8].try_into().unwrap_or([0; 4])) as usize
        };
        let data_start = pos + 10;
        let data_end = data_start.saturating_add(fsize);
        if fsize == 0 || data_end > end {
            break;
        }
        let payload = &buf[data_start..data_end];
        if fid == b"APIC" {
            if let Some(art) = parse_apic(payload) {
                meta.artwork = Some(art);
            }
        } else if fid[0] == b'T' {
            if let Some(text) = decode_id3_text(payload) {
                match fid {
                    b"TIT2" => meta.title = Some(text),
                    b"TPE1" => meta.artist = Some(text),
                    b"TPE2" => meta.album_artist = Some(text),
                    b"TALB" => meta.album = Some(text),
                    b"TCON" => meta.genre = Some(text),
                    b"TCOM" => meta.composer = Some(text),
                    b"TPE3" => meta.conductor = Some(text),
                    b"TIT1" => meta.work = Some(text),
                    b"TSOP" => meta.artist_sort = Some(text),
                    b"TSO2" => meta.album_artist_sort = Some(text),
                    b"TSOA" => meta.album_sort = Some(text),
                    b"TYER" | b"TDRC" => {
                        if let Some(yr) = text.get(0..4).and_then(|s| s.parse::<i32>().ok()) {
                            meta.year = Some(yr);
                        }
                    }
                    b"TRCK" => {
                        let first = text.split('/').next().unwrap_or("");
                        if let Ok(n) = first.trim().parse::<u32>() {
                            meta.track_number = Some(n);
                        }
                    }
                    b"TPOS" => {
                        let mut parts = text.split('/');
                        if let Some(d) = parts.next().and_then(|s| s.trim().parse::<u32>().ok()) {
                            meta.disc_number = Some(d);
                        }
                        if let Some(dt) = parts.next().and_then(|s| s.trim().parse::<u32>().ok()) {
                            meta.disc_total = Some(dt);
                        }
                    }
                    b"TCMP" => meta.compilation = text == "1",
                    _ => {}
                }
            }
        }
        pos = data_end;
    }
}

fn read_syncsafe(b: &[u8]) -> u32 {
    ((b[0] as u32 & 0x7f) << 21)
        | ((b[1] as u32 & 0x7f) << 14)
        | ((b[2] as u32 & 0x7f) << 7)
        | (b[3] as u32 & 0x7f)
}

fn decode_id3_text(payload: &[u8]) -> Option<String> {
    if payload.len() < 2 {
        return None;
    }
    let enc = payload[0];
    let body = &payload[1..];
    let s = match enc {
        0 => body.iter().map(|&b| b as char).collect::<String>(),
        1 => decode_utf16(body, true),
        2 => decode_utf16(body, false),
        3 => String::from_utf8_lossy(body).to_string(),
        _ => return None,
    };
    let clean = s.trim_matches('\0').trim().to_string();
    if clean.is_empty() { None } else { Some(clean) }
}

fn decode_utf16(bytes: &[u8], with_bom: bool) -> String {
    let (be, slice) = if with_bom && bytes.len() >= 2 {
        if bytes[0] == 0xFE && bytes[1] == 0xFF {
            (true, &bytes[2..])
        } else if bytes[0] == 0xFF && bytes[1] == 0xFE {
            (false, &bytes[2..])
        } else {
            (false, bytes)
        }
    } else {
        (!with_bom, bytes)
    };
    let units: Vec<u16> = slice
        .chunks_exact(2)
        .map(|c| {
            if be {
                u16::from_be_bytes([c[0], c[1]])
            } else {
                u16::from_le_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn parse_apic(payload: &[u8]) -> Option<(Vec<u8>, String)> {
    if payload.len() < 6 {
        return None;
    }
    let enc = payload[0];
    let rest = &payload[1..];
    let mime_end = rest.iter().position(|&b| b == 0)?;
    let mime = String::from_utf8_lossy(&rest[..mime_end]).to_string();
    let after_type = rest.get(mime_end + 2..)?; // skip NUL + picture type byte
    let img_bytes = if enc == 1 || enc == 2 {
        // UTF-16 NUL-terminated description (0x00 0x00 on 2-byte boundary)
        let mut i = 0;
        while i + 1 < after_type.len() {
            if after_type[i] == 0 && after_type[i + 1] == 0 {
                return Some((after_type[i + 2..].to_vec(), if mime.is_empty() { "image/jpeg".to_string() } else { mime }));
            }
            i += 2;
        }
        return None;
    } else {
        let desc_end = after_type.iter().position(|&b| b == 0)?;
        &after_type[desc_end + 1..]
    };
    if img_bytes.is_empty() {
        return None;
    }
    Some((
        img_bytes.to_vec(),
        if mime.is_empty() { "image/jpeg".to_string() } else { mime },
    ))
}
