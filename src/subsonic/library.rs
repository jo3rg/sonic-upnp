//! Browsing, searching and playlist endpoints. Everything here answers from memory.

use super::Params;
use super::catalog::{Album, Artist, Catalog, album_id, artist_id};
use super::response::ApiError;
use crate::browse::smart_shuffle_tracks;
use crate::config::AppConfig;
use crate::index::LibraryIndex;
use crate::model::{Playlist, Track};
use crate::playlists::ManagedPlaylist;
use crate::radio::parse_user_radio_stations;
use crate::scanner::stable_track_id;
use crate::state::AppState;
use chrono::{DateTime, SecondsFormat, Utc};
use rand::seq::SliceRandom;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

type Reply = Result<Value, ApiError>;

const MUSIC_FOLDER: u32 = 1;
const MAX_LIST: usize = 500;

pub struct Library {
    state: Arc<AppState>,
    index: Arc<LibraryIndex>,
    cfg: AppConfig,
}

fn iso(ts: i64) -> Option<String> {
    DateTime::<Utc>::from_timestamp(ts, 0).map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn parse_id(id: &str, prefix: &str) -> Option<u64> {
    u64::from_str_radix(id.strip_prefix(prefix)?, 16).ok()
}

fn known_genre(g: &str) -> bool {
    !g.is_empty() && g != "[Unknown Genre]"
}

fn page<T>(items: impl Iterator<Item = T>, offset: usize, size: usize) -> Vec<T> {
    items.skip(offset).take(size).collect()
}

fn has_genre(t: &Track, genre: &str) -> bool {
    t.genre.eq_ignore_ascii_case(genre) || t.genres.iter().any(|g| g.eq_ignore_ascii_case(genre))
}

/// Index letter for an artist; accents are ignored and anything else is filed under `#`.
fn index_letter(sort: &str) -> char {
    let first = sort.chars().find(|c| c.is_alphanumeric()).unwrap_or('#');
    match first.to_uppercase().next().unwrap_or('#') {
        c if c.is_ascii_uppercase() => c,
        'À'..='Å' => 'A',
        'Ç' => 'C',
        'È'..='Ë' => 'E',
        'Ì'..='Ï' => 'I',
        'Ñ' => 'N',
        'Ò'..='Ö' | 'Ø' => 'O',
        'Ù'..='Ü' => 'U',
        _ => '#',
    }
}

/// All words have to occur somewhere. An empty query matches everything, which apps use to sync.
struct Query(Vec<String>);

impl Query {
    fn new(raw: &str) -> Self {
        let raw = raw.replace(['"', '*'], " ").to_lowercase();
        Self(raw.split_whitespace().map(str::to_string).collect())
    }

    fn matches(&self, fields: &[&str]) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let text = fields.join("\n").to_lowercase();
        self.0.iter().all(|w| text.contains(w))
    }
}

impl Library {
    pub fn new(state: Arc<AppState>, cfg: AppConfig) -> Self {
        let index = state.index.load_full();
        Self { state, index, cfg }
    }

