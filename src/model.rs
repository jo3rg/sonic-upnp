use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioFormat {
    Flac,
    Dsf,
    Dff,
    Mp3,
    M4a,
    Wav,
    Aiff,
    Ogg,
    Opus,
    WavPack,
    Ape,
    Wma,
    Tak,
    Shn,
    Ac3,
    Eac3,
    Tta,
    Spx,
    W64,
    Mka,
    Dts,
    Mlp,
}

impl AudioFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "flac" => Some(Self::Flac),
            "dsf" => Some(Self::Dsf),
            "dff" => Some(Self::Dff),
            "mp3" | "mp2" => Some(Self::Mp3),
            "m4a" | "mp4" | "aac" | "m4b" => Some(Self::M4a),
            "wav" | "wave" => Some(Self::Wav),
            "aif" | "aiff" | "aifc" => Some(Self::Aiff),
            "ogg" | "oga" => Some(Self::Ogg),
            "opus" => Some(Self::Opus),
            "wv" => Some(Self::WavPack),
            "ape" => Some(Self::Ape),
            "wma" => Some(Self::Wma),
            "tak" => Some(Self::Tak),
            "shn" => Some(Self::Shn),
            "ac3" => Some(Self::Ac3),
            "eac3" => Some(Self::Eac3),
            "tta" => Some(Self::Tta),
            "spx" => Some(Self::Spx),
            "w64" => Some(Self::W64),
            "mka" => Some(Self::Mka),
            "dts" | "dtshd" => Some(Self::Dts),
            "mlp" => Some(Self::Mlp),
            _ => None,
        }
    }

    pub fn ext(&self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Dsf => "dsf",
            Self::Dff => "dff",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Wav => "wav",
            Self::Aiff => "aiff",
            Self::Ogg => "ogg",
            Self::Opus => "opus",
            Self::WavPack => "wv",
            Self::Ape => "ape",
            Self::Wma => "wma",
            Self::Tak => "tak",
            Self::Shn => "shn",
            Self::Ac3 => "ac3",
            Self::Eac3 => "eac3",
            Self::Tta => "tta",
            Self::Spx => "spx",
            Self::W64 => "w64",
            Self::Mka => "mka",
            Self::Dts => "dts",
            Self::Mlp => "mlp",
        }
    }

    pub fn display_type(&self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::Dsf => "DSD (DSF)",
            Self::Dff => "DSD (DFF)",
            Self::Mp3 => "MP3",
            Self::M4a => "AAC / ALAC",
            Self::Wav => "WAV",
            Self::Aiff => "AIFF",
            Self::Ogg => "Ogg Vorbis",
            Self::Opus => "Opus",
            Self::WavPack => "WavPack",
            Self::Ape => "Monkey's Audio",
            Self::Wma => "WMA",
            Self::Tak => "TAK",
            Self::Shn => "Shorten",
            Self::Ac3 => "AC3",
            Self::Eac3 => "E-AC3",
            Self::Tta => "True Audio (TTA)",
            Self::Spx => "Speex",
            Self::W64 => "Wave64",
            Self::Mka => "Matroska Audio",
            Self::Dts => "DTS",
            Self::Mlp => "MLP",
        }
    }

    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Flac => "audio/flac",
            Self::Dsf | Self::Dff => "audio/dsd",
            Self::Mp3 => "audio/mpeg",
            Self::M4a => "audio/mp4",
            Self::Wav | Self::W64 => "audio/wav",
            Self::Aiff => "audio/x-aiff",
            Self::Ogg => "audio/ogg",
            Self::Opus => "audio/opus",
            Self::WavPack => "audio/x-wavpack",
            Self::Ape => "audio/x-ape",
            Self::Wma => "audio/x-ms-wma",
            Self::Ac3 | Self::Eac3 => "audio/ac3",
            Self::Mka => "audio/x-matroska",
            Self::Dts => "audio/vnd.dts",
            _ => "application/octet-stream",
        }
    }

    pub fn dlna_protocol_info(&self) -> &'static str {
        match self {
            Self::Flac => {
                "http-get:*:audio/flac:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Dsf | Self::Dff => {
                "http-get:*:audio/dsd:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Mp3 => {
                "http-get:*:audio/mpeg:DLNA.ORG_PN=MP3;DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::M4a => {
                "http-get:*:audio/mp4:DLNA.ORG_PN=AAC_ISO_320;DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Wav | Self::W64 => {
                "http-get:*:audio/wav:DLNA.ORG_PN=WAV;DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Aiff => {
                "http-get:*:audio/x-aiff:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Ogg => {
                "http-get:*:audio/ogg:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Opus => {
                "http-get:*:audio/opus:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::WavPack => {
                "http-get:*:audio/x-wavpack:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Ape => {
                "http-get:*:audio/x-ape:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            Self::Wma => {
                "http-get:*:audio/x-ms-wma:DLNA.ORG_PN=WMABASE;DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
            _ => {
                "http-get:*:audio/wav:DLNA.ORG_PN=WAV;DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000"
            }
        }
    }

    /// Always lossless. M4A is not listed because it can hold AAC as well as ALAC.
    pub fn is_lossless(&self) -> bool {
        matches!(
            self,
            Self::Flac | Self::Dsf | Self::Dff | Self::Wav | Self::W64 | Self::Aiff
                | Self::WavPack | Self::Ape | Self::Tak | Self::Shn | Self::Tta | Self::Mlp
        )
    }

    pub fn is_dsd(&self) -> bool {
        matches!(self, Self::Dsf | Self::Dff)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub path: String,
    pub folder: String,
    pub filename: String,
    pub mtime: i64,
    pub size: u64,
    pub format: AudioFormat,

    pub title: String,
    pub artist: String,
    pub artist_sort: String,
    pub album_artist: String,
    pub album_artist_sort: String,
    pub album: String,
    pub album_sort: String,
    pub composer: String,
    pub conductor: String,
    pub work: String,
    pub genre: String,
    pub style: String,
    pub year: Option<i32>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub disc_total: Option<u32>,
    pub rating: Option<u8>,
    pub compilation: bool,

    // Multi-value tag support (e.g. multiple artists, genres, composers)
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub album_artists: Vec<String>,
    #[serde(default)]
    pub composers: Vec<String>,
    #[serde(default)]
    pub conductors: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub styles: Vec<String>,

    // Extended classical & technical metadata fields
    #[serde(default)]
    pub disc_subtitle: String,
    #[serde(default)]
    pub movement: String,
    #[serde(default)]
    pub orchestra: String,
    #[serde(default)]
    pub soloists: String,
    #[serde(default)]
    pub chorus: String,
    #[serde(default)]
    pub period: String,
    #[serde(default)]
    pub encoder: String,
    #[serde(default)]
    pub encoded_by: String,
    #[serde(default)]
    pub encoder_settings: String,
    #[serde(default)]
    pub extra_tags: BTreeMap<String, Vec<String>>,

    pub duration_ms: u64,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub channels: u16,
    pub bitrate_kbps: u32,

    pub replaygain_track_gain: Option<f32>,
    pub replaygain_album_gain: Option<f32>,

    pub art_hash: Option<String>,
    pub added_at: i64,
    pub play_count: u32,
    pub last_played: Option<i64>,
}

