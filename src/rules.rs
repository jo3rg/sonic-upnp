use crate::config::StreamMode;
use crate::model::Track;
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct ExclusionRules {
    pub exclude_all: bool,
    pub tag_rules: Vec<(String, String)>,
    pub match_24bit: bool,
    pub match_32bit: bool,
    pub match_gt_44khz: bool,
    pub match_gt_48khz: bool,
}

impl ExclusionRules {
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            match lower.as_str() {
                "[excludeall]" => out.exclude_all = true,
                "[24bit]" => out.match_24bit = true,
                "[32bit]" => out.match_32bit = true,
                "[>44khz]" => out.match_gt_44khz = true,
                "[>48khz]" => out.match_gt_48khz = true,
                _ => {
                    if let Some((tag, val)) = line.split_once(":=") {
                        let t = tag.trim().to_ascii_lowercase();
                        let v = val.trim().to_ascii_lowercase();
                        if !t.is_empty() && !v.is_empty() {
                            out.tag_rules.push((t, v));
                        }
                    }
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        !self.exclude_all
            && self.tag_rules.is_empty()
            && !self.match_24bit
            && !self.match_32bit
            && !self.match_gt_44khz
            && !self.match_gt_48khz
    }

    pub fn should_exclude(&self, track: &Track) -> bool {
        if self.is_empty() {
            return false;
        }
        let mut matched = false;
        if self.match_24bit && track.bits_per_sample == 24 {
            matched = true;
        }
        if self.match_32bit && track.bits_per_sample == 32 {
            matched = true;
        }
        if self.match_gt_44khz && track.sample_rate > 44_100 {
            matched = true;
        }
        if self.match_gt_48khz && track.sample_rate > 48_000 {
            matched = true;
        }
        if !matched {
            for (tag, val) in &self.tag_rules {
                let field = match tag.as_str() {
                    "genre" => track.genre.as_str(),
                    "artist" => track.artist.as_str(),
                    "album artist" | "albumartist" => track.album_artist.as_str(),
                    "album" => track.album.as_str(),
                    "composer" => track.composer.as_str(),
                    "conductor" => track.conductor.as_str(),
                    "style" => track.style.as_str(),
                    "type" | "format" => track.format.ext(),
                    "path" | "folder" => track.path.as_str(),
                    _ => "",
                };
                if !field.is_empty() && field.to_ascii_lowercase() == *val {
                    matched = true;
                    break;
                }
            }
        }
        if self.exclude_all {
            !matched
        } else {
            matched
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TagRenameRules {
    pub rules: Vec<(String, String, String)>,
}

impl TagRenameRules {
    pub fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split(":=").collect();
            if parts.len() == 3 {
                let tag = parts[0].trim().to_ascii_lowercase();
                let from = parts[1].trim().to_string();
                let to = parts[2].trim().to_string();
                if !tag.is_empty() && !from.is_empty() {
                    rules.push((tag, from, to));
                }
            }
        }
        Self { rules }
    }

    pub fn apply(&self, track: &mut Track) {
        for (tag, from, to) in &self.rules {
            match tag.as_str() {
                "genre" if track.genre.eq_ignore_ascii_case(from) => track.genre = to.clone(),
                "artist" if track.artist.eq_ignore_ascii_case(from) => track.artist = to.clone(),
                "album artist" | "albumartist" if track.album_artist.eq_ignore_ascii_case(from) => {
                    track.album_artist = to.clone();
                }
                "album" if track.album.eq_ignore_ascii_case(from) => track.album = to.clone(),
                "composer" if track.composer.eq_ignore_ascii_case(from) => {
                    track.composer = to.clone();
                }
                "conductor" if track.conductor.eq_ignore_ascii_case(from) => {
                    track.conductor = to.clone();
                }
                "style" if track.style.eq_ignore_ascii_case(from) => track.style = to.clone(),
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ControlPointPolicy {
    pub force_wave: bool,
    pub force_lpcm: bool,
    pub force_mp3: bool,
    pub no_force: bool,
    pub simple_browse: bool,
    pub no_browse: bool,
    pub no_prepend_track_num: bool,
    pub no_front_artist: bool,
    pub no_end_artist: bool,
    pub no_multi_disc_title: bool,
    pub format_overrides: HashMap<String, StreamMode>,
    pub max_bits: Option<u16>,
    pub max_frequency: Option<u32>,
    pub max_channels: Option<u16>,
}

fn parse_stream_mode_token(s: &str) -> Option<StreamMode> {
    match s.trim().to_ascii_lowercase().as_str() {
        "asis" | "as_is" | "direct" => Some(StreamMode::AsIs),
        "asissingle" | "as_is_single" => Some(StreamMode::AsIsSingle),
        "wav" | "wave" => Some(StreamMode::Wav),
        "lpcm" | "l16" => Some(StreamMode::Lpcm),
        "mp3" => Some(StreamMode::Mp3),
        "flac" => Some(StreamMode::Flac),
        "dop" => Some(StreamMode::Dop),
        _ => None,
    }
}

pub fn evaluate_cp_overrides(overrides_text: &str, user_agent: &str, ip: &str) -> ControlPointPolicy {
    let mut policy = ControlPointPolicy::default();
    let ua_low = user_agent.to_ascii_lowercase();
    let mut active = false;

    for raw in overrides_text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(target) = line.strip_prefix('=') {
            let t = target.trim();
            if t.eq_ignore_ascii_case("{no-identification}") {
                active = user_agent.trim().is_empty();
            } else {
                let tl = t.to_ascii_lowercase();
                active = ua_low.contains(&tl) || ip == t;
            }
        } else if active {
            let low = line.to_ascii_lowercase();
            match low.as_str() {
                "[forcetowave]" => policy.force_wave = true,
                "[forcetolpcm]" => policy.force_lpcm = true,
                "[forcetomp3]" => policy.force_mp3 = true,
                "[noforce]" => policy.no_force = true,
                "[simplebrowse]" => policy.simple_browse = true,
                "[nobrowse]" => policy.no_browse = true,
                "[notracknumprefix]" => policy.no_prepend_track_num = true,
                "[nofrontartist]" => policy.no_front_artist = true,
                "[noendartist]" => policy.no_end_artist = true,
                "[nodisctitleprefix]" => policy.no_multi_disc_title = true,
                _ => {
                    // Per-device per-format transcoding & caps:
                    // [Transcode:wma=flac], [Transcode:dsf=dop], [MaxFreq:48000], [MaxBits:16], [MaxChannels:2]
                    if let Some(inner) = low.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                        if let Some(spec) = inner.strip_prefix("transcode:") {
                            if let Some((fmt, mode_str)) = spec.split_once('=') {
                                if let Some(mode) = parse_stream_mode_token(mode_str) {
                                    policy.format_overrides.insert(fmt.trim().to_string(), mode);
                                }
                            }
                        } else if let Some(v) = inner.strip_prefix("maxfreq:") {
                            if let Ok(n) = v.trim().parse::<u32>() {
                                policy.max_frequency = Some(n);
                            }
                        } else if let Some(v) = inner.strip_prefix("maxbits:") {
                            if let Ok(n) = v.trim().parse::<u16>() {
                                policy.max_bits = Some(n);
                            }
                        } else if let Some(v) = inner.strip_prefix("maxchannels:") {
                            if let Ok(n) = v.trim().parse::<u16>() {
                                policy.max_channels = Some(n);
                            }
                        }
                    }
                }
            }
        }
    }
    policy
}

/// Evaluate a lightweight user-defined Smart Folder rule query against a Track.
///
/// Supported space-separated AND clauses (prefix `!` negates any clause, quotes wrap values with spaces):
/// - Text contains: `genre:Jazz`, `artist:"Miles Davis"`, `album_artist:Bach`, `album:Live`,
///   `title:Remix`, `composer:Mozart`, `conductor:Karajan`, `work:Symphony`, `format:flac`, `path:DSD`
/// - Numeric comparisons (`==`, `=`, `>=`, `<=`, `>`, `<`):
///   `year>=1990`, `bits>=24`, `rate>48000`, `channels>2`, `rating>=4`,
///   `plays==0`, `added_days<=30`, `stale_days>=90`, `duration_sec>=300`
/// - Shorthand flags: `hires`, `dsd`, `compilation`, `unplayed`
pub fn matches_smart_query(track: &Track, query: &str, now_ts: i64, live_plays: u32, live_last_played: Option<i64>) -> bool {
    let tokens = split_smart_tokens(query);
    if tokens.is_empty() {
        return true;
    }
    for raw in tokens {
        let (neg, tok) = if let Some(rest) = raw.strip_prefix('!') {
            (true, rest)
        } else {
            (false, raw.as_str())
        };
        if tok.is_empty() {
            continue;
        }
        let hit = eval_smart_clause(track, tok, now_ts, live_plays, live_last_played);
        if if neg { hit } else { !hit } {
            return false;
        }
    }
    true
}

fn split_smart_tokens(q: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in q.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn eval_smart_clause(track: &Track, tok: &str, now_ts: i64, live_plays: u32, live_last_played: Option<i64>) -> bool {
    let low = tok.to_ascii_lowercase();
    match low.as_str() {
        "hires" | "hi-res" => {
            return track.bits_per_sample >= 24 || track.sample_rate > 48_000 || track.format.is_dsd();
        }
        "dsd" => return track.format.is_dsd(),
        "compilation" => return track.compilation,
        "unplayed" => return live_plays == 0,
        _ => {}
    }

    // Check numeric comparison operators first
    for op in [">=", "<=", "==", "!=", ">", "<", "="] {
        if let Some((lhs, rhs)) = tok.split_once(op) {
            let field = lhs.trim().to_ascii_lowercase();
            let val_str = rhs.trim();
            if let Ok(rhs_num) = val_str.parse::<i64>() {
                let lhs_num = match field.as_str() {
                    "year" => track.year.map(|y| y as i64),
                    "bits" | "bit_depth" => Some(track.bits_per_sample as i64),
                    "rate" | "freq" | "sample_rate" => Some(track.sample_rate as i64),
                    "khz" => Some((track.sample_rate / 1000) as i64),
                    "channels" | "ch" => Some(track.channels as i64),
                    "rating" => track.rating.map(|r| r as i64),
                    "plays" | "play_count" => Some(live_plays as i64),
                    "duration_sec" | "duration" => Some((track.duration_ms / 1000) as i64),
                    "added_days" => Some(((now_ts - track.added_at).max(0)) / 86_400),
                    "stale_days" => live_last_played.map(|lp| ((now_ts - lp).max(0)) / 86_400),
                    _ => None,
                };
                if let Some(n) = lhs_num {
                    return match op {
                        ">=" => n >= rhs_num,
                        "<=" => n <= rhs_num,
                        "==" | "=" => n == rhs_num,
                        "!=" => n != rhs_num,
                        ">" => n > rhs_num,
                        "<" => n < rhs_num,
                        _ => false,
                    };
                }
                return false;
            }
        }
    }

    // Check text contains `field:value`
    if let Some((lhs, rhs)) = tok.split_once(':') {
        let field = lhs.trim().to_ascii_lowercase();
        let needle = rhs.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        return match field.as_str() {
            "genre" => track.genre.to_ascii_lowercase().contains(&needle)
                || track.genres.iter().any(|g| g.to_ascii_lowercase().contains(&needle)),
            "style" => track.style.to_ascii_lowercase().contains(&needle)
                || track.styles.iter().any(|s| s.to_ascii_lowercase().contains(&needle)),
            "artist" => track.artist.to_ascii_lowercase().contains(&needle)
                || track.artists.iter().any(|a| a.to_ascii_lowercase().contains(&needle)),
            "album_artist" | "albumartist" => track.album_artist.to_ascii_lowercase().contains(&needle)
                || track.album_artists.iter().any(|a| a.to_ascii_lowercase().contains(&needle)),
            "album" => track.album.to_ascii_lowercase().contains(&needle),
            "title" => track.title.to_ascii_lowercase().contains(&needle),
            "composer" => track.composer.to_ascii_lowercase().contains(&needle)
                || track.composers.iter().any(|c| c.to_ascii_lowercase().contains(&needle)),
            "conductor" => track.conductor.to_ascii_lowercase().contains(&needle),
            "orchestra" | "ensemble" => track.orchestra.to_ascii_lowercase().contains(&needle),
            "work" => track.work.to_ascii_lowercase().contains(&needle),
            "movement" => track.movement.to_ascii_lowercase().contains(&needle),
            "disc_subtitle" => track.disc_subtitle.to_ascii_lowercase().contains(&needle),
            "format" | "type" | "ext" => {
                track.format.ext().eq_ignore_ascii_case(&needle)
                    || track.format.display_type().to_ascii_lowercase().contains(&needle)
            }
            "path" | "folder" => track.path.to_ascii_lowercase().contains(&needle),
            other => track
                .extra_tags
                .get(other)
                .map(|vs| vs.iter().any(|v| v.to_ascii_lowercase().contains(&needle)))
                .unwrap_or(false),
        };
    }

    // Bare word: search across title, artist, album, genre
    track.title.to_ascii_lowercase().contains(&low)
        || track.artist.to_ascii_lowercase().contains(&low)
        || track.album.to_ascii_lowercase().contains(&low)
        || track.genre.to_ascii_lowercase().contains(&low)
}

pub fn is_control_point_allowed(allowed_list: &str, blocked_list: &str, user_agent: &str, ip: &str) -> bool {
    let ua_low = user_agent.to_ascii_lowercase();
    let matches_any = |text: &str| -> bool {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .any(|entry| {
                let el = entry.to_ascii_lowercase();
                ip == entry || ua_low.contains(&el)
            })
    };

    let has_allowed = allowed_list
        .lines()
        .map(str::trim)
        .any(|l| !l.is_empty() && !l.starts_with('#'));

    if has_allowed && !matches_any(allowed_list) {
        return false;
    }
    if matches_any(blocked_list) {
        return false;
    }
    true
}