    pub fn call(&self, endpoint: &str, p: &Params) -> Reply {
        match endpoint {
            "ping" => Ok(Value::Null),
            "getLicense" => Ok(json!({ "license": { "valid": true } })),
            "tokenInfo" => Ok(json!({ "tokenInfo": { "username": self.cfg.subsonic.username } })),
            "getUser" => self.user(p),
            "getMusicFolders" => Ok(json!({
                "musicFolders": { "musicFolder": [{ "id": MUSIC_FOLDER, "name": "Music" }] }
            })),
            "getIndexes" => Ok(json!({ "indexes": self.artist_index(true) })),
            "getArtists" => Ok(json!({ "artists": self.artist_index(false) })),
            "getMusicDirectory" => self.directory(p),
            "getArtist" => self.artist(p),
            "getAlbum" => self.album(p),
            "getSong" => Ok(json!({ "song": self.song(self.track(p.require("id")?)?) })),
            "getGenres" => Ok(self.genres()),
            "getAlbumList" => Ok(json!({ "albumList": { "album": self.album_list(p, true)? } })),
            "getAlbumList2" => Ok(json!({ "albumList2": { "album": self.album_list(p, false)? } })),
            "getRandomSongs" => Ok(self.random_songs(p)),
            "getSongsByGenre" => self.songs_by_genre(p),
            "getTopSongs" => self.top_songs(p),
            "getNowPlaying" => Ok(self.now_playing()),
            "search2" => Ok(json!({ "searchResult2": self.search(p, true)? })),
            "search3" => Ok(json!({ "searchResult3": self.search(p, false)? })),
            "getPlaylists" => Ok(self.playlists()),
            "getPlaylist" => Ok(json!({ "playlist": self.playlist_view(self.playlist(p.require("id")?)?, true) })),
            "createPlaylist" => self.create_playlist(p),
            "updatePlaylist" => self.update_playlist(p),
            "deletePlaylist" => self.delete_playlist(p),
            "getScanStatus" => Ok(self.scan_status()),
            "startScan" => {
                let state = self.state.clone();
                tokio::spawn(async move {
                    let _ = state.trigger_scan(false).await;
                });
                Ok(json!({ "scanStatus": { "scanning": true, "count": self.index.tracks.len() } }))
            }
            "getInternetRadioStations" => Ok(self.radio_stations()),
            // Nothing to report, but apps ask for these on their start and detail pages.
            "getStarred" => Ok(json!({ "starred": { "artist": [], "album": [], "song": [] } })),
            "getStarred2" => Ok(json!({ "starred2": { "artist": [], "album": [], "song": [] } })),
            "getArtistInfo" => Ok(json!({ "artistInfo": {} })),
            "getArtistInfo2" => Ok(json!({ "artistInfo2": {} })),
            "getAlbumInfo" | "getAlbumInfo2" => Ok(json!({ "albumInfo": {} })),
            "getSimilarSongs" => Ok(json!({ "similarSongs": { "song": [] } })),
            "getSimilarSongs2" => Ok(json!({ "similarSongs2": { "song": [] } })),
            "getLyrics" => Ok(json!({ "lyrics": { "value": "" } })),
            "getBookmarks" => Ok(json!({ "bookmarks": { "bookmark": [] } })),
            "getShares" => Ok(json!({ "shares": { "share": [] } })),
            "getPodcasts" => Ok(json!({ "podcasts": { "channel": [] } })),
            "getNewestPodcasts" => Ok(json!({ "newestPodcasts": { "episode": [] } })),
            "getVideos" => Ok(json!({ "videos": { "video": [] } })),
            "getPlayQueue" => Ok(Value::Null),
            "star" | "unstar" | "setRating" => {
                Err(ApiError::new(0, "Sonic UPnP does not store favourites or ratings yet"))
            }
            other => Err(ApiError::new(0, format!("Sonic UPnP does not support “{other}”"))),
        }
    }

    fn catalog(&self) -> &Catalog {
        self.index.catalog()
    }

    fn track(&self, id: &str) -> Result<&Track, ApiError> {
        let id = id.parse().map_err(|_| ApiError::not_found("Song"))?;
        self.index.get_track(id).ok_or_else(|| ApiError::not_found("Song"))
    }

    fn tracks_of<'a>(&'a self, album: &'a Album) -> impl Iterator<Item = &'a Track> {
        album.tracks.iter().map(|&i| &self.index.tracks[i])
    }

    fn plays(&self, t: &Track) -> (u32, Option<i64>) {
        match self.state.play_counters.get(t.id) {
            Some((count, last)) => (count, Some(last)),
            None => (t.play_count, t.last_played),
        }
    }

    // Views

    fn artist_ref(name: &str) -> Value {
        json!({ "id": format!("ar-{:x}", artist_id(name)), "name": name })
    }