impl Track {
    pub fn duration_upnp(&self) -> String {
        let total_secs = self.duration_ms / 1000;
        let ms = self.duration_ms % 1000;
        let h = total_secs / 3600;
        let m = (total_secs % 3600) / 60;
        let s = total_secs % 60;
        format!("{h}:{m:02}:{s:02}.{ms:03}")
    }

    pub fn bits_label(&self) -> String {
        if self.format.is_dsd() {
            "1-bit (DSD)".to_string()
        } else if self.bits_per_sample > 0 {
            format!("{} Bit", self.bits_per_sample)
        } else {
            "Unknown".to_string()
        }
    }

    pub fn frequency_label(&self) -> String {
        if self.sample_rate == 0 {
            return "Unknown".to_string();
        }
        if self.format.is_dsd() {
            match self.sample_rate {
                2_822_400 => "DSD64 (2.8 MHz)".to_string(),
                5_644_800 => "DSD128 (5.6 MHz)".to_string(),
                11_289_600 => "DSD256 (11.2 MHz)".to_string(),
                22_579_200 => "DSD512 (22.5 MHz)".to_string(),
                hz => format!("{:.1} MHz DSD", hz as f64 / 1_000_000.0),
            }
        } else if self.sample_rate % 1000 == 0 {
            format!("{} kHz", self.sample_rate / 1000)
        } else {
            format!("{:.1} kHz", self.sample_rate as f64 / 1000.0)
        }
    }

    pub fn channels_label(&self) -> String {
        match self.channels {
            0 => "Unknown".to_string(),
            1 => "1 (Mono)".to_string(),
            2 => "2 (Stereo)".to_string(),
            6 => "6 (5.1)".to_string(),
            8 => "8 (7.1)".to_string(),
            c => format!("{c} Channels"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    pub name: String,
    pub path: String,
    pub track_ids: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowseTreeNode {
    pub name: String,
    pub a_to_z: bool,
    pub track_listing: bool,
    pub children: Vec<BrowseTreeNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScanStatus {
    pub scanning: bool,
    pub mode: String,
    pub files_discovered: usize,
    pub files_scanned: usize,
    pub files_cached: usize,
    pub files_errors: usize,
    pub current_folder: String,
    pub last_scan_duration_ms: Option<u64>,
    pub last_scan_finished_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlPointRecord {
    pub ip: String,
    pub user_agent: String,
    pub last_seen: String,
    pub requests: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LibraryStats {
    pub tracks: usize,
    pub albums: usize,
    pub artists: usize,
    pub album_artists: usize,
    pub genres: usize,
    pub playlists: usize,
    pub flac_tracks: usize,
    pub dsd_tracks: usize,
    pub artwork_count: usize,
    pub format_counts: HashMap<String, usize>,
    pub total_duration_secs: u64,
    pub total_bytes: u64,
    pub system_update_id: u32,
}
