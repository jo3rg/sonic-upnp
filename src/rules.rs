use crate::model::Track;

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
            match line.to_ascii_lowercase().as_str() {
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
                _ => {}
            }
        }
    }
    policy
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