    fn song(&self, t: &Track) -> Value {
        let (plays, played) = self.plays(t);
        let refs = |names: &[String]| names.iter().map(|n| Self::artist_ref(n)).collect::<Vec<_>>();
        let relative = self
            .cfg
            .media_folders
            .iter()
            .find_map(|r| Path::new(&t.path).strip_prefix(r).ok())
            .map_or_else(|| t.filename.clone(), |p| p.to_string_lossy().to_string());
        let db = |g: f32| (f64::from(g) * 100.0).round() / 100.0;
        let gain = (t.replaygain_track_gain.is_some() || t.replaygain_album_gain.is_some()).then(|| {
            json!({ "trackGain": t.replaygain_track_gain.map(db), "albumGain": t.replaygain_album_gain.map(db) })
        });
        let album = format!("al-{:x}", album_id(t));
        json!({
            "id": t.id.to_string(),
            "parent": album,
            "isDir": false,
            "isVideo": false,
            "type": "music",
            "mediaType": "song",
            "title": t.title,
            "sortName": t.title.to_lowercase(),
            "album": t.album,
            "albumId": album,
            "artist": t.artist,
            "artistId": format!("ar-{:x}", artist_id(&t.artist)),
            "artists": refs(&t.artists),
            "displayArtist": if t.artists.is_empty() { t.artist.clone() } else { t.artists.join(", ") },
            "albumArtists": refs(&t.album_artists),
            "displayAlbumArtist": t.album_artist,
            "displayComposer": (!t.composers.is_empty()).then(|| t.composers.join(", ")),
            "track": t.track_number,
            "discNumber": t.disc_number,
            "year": t.year,
            "genre": known_genre(&t.genre).then_some(&t.genre),
            "genres": genre_names(&t.genres),
            "coverArt": t.art_hash,
            "size": t.size,
            "contentType": t.format.mime_type(),
            "suffix": t.format.ext(),
            "duration": t.duration_ms / 1000,
            "bitRate": (t.bitrate_kbps > 0).then_some(t.bitrate_kbps),
            "bitDepth": (t.format.is_lossless() && t.bits_per_sample > 0).then_some(t.bits_per_sample),
            "samplingRate": t.sample_rate,
            "channelCount": t.channels,
            "path": relative,
            "playCount": plays,
            "played": played.and_then(iso),
            "created": iso(t.added_at),
            "replayGain": gain,
        })
    }

