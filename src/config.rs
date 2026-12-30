use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const DEFAULT_BROWSE_TREE_TEXT: &str = "\
Album Artist{_a_to_z_}{_no_track_list_}\r\n\
Album Artist\\Album\r\n\
Album{_a_to_z_}\r\n\
Title{_a_to_z_}\r\n\
Composer{_a_to_z_}{_no_track_list_}\r\n\
Composer\\root\r\n\
Genre{_no_track_list_}\r\n\
Genre\\root\r\n\
Mixes\r\n\
Mixes\\Track Mix\r\n\
Mixes\\Album Mix\r\n\
Mixes\\Decade Mix\r\n\
Dynamic Browsing\r\n\
Dynamic Browsing\\Artist{_a_to_z_}\r\n\
Dynamic Browsing\\Composer{_a_to_z_}\r\n\
Dynamic Browsing\\Conductor{_a_to_z_}\r\n\
Dynamic Browsing\\Genre\r\n\
Dynamic Browsing\\Style\r\n\
Dynamic Browsing\\Decade\r\n\
Dynamic Browsing\\Year\r\n\
Dynamic Browsing\\Rating\r\n\
Playlists\r\n\
Internet Radio\r\n\
Additional\r\n\
Additional\\Artist{_a_to_z_}{_no_track_list_}\r\n\
Additional\\Artist\\root\r\n\
Additional\\New Albums\r\n\
Additional\\New Tracks\r\n\
Additional\\Recent Albums\r\n\
Additional\\Recent Tracks\r\n\
Additional\\Top Artists\r\n\
Additional\\Top Artists\\Album\r\n\
Additional\\Top Albums\r\n\
Additional\\Top Tracks\r\n\
Additional\\Least Played Albums\r\n\
Additional\\Least Played Tracks\r\n\
Additional\\Never Played\r\n\
Additional\\Forgotten Gems\r\n\
Additional\\Recently Added (30 Days)\r\n\
Additional\\Recently Added (90 Days)\r\n\
Additional\\Hi-Res Audio\r\n\
Additional\\Smart Folders\r\n\
Additional\\Jukebox Track Selection\r\n\
Additional\\Jukebox Album Selection\r\n\
Additional\\Album Artist / Album{_a_to_z_}{_no_track_list_}\r\n\
Additional\\Album Artist / Album\\Album\r\n\
Additional\\Album by Release\r\n\
Additional\\Album by Release (INV)\r\n\
Additional\\Album by Artist\r\n\
Additional\\Compilation{_no_track_list_}\r\n\
Additional\\Compilation\\root\r\n\
Additional\\Bits{_no_track_list_}\r\n\
Additional\\Bits\\root\r\n\
Additional\\Channels{_no_track_list_}\r\n\
Additional\\Channels\\root\r\n\
Additional\\Frequency{_no_track_list_}\r\n\
Additional\\Frequency\\root\r\n\
Additional\\Contributing Artist\r\n\
Additional\\Conductor{_no_track_list_}\r\n\
Additional\\Conductor\\root\r\n\
Additional\\Orchestra{_no_track_list_}\r\n\
Additional\\Orchestra\\root\r\n\
Additional\\Soloists{_no_track_list_}\r\n\
Additional\\Soloists\\root\r\n\
Additional\\Chorus{_no_track_list_}\r\n\
Additional\\Chorus\\root\r\n\
Additional\\Period{_no_track_list_}\r\n\
Additional\\Period\\root\r\n\
Additional\\Composer / Work{_a_to_z_}{_no_track_list_}\r\n\
Additional\\Composer / Work\\Work\r\n\
Additional\\Rating{_no_track_list_}\r\n\
Additional\\Rating\\root\r\n\
Additional\\Type{_no_track_list_}\r\n\
Additional\\Type\\root\r\n\
Additional\\Decade{_no_track_list_}\r\n\
Additional\\Decade\\root\r\n\
Additional\\Year{_no_track_list_}\r\n\
Additional\\Year\\root\r\n\
Additional\\Folders & Filename Browsing\r\n\
Additional\\Stream As\r\n\
Additional\\Stream As\\root\r\n\
Additional\\[Details]\r\n";

