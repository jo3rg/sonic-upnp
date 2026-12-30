use crate::config::{AppConfig, ReplayGainMode, StreamMode};
use crate::model::{AudioFormat, Track};
use crate::rules::ControlPointPolicy;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveStream {
    Direct,
    Wav,
    Lpcm,
    Mp3,
    Flac,
    Dop,
}

impl EffectiveStream {
    pub fn ext(self, original: AudioFormat) -> &'static str {
        match self {
            Self::Direct => original.ext(),
            Self::Wav | Self::Dop => "wav",
            Self::Lpcm => "l16",
            Self::Mp3 => "mp3",
            Self::Flac => "flac",
        }
    }

    pub fn mime_type(self, original: AudioFormat, sample_rate: u32, channels: u16) -> String {
        match self {
            Self::Direct => original.mime_type().to_string(),
            Self::Wav | Self::Dop => "audio/wav".to_string(),
            Self::Lpcm => format!(
                "audio/L16;rate={};channels={}",
                sample_rate.max(44100),
                channels.max(2)
            ),
            Self::Mp3 => "audio/mpeg".to_string(),
            Self::Flac => "audio/flac".to_string(),
        }
    }

    pub fn protocol_info(self, original: AudioFormat, sample_rate: u32, channels: u16) -> String {
        match self {
            Self::Direct => original.dlna_protocol_info().to_string(),
            Self::Wav | Self::Dop => {
                "http-get:*:audio/wav:DLNA.ORG_PN=WAV;DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000".to_string()
            }
            Self::Lpcm => format!(
                "http-get:*:audio/L16;rate={};channels={}:DLNA.ORG_PN=LPCM;DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000",
                sample_rate.max(44100),
                channels.max(2)
            ),
            Self::Mp3 => {
                "http-get:*:audio/mpeg:DLNA.ORG_PN=MP3;DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000".to_string()
            }
            Self::Flac => {
                "http-get:*:audio/flac:DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000".to_string()
            }
        }
    }

    pub fn query_tag(self) -> Option<&'static str> {
        match self {
            Self::Direct => None,
            Self::Wav => Some("wav"),
            Self::Lpcm => Some("lpcm"),
            Self::Mp3 => Some("mp3"),
            Self::Flac => Some("flac"),
            Self::Dop => Some("dop"),
        }
    }

    pub fn from_query(q: Option<&str>) -> Option<Self> {
        match q?.to_ascii_lowercase().as_str() {
            "wav" => Some(Self::Wav),
            "lpcm" | "l16" => Some(Self::Lpcm),
            "mp3" => Some(Self::Mp3),
            "flac" => Some(Self::Flac),
            "dop" => Some(Self::Dop),
            "direct" | "asis" => Some(Self::Direct),
            _ => None,
        }
    }
}

pub fn resolve_stream_mode(
    track: &Track,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
    explicit_override: Option<EffectiveStream>,
) -> EffectiveStream {
    if let Some(ov) = explicit_override {
        return ov;
    }
    if !cp.no_force {
        if cp.force_wave {
            return EffectiveStream::Wav;
        }
        if cp.force_lpcm {
            return EffectiveStream::Lpcm;
        }
        if cp.force_mp3 {
            return EffectiveStream::Mp3;
        }
    }

    let configured = cp
        .format_overrides
        .get(track.format.ext())
        .copied()
        .or_else(|| cfg.stream_formats.get(track.format.ext()).copied())
        .unwrap_or(StreamMode::AsIs);

    let mode = match configured {
        StreamMode::AsIs => EffectiveStream::Direct,
        // "As is single": bit-perfect for mono/stereo, downmix >2ch multi-channel tracks to stereo WAV
        StreamMode::AsIsSingle => {
            if track.channels > 2 {
                EffectiveStream::Wav
            } else {
                EffectiveStream::Direct
            }
        }
        StreamMode::Wav => EffectiveStream::Wav,
        StreamMode::Lpcm => EffectiveStream::Lpcm,
        StreamMode::Mp3 => EffectiveStream::Mp3,
        StreamMode::Flac => EffectiveStream::Flac,
        StreamMode::Dop => {
            if track.format.is_dsd() {
                EffectiveStream::Dop
            } else {
                EffectiveStream::Wav
            }
        }
    };

    // Per-device caps override global caps when set
    let eff_max_bits = cp.max_bits.unwrap_or(cfg.max_bits);
    let eff_max_freq = cp.max_frequency.unwrap_or(cfg.max_frequency);
    let eff_max_ch = cp.max_channels.unwrap_or(cfg.max_channels);

    // If ReplayGain or PCM caps force transcoding on PCM formats, upgrade Direct -> WAV
    if mode == EffectiveStream::Direct && !track.format.is_dsd() {
        let needs_rg = cfg.replaygain_mode != ReplayGainMode::Off;
        let exceeds_bits = eff_max_bits > 0 && track.bits_per_sample > eff_max_bits;
        let exceeds_freq = eff_max_freq > 0 && track.sample_rate > eff_max_freq;
        let exceeds_ch = eff_max_ch > 0 && track.channels > eff_max_ch;
        if needs_rg || exceeds_bits || exceeds_freq || exceeds_ch {
            return EffectiveStream::Wav;
        }
    }

    mode
}