    fn songs<'a>(&self, tracks: impl IntoIterator<Item = &'a Track>) -> Vec<Value> {
        tracks.into_iter().map(|t| self.song(t)).collect()
    }

    fn album_added(&self, a: &Album) -> i64 {
        self.tracks_of(a).map(|t| t.added_at).max().unwrap_or(0)
    }

    fn album_view(&self, a: &Album) -> Value {
        let tracks: Vec<&Track> = self.tracks_of(a).collect();
        let first = tracks[0]; // an album exists only because of its tracks
        let mut genres: Vec<String> = Vec::new();
        for g in tracks.iter().flat_map(|t| &t.genres) {
            if !genres.contains(g) {
                genres.push(g.clone());
            }
        }
        let mut discs: BTreeMap<u32, &str> = BTreeMap::new();
        for t in &tracks {
            if !t.disc_subtitle.is_empty() {
                discs.insert(t.disc_number.unwrap_or(1), &t.disc_subtitle);
            }
        }
        json!({
            "id": format!("al-{:x}", a.id),
            "name": first.album,
            "sortName": a.sort,
            "artist": first.album_artist,
            "artistId": format!("ar-{:x}", artist_id(&first.album_artist)),
            "artists": first.album_artists.iter().map(|n| Self::artist_ref(n)).collect::<Vec<_>>(),
            "displayArtist": first.album_artist,
            "coverArt": tracks.iter().find_map(|t| t.art_hash.as_ref()),
            "songCount": tracks.len(),
            "duration": tracks.iter().map(|t| t.duration_ms).sum::<u64>() / 1000,
            "playCount": tracks.iter().map(|t| u64::from(self.plays(t).0)).sum::<u64>(),
            "played": tracks.iter().filter_map(|t| self.plays(t).1).max().and_then(iso),
            "created": iso(self.album_added(a)),
            "year": tracks.iter().find_map(|t| t.year),
            "genre": known_genre(&first.genre).then_some(&first.genre),
            "genres": genre_names(&genres),
            "isCompilation": tracks.iter().any(|t| t.compilation),
            "discTitles": discs.iter().map(|(d, s)| json!({ "disc": d, "title": s })).collect::<Vec<_>>(),
        })
    }

    /// Albums as folders, for apps that browse by directory.
    fn album_dir(&self, a: &Album) -> Value {
        let mut v = self.album_view(a);
        v["isDir"] = true.into();
        v["title"] = v["name"].clone();
        v["album"] = v["name"].clone();
        v["parent"] = v["artistId"].clone();
        for key in ["name", "songCount", "discTitles", "isCompilation"] {
            v.as_object_mut().expect("album object").remove(key);
        }
        v
    }

    fn artist_view(&self, a: &Artist) -> Value {
        json!({
            "id": format!("ar-{:x}", a.id),
            "name": a.name,
            "sortName": a.sort,
            "coverArt": format!("ar-{:x}", a.id),
            "albumCount": a.listed_albums().len(),
        })
    }

    // Browsing

    fn user(&self, p: &Params) -> Reply {
        let name = &self.cfg.subsonic.username;
        if p.get("username").is_some_and(|u| !u.eq_ignore_ascii_case(name)) {
            return Err(ApiError::new(50, "Only your own user can be read"));
        }
        Ok(json!({ "user": {
            "username": name,
            "scrobblingEnabled": true,
            "adminRole": false, "settingsRole": false, "downloadRole": true, "uploadRole": false,
            "playlistRole": true, "coverArtRole": false, "commentRole": false, "podcastRole": false,
            "streamRole": true, "jukeboxRole": false, "shareRole": false, "videoConversionRole": false,
            "folder": [MUSIC_FOLDER],
        }}))
    }

    fn artist_index(&self, directories: bool) -> Value {
        let mut groups: BTreeMap<char, Vec<Value>> = BTreeMap::new();
        for a in self.catalog().artists.iter().filter(|a| !a.albums.is_empty()) {
            let view = if directories {
                json!({ "id": format!("ar-{:x}", a.id), "name": a.name })
            } else {
                self.artist_view(a)
            };
            groups.entry(index_letter(&a.sort)).or_default().push(view);
        }
        let index: Vec<Value> = groups
            .into_iter()
            .map(|(letter, artists)| json!({ "name": letter.to_string(), "artist": artists }))
            .collect();
        let articles = self.cfg.sort_ignore_articles.replace([',', ';'], " ");
        let articles = articles.split_whitespace().collect::<Vec<_>>().join(" ");
        if directories {
            let modified = self.state.scan_status.lock().unwrap().last_scan_finished_at.clone();
            let modified = modified.and_then(|s| DateTime::parse_from_rfc3339(&s).ok());
            let modified = modified.map_or(0, |d| d.timestamp_millis());
            return json!({ "ignoredArticles": articles, "lastModified": modified, "index": index });
        }
        json!({ "ignoredArticles": articles, "index": index })
    }

    fn find_artist(&self, id: &str) -> Result<&Artist, ApiError> {
        parse_id(id, "ar-")
            .and_then(|id| self.catalog().artist(id))
            .ok_or_else(|| ApiError::not_found("Artist"))
    }

    fn find_album(&self, id: &str) -> Result<&Album, ApiError> {
        parse_id(id, "al-")
            .and_then(|id| self.catalog().album(id))
            .ok_or_else(|| ApiError::not_found("Album"))
    }

    fn artist(&self, p: &Params) -> Reply {
        let a = self.find_artist(p.require("id")?)?;
        let mut view = self.artist_view(a);
        let albums = a.listed_albums().iter().map(|&i| self.album_view(&self.catalog().albums[i]));
        view["album"] = albums.collect();
        Ok(json!({ "artist": view }))
    }

    fn album(&self, p: &Params) -> Reply {
        let a = self.find_album(p.require("id")?)?;
        let mut view = self.album_view(a);
        view["song"] = self.songs(self.tracks_of(a)).into();
        Ok(json!({ "album": view }))
    }

    fn directory(&self, p: &Params) -> Reply {
        let id = p.require("id")?;
        let dir = if id == MUSIC_FOLDER.to_string() {
            let artists = self.catalog().artists.iter().filter(|a| !a.albums.is_empty());
            let child: Vec<Value> = artists
                .map(|a| json!({ "id": format!("ar-{:x}", a.id), "parent": id, "isDir": true, "title": a.name }))
                .collect();
            json!({ "id": id, "name": "Music", "child": child })
        } else if id.starts_with("ar-") {
            let a = self.find_artist(id)?;
            let albums = a.listed_albums().iter().map(|&i| self.album_dir(&self.catalog().albums[i]));
            json!({ "id": id, "parent": MUSIC_FOLDER.to_string(), "name": a.name, "child": albums.collect::<Vec<_>>() })
        } else {
            let a = self.find_album(id)?;
            let view = self.album_view(a);
            json!({ "id": id, "parent": view["artistId"], "name": view["name"], "child": self.songs(self.tracks_of(a)) })
        };
        Ok(json!({ "directory": dir }))
    }

    fn genres(&self) -> Value {
        let mut genres: BTreeMap<&str, (usize, HashSet<u64>)> = BTreeMap::new();
        for t in self.index.tracks.iter() {
            for g in t.genres.iter().filter(|g| known_genre(g)) {
                let e = genres.entry(g).or_default();
                e.0 += 1;
                e.1.insert(album_id(t));
            }
        }
        let list: Vec<Value> = genres
            .into_iter()
            .map(|(g, (songs, albums))| json!({ "value": g, "songCount": songs, "albumCount": albums.len() }))
            .collect();
        json!({ "genres": { "genre": list } })
    }

    // Lists

    fn album_list(&self, p: &Params, directories: bool) -> Result<Vec<Value>, ApiError> {
        let size = p.number("size").unwrap_or(10).min(MAX_LIST);
        let offset = p.number("offset").unwrap_or(0);
        let mut albums: Vec<&Album> = self.catalog().albums.iter().collect();
        let year = |a: &Album| self.tracks_of(a).find_map(|t| t.year);
        match p.require("type")? {
            "alphabeticalByName" => {}
            "alphabeticalByArtist" => albums.sort_by_cached_key(|a| {
                let t = &self.index.tracks[a.tracks[0]];
                let artist = self.catalog().artist(artist_id(&t.album_artist));
                (artist.map(|a| a.sort.clone()), a.sort.clone())
            }),
            "random" => albums.shuffle(&mut rand::thread_rng()),
            "newest" => albums.sort_by_cached_key(|a| std::cmp::Reverse(self.album_added(a))),
            "frequent" => {
                let plays = |a: &Album| self.tracks_of(a).map(|t| u64::from(self.plays(t).0)).sum::<u64>();
                albums.retain(|a| plays(a) > 0);
                albums.sort_by_cached_key(|a| std::cmp::Reverse(plays(a)));
            }
            "recent" => {
                let last = |a: &Album| self.tracks_of(a).filter_map(|t| self.plays(t).1).max();
                albums.retain(|a| last(a).is_some());
                albums.sort_by_cached_key(|a| std::cmp::Reverse(last(a)));
            }
            "byYear" => {
                let bound = |name| {
                    p.require(name)?.parse::<i32>().map_err(|_| ApiError::missing(name))
                };
                let (from, to) = (bound("fromYear")?, bound("toYear")?);
                albums.retain(|a| year(a).is_some_and(|y| (from.min(to)..=from.max(to)).contains(&y)));
                albums.sort_by_cached_key(|a| year(a));
                if from > to {
                    albums.reverse();
                }
            }
            "byGenre" => {
                let genre = p.require("genre")?;
                albums.retain(|a| self.tracks_of(a).any(|t| has_genre(t, genre)));
            }
            "starred" | "highest" => albums.clear(),
            other => return Err(ApiError::new(0, format!("Unknown album list type “{other}”"))),
        }
        let view = |a: &Album| if directories { self.album_dir(a) } else { self.album_view(a) };
        Ok(page(albums.into_iter().map(view), offset, size))
    }

    fn random_songs(&self, p: &Params) -> Value {
        let size = p.number("size").unwrap_or(10).min(MAX_LIST);
        let (from, to) = (p.number::<i32>("fromYear"), p.number::<i32>("toYear"));
        let pool = self.index.tracks.iter().filter(|t| {
            p.get("genre").is_none_or(|g| has_genre(t, g))
                && from.is_none_or(|y| t.year.is_some_and(|ty| ty >= y))
                && to.is_none_or(|y| t.year.is_some_and(|ty| ty <= y))
        });
        let picked = smart_shuffle_tracks(pool.collect(), &self.state.play_counters, &self.cfg, size);
        json!({ "randomSongs": { "song": self.songs(picked) } })
    }

    fn songs_by_genre(&self, p: &Params) -> Reply {
        let genre = p.require("genre")?;
        let count = p.number("count").unwrap_or(10).min(MAX_LIST);
        let hits = self.index.tracks.iter().filter(|t| has_genre(t, genre));
        let hits = page(hits, p.number("offset").unwrap_or(0), count);
        Ok(json!({ "songsByGenre": { "song": self.songs(hits) } }))
    }

    /// Most played here; there is no external chart behind it.
    fn top_songs(&self, p: &Params) -> Reply {
        let artist = p.require("artist")?;
        let count = p.number("count").unwrap_or(50).min(MAX_LIST);
        let is_by = |t: &&Track| t.artist == artist || t.artists.iter().any(|a| a == artist);
        let mut hits: Vec<&Track> =
            self.index.tracks.iter().filter(is_by).filter(|t| self.plays(t).0 > 0).collect();
        hits.sort_by_cached_key(|t| std::cmp::Reverse(self.plays(t).0));
        hits.truncate(count);
        Ok(json!({ "topSongs": { "song": self.songs(hits) } }))
    }

    fn now_playing(&self) -> Value {
        let sessions = self.state.shared.playback.sessions();
        let playing = sessions
            .iter()
            .filter(|s| s.state != "preloading" && s.elapsed_ms < s.track.duration_ms);
        let entries: Vec<Value> = playing
            .enumerate()
            .filter_map(|(i, s)| {
                let mut v = self.song(self.index.get_track(s.track.id)?);
                v["username"] = self.cfg.subsonic.username.as_str().into();
                v["minutesAgo"] = (s.elapsed_ms / 60_000).into();
                v["playerId"] = (i + 1).into();
                v["playerName"] = s.user_agent.as_str().into();
                Some(v)
            })
            .collect();
        json!({ "nowPlaying": { "entry": entries } })
    }

    fn search(&self, p: &Params, directories: bool) -> Reply {
        let q = Query::new(p.require("query")?);
        let range = |kind: &str| {
            let size = p.number(&format!("{kind}Count")).unwrap_or(20);
            (p.number(&format!("{kind}Offset")).unwrap_or(0), size)
        };
        let cat = self.catalog();
        let (offset, size) = range("artist");
        let artists = cat.artists.iter().filter(|a| {
            (!q.0.is_empty() || !a.albums.is_empty()) && q.matches(&[&a.name])
        });
        let artists = page(artists.map(|a| self.artist_view(a)), offset, size);
        let (offset, size) = range("album");
        let albums = cat.albums.iter().filter(|a| {
            let t = &self.index.tracks[a.tracks[0]];
            q.matches(&[&t.album, &t.album_artist])
        });
        let view = |a: &Album| if directories { self.album_dir(a) } else { self.album_view(a) };
        let albums = page(albums.map(view), offset, size);
        let (offset, size) = range("song");
        let songs = self.index.tracks.iter().filter(|t| {
            q.matches(&[&t.title, &t.artist, &t.album, &t.album_artist])
        });
        let songs = self.songs(page(songs, offset, size));
        Ok(json!({ "artist": artists, "album": albums, "song": songs }))
    }

    fn scan_status(&self) -> Value {
        let scanning = self.state.scan_status.lock().unwrap().scanning;
        json!({ "scanStatus": { "scanning": scanning, "count": self.index.tracks.len() } })
    }

    fn radio_stations(&self) -> Value {
        let stations = parse_user_radio_stations(&self.cfg.user_radio_stations);
        let stations: Vec<Value> = stations
            .iter()
            .map(|s| json!({ "id": format!("ra-{:x}", stable_track_id(&s.url)), "name": s.name, "streamUrl": s.url }))
            .collect();
        json!({ "internetRadioStations": { "internetRadioStation": stations } })
    }

    // Playlists

    fn playlist(&self, id: &str) -> Result<&Playlist, ApiError> {
        let id = parse_id(id, "pl-");
        let hit = self.index.playlists.iter().find(|p| Some(stable_track_id(&p.path)) == id);
        hit.ok_or_else(|| ApiError::not_found("Playlist"))
    }

    fn playlist_view(&self, p: &Playlist, with_entries: bool) -> Value {
        let tracks: Vec<&Track> =
            p.track_ids.iter().filter_map(|id| self.index.get_track(*id)).collect();
        let managed = self.state.is_managed_playlist(p);
        let details = managed.then(|| ManagedPlaylist::read(Path::new(&p.path)).ok()).flatten();
        let changed = std::fs::metadata(&p.path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let id = format!("pl-{:x}", stable_track_id(&p.path));
        json!({
            "id": id,
            "name": p.name,
            "comment": details.as_ref().filter(|d| !d.comment.is_empty()).map(|d| &d.comment),
            "owner": self.cfg.subsonic.username,
            "public": false,
            "readonly": !managed,
            "songCount": tracks.len(),
            "duration": tracks.iter().map(|t| t.duration_ms).sum::<u64>() / 1000,
            "created": iso(details.map_or(changed, |d| d.created)),
            "changed": iso(changed),
            "coverArt": tracks.iter().find_map(|t| t.art_hash.as_ref()),
            "entry": with_entries.then(|| self.songs(tracks)),
        })
    }

    fn playlists(&self) -> Value {
        let list: Vec<Value> =
            self.index.playlists.iter().map(|p| self.playlist_view(p, false)).collect();
        json!({ "playlists": { "playlist": list } })
    }

    fn paths_for<'a>(&self, ids: impl Iterator<Item = &'a str>) -> Result<Vec<String>, ApiError> {
        ids.map(|id| self.track(id).map(|t| t.path.clone())).collect()
    }

    fn create_playlist(&self, p: &Params) -> Reply {
        let paths = self.paths_for(p.all("songId"))?;
        let name = p.get("name").map(str::trim).filter(|n| !n.is_empty());
        let id = if let Some(id) = p.get("playlistId") {
            self.edit(id, |list, _| {
                list.paths = paths;
                if let Some(n) = name {
                    list.name = n.to_string();
                }
            })?;
            id.to_string()
        } else {
            let name = name.ok_or_else(|| ApiError::missing("name"))?;
            let file = self
                .state
                .create_playlist(name, |list, _| list.paths = paths)
                .map_err(|e| ApiError::new(0, format!("{e:#}")))?;
            format!("pl-{:x}", stable_track_id(&file))
        };
        // Answer from the index that already contains the change.
        let now = Library::new(self.state.clone(), self.cfg.clone());
        Ok(json!({ "playlist": now.playlist_view(now.playlist(&id)?, true) }))
    }

    fn update_playlist(&self, p: &Params) -> Reply {
        let added = self.paths_for(p.all("songIdToAdd"))?;
        let removed: Vec<usize> =
            p.all("songIndexToRemove").filter_map(|i| i.parse().ok()).collect();
        self.edit(p.require("playlistId")?, |list, index| {
            if let Some(n) = p.get("name").map(str::trim).filter(|n| !n.is_empty()) {
                list.name = n.to_string();
            }
            if let Some(c) = p.get("comment") {
                list.comment = c.to_string();
            }
            list.remove_visible(&removed, index);
            list.paths.extend(added);
        })?;
        Ok(Value::Null)
    }

    fn edit(
        &self,
        id: &str,
        change: impl FnOnce(&mut ManagedPlaylist, &LibraryIndex),
    ) -> Result<(), ApiError> {
        let result = self.state.edit_playlist(self.playlist(id)?, change);
        result.map_err(|e| ApiError::new(50, format!("{e:#}")))
    }

    fn delete_playlist(&self, p: &Params) -> Reply {
        let list = self.playlist(p.require("id")?)?;
        let result = self.state.delete_playlist(list);
        result.map(|()| Value::Null).map_err(|e| ApiError::new(50, format!("{e:#}")))
    }

    /// Cover art ids are artwork keys, but apps may also pass the id of the thing itself.
    pub fn artwork_key(&self, id: &str) -> Option<String> {
        let album_art = |a: &Album| self.tracks_of(a).find_map(|t| t.art_hash.clone());
        if id.contains('.') {
            Some(id.to_string())
        } else if id.starts_with("al-") {
            album_art(self.find_album(id).ok()?)
        } else if id.starts_with("ar-") {
            let albums = self.find_artist(id).ok()?.listed_albums();
            albums.iter().find_map(|&i| album_art(&self.catalog().albums[i]))
        } else if id.starts_with("pl-") {
            let ids = &self.playlist(id).ok()?.track_ids;
            ids.iter().find_map(|id| self.index.get_track(*id)?.art_hash.clone())
        } else {
            self.track(id).ok()?.art_hash.clone()
        }
    }
}

fn genre_names(genres: &[String]) -> Vec<Value> {
    genres.iter().filter(|g| known_genre(g)).map(|g| json!({ "name": g })).collect()
}