pub const BROWSE_OPTIONS: &[&str] = &[
    "Album Artist",
    "Album",
    "Artist",
    "Title",
    "Genre",
    "Composer",
    "Conductor",
    "Orchestra",
    "Soloists",
    "Chorus",
    "Period",
    "Style",
    "Decade",
    "Year",
    "Rating",
    "Compilation",
    "Contributing Artist",
    "Album Artist / Album",
    "Album by Release",
    "Album by Release (INV)",
    "Album by Artist",
    "Composer / Work",
    "Work",
    "Movement",
    "Disc Subtitle",
    "Encoder",
    "Encoded by",
    "Encoder Settings",
    "Bits",
    "Channels",
    "Frequency",
    "Type",
    "Dynamic Browsing",
    "New Albums",
    "New Tracks",
    "Recent Albums",
    "Recent Tracks",
    "Top Artists",
    "Top Albums",
    "Top Tracks",
    "Least Played Albums",
    "Least Played Tracks",
    "Never Played",
    "Forgotten Gems",
    "Recently Added (30 Days)",
    "Recently Added (90 Days)",
    "Hi-Res Audio",
    "Smart Folders",
    "Mixes",
    "Track Mix",
    "Album Mix",
    "Decade Mix",
    "Jukebox Track Selection",
    "Jukebox Album Selection",
    "Playlists",
    "Internet Radio",
    "TuneIn Internet Radio",
    "RadioBrowser",
    "User Radio Stations",
    "Folders & Filename Browsing",
    "Stream As",
    "[Details]",
    "Additional",
    "root",
];

pub const DEFAULT_DATABASE_FIELDS: &str = "\
orchestra\r\n\
soloists\r\n\
chorus\r\n\
period\r\n\
style\r\n\
label\r\n\
catalognumber\r\n";

pub const DEFAULT_CONTROL_POINT_OVERRIDES: &str = "\
=Windows-Media-Player/12\r\n\
[SimpleBrowse]\r\n\
=PLAYSTATION 3\r\n\
[ForceToWAVE]\r\n\
=ChorusDS\r\n\
[NoBrowse]\r\n";