pub fn find_ffmpeg(cfg: &AppConfig) -> Option<String> {
    if !cfg.ffmpeg_path.trim().is_empty() && Path::new(cfg.ffmpeg_path.trim()).is_file() {
        return Some(cfg.ffmpeg_path.trim().to_string());
    }
    for candidate in [
        "./bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
        "/usr/bin/ffmpeg",
        "/opt/bin/ffmpeg",
        "/mnt/ext/opt/medialibrary/bin/ffmpeg",
    ] {
        if Path::new(candidate).is_file() {
            return Some(candidate.to_string());
        }
    }
    None
}

pub fn find_ffprobe(cfg: &AppConfig) -> Option<String> {
    if let Some(ff) = find_ffmpeg(cfg) {
        let probe = Path::new(&ff).with_file_name("ffprobe");
        if probe.is_file() {
            return Some(probe.to_string_lossy().to_string());
        }
    }
    for candidate in [
        "/usr/local/bin/ffprobe",
        "/usr/bin/ffprobe",
        "/opt/bin/ffprobe",
        "/mnt/ext/opt/medialibrary/bin/ffprobe",
    ] {
        if Path::new(candidate).is_file() {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Technical description of an audio stream, shown in the live stream inspector.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputFormat {
    pub codec: String,
    /// Unknown for lossy codecs and where FFmpeg picks the depth itself.
    pub bits: Option<u16>,
    pub sample_rate: u32,
    pub channels: u16,
}

/// The DSP decisions for one transcode. FFmpeg arguments and the inspector both derive from this,
/// so what the UI reports is what was actually requested.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscodePlan {
    pub gain_db: Option<f32>,
    pub downmix_to: Option<u16>,
    pub resample_to: Option<u32>,
    pub pcm_bits: u16,
    /// Skip into the track; players seek in transcodes this way.
    pub start_secs: u32,
}

pub fn plan_transcode(track: &Track, cfg: &AppConfig, cp: &ControlPointPolicy) -> TranscodePlan {
    let gain = match cfg.replaygain_mode {
        ReplayGainMode::Off => None,
        ReplayGainMode::Track => Some(track.replaygain_track_gain.or(track.replaygain_album_gain)),
        ReplayGainMode::Album => Some(track.replaygain_album_gain.or(track.replaygain_track_gain)),
    };
    let gain_db = gain
        .map(|g| match g {
            Some(g) => g + cfg.replaygain_active_db,
            None => cfg.replaygain_inactive_db,
        })
        .filter(|db| db.abs() > 0.01);

    let configured_single = cp
        .format_overrides
        .get(track.format.ext())
        .or_else(|| cfg.stream_formats.get(track.format.ext()))
        .is_some_and(|m| *m == StreamMode::AsIsSingle);

    let max_ch = cp.max_channels.unwrap_or(cfg.max_channels);
    let max_freq = cp.max_frequency.unwrap_or(cfg.max_frequency);
    let max_bits = cp.max_bits.unwrap_or(cfg.max_bits);

    let downmix = (max_ch > 0 && track.channels > max_ch) || (configured_single && track.channels > 2);
    let pcm_bits = if max_bits > 0 && track.bits_per_sample > max_bits {
        max_bits
    } else if (cfg.replaygain_mode != ReplayGainMode::Off && cfg.replaygain_24bit)
        || track.bits_per_sample >= 24
    {
        24
    } else {
        16
    };

    TranscodePlan {
        gain_db,
        downmix_to: downmix.then_some(if max_ch > 0 { max_ch } else { 2 }),
        resample_to: (max_freq > 0 && track.sample_rate > max_freq).then_some(max_freq),
        pcm_bits: if pcm_bits >= 24 { 24 } else { 16 },
        start_secs: 0,
    }
}

pub fn source_format(track: &Track) -> OutputFormat {
    OutputFormat {
        codec: track.format.display_type().to_string(),
        bits: (track.bits_per_sample > 0).then_some(track.bits_per_sample),
        sample_rate: track.sample_rate,
        channels: track.channels,
    }
}

pub fn output_format(track: &Track, mode: EffectiveStream, plan: &TranscodePlan) -> OutputFormat {
    if mode == EffectiveStream::Direct {
        return source_format(track);
    }
    if mode == EffectiveStream::Dop {
        return OutputFormat {
            codec: "DoP (WAV)".to_string(),
            bits: Some(24),
            sample_rate: track.sample_rate / 16,
            channels: track.channels,
        };
    }
    // FFmpeg decodes DSD to PCM at one eighth of the DSD bit rate.
    let decoded_rate = if track.format.is_dsd() {
        track.sample_rate / 8
    } else {
        track.sample_rate
    };
    let (codec, bits) = match mode {
        EffectiveStream::Lpcm => ("LPCM", Some(16)),
        EffectiveStream::Mp3 => ("MP3", None),
        EffectiveStream::Flac => ("FLAC", None),
        _ => ("WAV", Some(plan.pcm_bits)),
    };
    OutputFormat {
        codec: codec.to_string(),
        bits,
        sample_rate: plan.resample_to.unwrap_or(decoded_rate),
        channels: plan.downmix_to.unwrap_or(track.channels),
    }
}

/// Spawn an FFmpeg streaming transcode process writing directly to stdout (zero temp files).
pub fn spawn_ffmpeg_transcode(
    ffmpeg_bin: &str,
    track: &Track,
    mode: EffectiveStream,
    cfg: &AppConfig,
    plan: &TranscodePlan,
) -> Result<tokio::process::Child> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.arg("-hide_banner")
        .arg("-loglevel")
        .arg("error");
    if plan.start_secs > 0 {
        cmd.arg("-ss").arg(plan.start_secs.to_string());
    }
    cmd.arg("-i")
        .arg(&track.path)
        .arg("-vn");

    if let Some(db) = plan.gain_db {
        cmd.arg("-af").arg(format!("volume={db:.2}dB"));
    }
    if let Some(ch) = plan.downmix_to {
        cmd.arg("-ac").arg(ch.to_string());
    }
    if let Some(rate) = plan.resample_to {
        cmd.arg("-ar").arg(rate.to_string());
    }

    match mode {
        EffectiveStream::Wav => {
            let codec = if plan.pcm_bits >= 24 { "pcm_s24le" } else { "pcm_s16le" };
            cmd.args(["-c:a", codec, "-f", "wav", "pipe:1"]);
        }
        EffectiveStream::Lpcm => {
            cmd.args(["-c:a", "pcm_s16be", "-f", "s16be", "pipe:1"]);
        }
        EffectiveStream::Mp3 => {
            let br = format!("{}k", cfg.mp3_bitrate_kbps.clamp(32, 320));
            cmd.args(["-c:a", "libmp3lame", "-b:a", &br, "-f", "mp3", "pipe:1"]);
        }
        EffectiveStream::Flac => {
            cmd.args(["-c:a", "flac", "-compression_level", "3", "-f", "flac", "pipe:1"]);
        }
        _ => bail!("unsupported ffmpeg mode {:?}", mode),
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd.spawn().with_context(|| format!("failed to spawn {ffmpeg_bin}"))
}

fn write_wav_header(out: &mut Vec<u8>, pcm_rate: u32, channels: usize, pcm_data_len: usize) {
    let riff_size = (36u64 + pcm_data_len as u64).min(u32::MAX as u64) as u32;
    let data_size_u32 = (pcm_data_len as u64).min(u32::MAX as u64) as u32;
    let byte_rate = pcm_rate * channels as u32 * 3;
    let block_align = (channels * 3) as u16;

    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&pcm_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size_u32.to_le_bytes());
}

/// Pure-Rust DSD-over-PCM (DoP v1.1) WAV encoder for Sony DSF files.
pub fn encode_dsf_to_dop_wav(path: &Path) -> Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 92];
    f.read_exact(&mut hdr)?;
    if &hdr[0..4] != b"DSD " || &hdr[28..32] != b"fmt " || &hdr[80..84] != b"data" {
        bail!("invalid DSF structure for DoP");
    }
    let channels = u32::from_le_bytes(hdr[52..56].try_into()?) as usize;
    let dsd_rate = u32::from_le_bytes(hdr[56..60].try_into()?);
    let bits_per_sample = u32::from_le_bytes(hdr[60..64].try_into()?);
    let sample_count = u64::from_le_bytes(hdr[64..72].try_into()?);
    let block_size = u32::from_le_bytes(hdr[72..76].try_into()?) as usize;
    let data_chunk_size = u64::from_le_bytes(hdr[84..92].try_into()?);

    if channels == 0 || channels > 8 || block_size == 0 || dsd_rate < 16 {
        bail!("unsupported DSF parameters for DoP");
    }
    let data_bytes = data_chunk_size.saturating_sub(12) as usize;
    let pcm_rate = dsd_rate / 16;
    let dop_frames = (sample_count / 16) as usize;
    let pcm_data_len = dop_frames * channels * 3;
    let lsb_first = bits_per_sample == 1;

    let mut out = Vec::with_capacity(44 + pcm_data_len);
    write_wav_header(&mut out, pcm_rate, channels, pcm_data_len);

    f.seek(SeekFrom::Start(92))?;
    let mut block_buf = vec![0u8; block_size * channels];
    let mut remaining = data_bytes;
    let mut frames_written = 0usize;
    let mut marker_toggle = false;

    while remaining >= block_buf.len() && frames_written < dop_frames {
        f.read_exact(&mut block_buf)?;
        remaining -= block_buf.len();
        let pairs = block_size / 2;
        for p in 0..pairs {
            if frames_written >= dop_frames {
                break;
            }
            let marker = if marker_toggle { 0xFAu8 } else { 0x05u8 };
            marker_toggle = !marker_toggle;
            for ch in 0..channels {
                let base = ch * block_size + p * 2;
                let mut b0 = block_buf[base];
                let mut b1 = block_buf[base + 1];
                if lsb_first {
                    b0 = b0.reverse_bits();
                    b1 = b1.reverse_bits();
                }
                out.push(b1);
                out.push(b0);
                out.push(marker);
            }
            frames_written += 1;
        }
    }

    Ok(out)
}