pub const QNAP_DEFAULT_MUSIC_FOLDERS: &[&str] = &[
    "/share/Music",
    "/share/Multimedia/Music",
    "/share/Multimedia",
    "/share/Qmultimedia/Music",
    "/share/Qmultimedia",
    "/share/CE_CACHEDEV1_DATA/Multimedia/Music",
    "/share/HDA_DATA/Music",
    "/share/HDA_DATA/Multimedia/Music",
    "/share/HDA_DATA/Multimedia",
    "/share/MD0_DATA/Music",
    "/share/MD0_DATA/Multimedia/Music",
    "/share/MD0_DATA/Multimedia",
    "/share/CACHEDEV1_DATA/Music",
    "/share/CACHEDEV1_DATA/Multimedia/Music",
    "/share/CACHEDEV1_DATA/Multimedia",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TheHandling {
    LeaveAsIs,
    ConvertToSuffix,
    Smart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortTagHandling {
    UseSortToOrder,
    DisplayBoth,
    IgnoreSort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiDiscHandling {
    CombineAsOne,
    ShowAsDiscX,
    RemoveDiscX,
    LeaveUntouched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlbumByFolder {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AToZGrouping {
    Single,
    Two,
    Three,
    Four,
    Five,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamMode {
    AsIs,
    AsIsSingle,
    Wav,
    Lpcm,
    Mp3,
    Flac,
    Dop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayGainMode {
    Off,
    Track,
    Album,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtConvertFormat {
    Original,
    Jpeg,
    Png,
    Webp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartViewMode {
    Tracks,
    Albums,
    Shuffle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartFolderRule {
    pub name: String,
    pub query: String,
    #[serde(default = "default_smart_view_mode")]
    pub view_mode: SmartViewMode,
    #[serde(default = "default_smart_limit")]
    pub limit: usize,
}

fn default_smart_view_mode() -> SmartViewMode {
    SmartViewMode::Tracks
}

fn default_smart_limit() -> usize {
    250
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubInstanceConfig {
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    pub udn: String,
    pub upnp_port: u16,
    pub media_folders: Vec<String>,
    pub exclusions: String,
    #[serde(default)]
    pub browse_tree: Option<String>,
}

pub const WEBHOOK_EVENTS: &[&str] = &[
    "playback.started",
    "playback.listened",
    "scan.completed",
    "scan.failed",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookConfig {
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub events: Vec<String>,
}

/// Outbound integrations. Contains credentials: never return this to a client as is.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationsConfig {
    pub listenbrainz_enabled: bool,
    pub listenbrainz_url: String,
    pub listenbrainz_token: String,
    pub lastfm_enabled: bool,
    pub lastfm_url: String,
    pub lastfm_api_key: String,
    pub lastfm_shared_secret: String,
    pub lastfm_session_key: String,
    pub lastfm_username: String,
    pub webhooks: Vec<WebhookConfig>,
}

pub const DEFAULT_LISTENBRAINZ_URL: &str = "https://api.listenbrainz.org";

impl Default for IntegrationsConfig {
    fn default() -> Self {
        Self {
            listenbrainz_enabled: false,
            listenbrainz_url: DEFAULT_LISTENBRAINZ_URL.to_string(),
            listenbrainz_token: String::new(),
            lastfm_enabled: false,
            lastfm_url: "https://ws.audioscrobbler.com/2.0/".to_string(),
            lastfm_api_key: String::new(),
            lastfm_shared_secret: String::new(),
            lastfm_session_key: String::new(),
            lastfm_username: String::new(),
            webhooks: Vec::new(),
        }
    }
}

/// Access for Subsonic apps. The protocol signs in with `md5(password + salt)`, so the password has
/// to be kept readable; it is always generated here and opens nothing but `/rest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SubsonicConfig {
    pub enabled: bool,
    pub username: String,
    pub password: String,
}

impl Default for SubsonicConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            username: "sonic".to_string(),
            password: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKeyConfig {
    pub id: String,
    pub name: String,
    /// SHA-256 of the full key; the key itself is shown once and never stored.
    pub hash: String,
    /// Leading characters, so the owner can tell keys apart.
    pub prefix: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub friendly_name: String,
    pub udn: String,
    pub upnp_port: u16,
    pub web_port: u16,
    pub bind_addr: String,

    pub media_folders: Vec<String>,
    pub playlist_folders: Vec<String>,
    pub playlist_path_remaps: String,

    // Indexing settings
    pub watch_folders: bool,
    pub rescan_interval_mins: u32,
    pub the_handling: TheHandling,
    pub sort_ignore_articles: String,
    pub combine_similar_artists: bool,
    pub multi_disc_handling: MultiDiscHandling,
    pub fill_missing_album_artist: bool,
    pub fill_missing_artist: bool,
    pub album_defined_by_folder: AlbumByFolder,
    pub tpe2_as_orchestra: bool,
    pub include_formats: Vec<String>,
    pub database_fields: String,

    // Artwork settings
    pub main_artwork_size: u32,
    pub browse_artwork_size: u32,
    pub artwork_format: ArtConvertFormat,
    pub upstream_artwork: bool,
    pub enable_category_icons: bool,

    // Display settings
    pub sort_tag_handling: SortTagHandling,
    pub track_num_prefix: bool,
    pub va_artist_prefix: bool,
    pub title_with_artist: bool,
    pub album_with_artist: bool,
    pub multi_disc_track_prefix: bool,
    pub show_all_and_shuffle: bool,
    pub contributing_artists_with_main: bool,
    pub a_to_z_grouping: AToZGrouping,
    pub auto_az_threshold: usize,
    pub hide_albums_max_tracks: usize,
    pub dynamic_playlist_count: usize,
    pub smart_shuffle_enabled: bool,
    pub smart_shuffle_artist_spacing: usize,
    pub smart_shuffle_unplayed_weight: f32,
    pub album_title_template: String,
    pub track_title_template: String,
    pub smart_folders: Vec<SmartFolderRule>,

    // Audio streaming, transcoding & ReplayGain DSP
    pub stream_formats: BTreeMap<String, StreamMode>,
    pub replaygain_mode: ReplayGainMode,
    pub replaygain_24bit: bool,
    pub replaygain_active_db: f32,
    pub replaygain_inactive_db: f32,
    pub max_bits: u16,
    pub max_frequency: u32,
    pub max_channels: u16,
    pub mp3_bitrate_kbps: u32,
    pub ffmpeg_path: String,

    // Internet Radio
    pub enable_radio_browser: bool,
    pub radio_browser_country: String,
    pub user_radio_stations: String,
    pub tunein_username: String,

    // Control point management & rules
    pub control_point_overrides: String,
    pub allowed_control_points: String,
    pub blocked_control_points: String,
    pub exclusions: String,
    pub tag_renames: String,

    // Multi-instance support
    pub sub_instances: Vec<SubInstanceConfig>,

    // Optional PIN hash (SHA-256 hex)
    pub pin_hash: Option<String>,

    pub api_keys: Vec<ApiKeyConfig>,
    pub integrations: IntegrationsConfig,
    pub subsonic: SubsonicConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        let detected = detect_default_folders();
        let formats = vec![
            "flac", "dsf", "dff", "mp3", "m4a", "wav", "aiff", "ogg", "opus", "wv", "ape", "wma",
            "tak", "shn", "ac3", "eac3", "tta", "spx", "w64", "mka", "dts", "mlp",
        ];
        let mut stream_formats = BTreeMap::new();
        for f in &formats {
            // Legacy/exotic codecs default to WAV transcoding for universal renderer compatibility
            let default_mode = if matches!(*f, "tak" | "shn" | "tta" | "spx" | "mlp") {
                StreamMode::Wav
            } else {
                StreamMode::AsIs
            };
            stream_formats.insert((*f).to_string(), default_mode);
        }
        Self {
            friendly_name: "Sonic UPnP".to_string(),
            udn: format!("uuid:{}", Uuid::new_v4()),
            upnp_port: 26126,
            web_port: 45538,
            bind_addr: "0.0.0.0".to_string(),
            media_folders: detected,
            playlist_folders: Vec::new(),
            playlist_path_remaps: String::new(),
            watch_folders: true,
            rescan_interval_mins: 0,
            the_handling: TheHandling::Smart,
            sort_ignore_articles: "The, A, An".to_string(),
            combine_similar_artists: true,
            multi_disc_handling: MultiDiscHandling::CombineAsOne,
            fill_missing_album_artist: true,
            fill_missing_artist: true,
            album_defined_by_folder: AlbumByFolder::Auto,
            tpe2_as_orchestra: false,
            include_formats: formats.into_iter().map(String::from).collect(),
            database_fields: DEFAULT_DATABASE_FIELDS.to_string(),
            main_artwork_size: 0,
            browse_artwork_size: 300,
            artwork_format: ArtConvertFormat::Original,
            upstream_artwork: true,
            enable_category_icons: true,
            sort_tag_handling: SortTagHandling::UseSortToOrder,
            track_num_prefix: true,
            va_artist_prefix: true,
            title_with_artist: false,
            album_with_artist: false,
            multi_disc_track_prefix: false,
            show_all_and_shuffle: true,
            contributing_artists_with_main: false,
            a_to_z_grouping: AToZGrouping::Single,
            auto_az_threshold: 0,
            hide_albums_max_tracks: 0,
            dynamic_playlist_count: 200,
            smart_shuffle_enabled: true,
            smart_shuffle_artist_spacing: 4,
            smart_shuffle_unplayed_weight: 2.5,
            album_title_template: String::new(),
            track_title_template: String::new(),
            smart_folders: vec![
                SmartFolderRule {
                    name: "Hi-Res Unplayed".to_string(),
                    query: "bits>=24 plays==0".to_string(),
                    view_mode: SmartViewMode::Shuffle,
                    limit: 200,
                },
                SmartFolderRule {
                    name: "Lossless Albums".to_string(),
                    query: "format:flac !album:Live".to_string(),
                    view_mode: SmartViewMode::Albums,
                    limit: 250,
                },
            ],
            stream_formats,
            replaygain_mode: ReplayGainMode::Off,
            replaygain_24bit: true,
            replaygain_active_db: 0.0,
            replaygain_inactive_db: 0.0,
            max_bits: 0,
            max_frequency: 0,
            max_channels: 0,
            mp3_bitrate_kbps: 320,
            ffmpeg_path: String::new(),
            enable_radio_browser: true,
            radio_browser_country: String::new(),
            user_radio_stations: String::new(),
            tunein_username: String::new(),
            control_point_overrides: DEFAULT_CONTROL_POINT_OVERRIDES.to_string(),
            allowed_control_points: String::new(),
            blocked_control_points: String::new(),
            exclusions: String::new(),
            tag_renames: String::new(),
            sub_instances: Vec::new(),
            pin_hash: None,
            api_keys: Vec::new(),
            integrations: IntegrationsConfig::default(),
            subsonic: SubsonicConfig::default(),
        }
    }
}

impl AppConfig {
    /// Remove everything secret before the config leaves the server.
    pub fn redact(&mut self) {
        self.pin_hash = None;
        self.api_keys = Vec::new();
        self.integrations = IntegrationsConfig::default();
        self.subsonic = SubsonicConfig::default();
    }

    /// Counterpart of `redact`: carry secrets over when a client-supplied config replaces `cur`.
    pub fn adopt_secrets(&mut self, cur: &AppConfig) {
        self.pin_hash = cur.pin_hash.clone();
        self.api_keys = cur.api_keys.clone();
        self.integrations = cur.integrations.clone();
        self.subsonic = cur.subsonic.clone();
    }

    pub fn custom_database_field_list(&self) -> Vec<String> {
        self.database_fields
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.split(',').next().unwrap_or(l).trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }
}

pub fn detect_default_folders() -> Vec<String> {
    for candidate in QNAP_DEFAULT_MUSIC_FOLDERS {
        if Path::new(candidate).is_dir() {
            return vec![(*candidate).to_string()];
        }
    }
    Vec::new()
}

pub fn hash_pin(pin: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sonic-upnp-pin-v1:");
    hasher.update(pin.as_bytes());
    hex_encode(&hasher.finalize())
}

pub fn hash_api_key(key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sonic-upnp-key-v1:");
    hasher.update(key.as_bytes());
    hex_encode(&hasher.finalize())
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

#[derive(Debug, Clone)]
pub struct ConfigPaths {
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub browse_tree_file: PathBuf,
    pub db_file: PathBuf,
    pub art_dir: PathBuf,
    pub user_images_dir: PathBuf,
    pub playlists_dir: PathBuf,
}

impl ConfigPaths {
    pub fn from_data_dir(data_dir: PathBuf) -> Self {
        Self {
            config_file: data_dir.join("config.toml"),
            browse_tree_file: data_dir.join("browse_tree.txt"),
            db_file: data_dir.join("library.redb"),
            art_dir: data_dir.join("art_cache"),
            user_images_dir: data_dir.join("user_images"),
            playlists_dir: data_dir.join("playlists"),
            data_dir,
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.data_dir)
            .with_context(|| format!("failed to create data dir {}", self.data_dir.display()))?;
        fs::create_dir_all(&self.art_dir)
            .with_context(|| format!("failed to create art dir {}", self.art_dir.display()))?;
        fs::create_dir_all(&self.user_images_dir)
            .with_context(|| format!("failed to create user_images dir {}", self.user_images_dir.display()))?;
        fs::create_dir_all(&self.playlists_dir)
            .with_context(|| format!("failed to create {}", self.playlists_dir.display()))?;
        Ok(())
    }

    pub fn load_config(&self) -> Result<AppConfig> {
        if self.config_file.exists() {
            let text = fs::read_to_string(&self.config_file)
                .with_context(|| format!("failed reading {}", self.config_file.display()))?;
            let cfg: AppConfig = toml::from_str(&text)
                .with_context(|| format!("invalid TOML in {}", self.config_file.display()))?;
            Ok(cfg)
        } else {
            let cfg = AppConfig::default();
            self.save_config(&cfg)?;
            Ok(cfg)
        }
    }

    pub fn save_config(&self, cfg: &AppConfig) -> Result<()> {
        self.ensure_dirs()?;
        let text = toml::to_string_pretty(cfg)?;
        let tmp = self.config_file.with_extension("toml.tmp");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600); // holds scrobbling tokens
        }
        opts.open(&tmp)?.write_all(text.as_bytes())?;
        fs::rename(&tmp, &self.config_file)?;
        Ok(())
    }

    pub fn load_browse_tree_text(&self) -> Result<String> {
        if self.browse_tree_file.exists() {
            Ok(fs::read_to_string(&self.browse_tree_file)?)
        } else {
            self.save_browse_tree_text(DEFAULT_BROWSE_TREE_TEXT)?;
            Ok(DEFAULT_BROWSE_TREE_TEXT.to_string())
        }
    }

    pub fn save_browse_tree_text(&self, text: &str) -> Result<()> {
        self.ensure_dirs()?;
        let tmp = self.browse_tree_file.with_extension("txt.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, &self.browse_tree_file)?;
        Ok(())
    }
}