/// Pure-Rust DSD-over-PCM (DoP v1.1) WAV encoder for uncompressed DSDIFF (.dff) files.
/// DFF stores byte-interleaved MSB-first DSD samples across channels inside the `DSD ` chunk.
pub fn encode_dff_to_dop_wav(path: &Path) -> Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let file_len = f.metadata()?.len();
    let mut top = [0u8; 16];
    f.read_exact(&mut top)?;
    if &top[0..4] != b"FRM8" || &top[12..16] != b"DSD " {
        bail!("invalid DFF header");
    }

    let mut dsd_rate = 0u32;
    let mut channels = 0usize;
    let mut dsd_offset = 0u64;
    let mut dsd_len = 0u64;

    let mut pos = 16u64;
    while pos + 12 <= file_len {
        f.seek(SeekFrom::Start(pos))?;
        let mut ch = [0u8; 12];
        if f.read_exact(&mut ch).is_err() {
            break;
        }
        let id = &ch[0..4];
        let csz = u64::from_be_bytes(ch[4..12].try_into()?);
        let dstart = pos + 12;
        if id == b"PROP" && csz >= 4 {
            let mut ptype = [0u8; 4];
            if f.read_exact(&mut ptype).is_ok() && &ptype == b"SND " {
                let mut p = dstart + 4;
                let end = dstart.saturating_add(csz).min(file_len);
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
                            dsd_rate = u32::from_be_bytes(b4);
                        }
                    } else if sid == b"CHNL" && ssz >= 2 {
                        let mut b2 = [0u8; 2];
                        if f.read_exact(&mut b2).is_ok() {
                            channels = u16::from_be_bytes(b2) as usize;
                        }
                    }
                    p = (p + 12).saturating_add(ssz).saturating_add(ssz & 1);
                }
            }
        } else if id == b"DSD " {
            dsd_offset = dstart;
            dsd_len = csz;
            break;
        }
        let next = dstart.saturating_add(csz).saturating_add(csz & 1);
        if next <= pos {
            break;
        }
        pos = next;
    }

    if dsd_offset == 0 || dsd_len == 0 || channels == 0 || channels > 8 || dsd_rate < 16 {
        bail!("unsupported or compressed DFF stream for DoP");
    }

    let pcm_rate = dsd_rate / 16;
    // Each DoP frame consumes 2 bytes per channel (interleaved: [ch0_b0, ch1_b0, ..., ch0_b1, ch1_b1, ...])
    let frame_in_bytes = channels * 2;
    let dop_frames = (dsd_len as usize) / frame_in_bytes;
    let pcm_data_len = dop_frames * channels * 3;

    let mut out = Vec::with_capacity(44 + pcm_data_len);
    write_wav_header(&mut out, pcm_rate, channels, pcm_data_len);

    f.seek(SeekFrom::Start(dsd_offset))?;
    let mut raw_buf = vec![0u8; frame_in_bytes * 4096];
    let mut frames_left = dop_frames;
    let mut marker_toggle = false;

    while frames_left > 0 {
        let take_frames = frames_left.min(4096);
        let take_bytes = take_frames * frame_in_bytes;
        f.read_exact(&mut raw_buf[..take_bytes])?;
        for fi in 0..take_frames {
            let marker = if marker_toggle { 0xFAu8 } else { 0x05u8 };
            marker_toggle = !marker_toggle;
            let base = fi * frame_in_bytes;
            for ch in 0..channels {
                let b0 = raw_buf[base + ch];
                let b1 = raw_buf[base + channels + ch];
                out.push(b1);
                out.push(b0);
                out.push(marker);
            }
        }
        frames_left -= take_frames;
    }

    Ok(out)
}
