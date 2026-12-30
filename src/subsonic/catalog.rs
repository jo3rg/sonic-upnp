//! Albums and artists with stable ids, derived from the tracks of one library snapshot.

use crate::model::Track;
use crate::scanner::stable_track_id;
use std::collections::HashMap;

#[derive(Debug)]
pub struct Album {
    pub id: u64,
    pub sort: String,
    /// Positions in the track list, in playing order.
    pub tracks: Vec<usize>,
}

#[derive(Debug)]
pub struct Artist {
    pub id: u64,
    pub name: String,
    pub sort: String,
    /// Positions in `Catalog::albums` where this is an album artist.
    pub albums: Vec<usize>,
    /// Albums where this artist only performs on some tracks.
    pub appears_on: Vec<usize>,
}

impl Artist {
    /// Guests without an album of their own would otherwise lead to an empty page.
    pub fn listed_albums(&self) -> &[usize] {
        if self.albums.is_empty() { &self.appears_on } else { &self.albums }
    }
}

#[derive(Debug, Default)]
pub struct Catalog {
    /// Sorted by name.
    pub albums: Vec<Album>,
    /// Sorted by name.
    pub artists: Vec<Artist>,
    album_by_id: HashMap<u64, usize>,
    artist_by_id: HashMap<u64, usize>,
}

pub fn artist_id(name: &str) -> u64 {
    stable_track_id(&format!("artist\0{name}"))
}

/// Same grouping as the UPnP side: album artist plus album title.
pub fn album_id(t: &Track) -> u64 {
    stable_track_id(&format!("album\0{}\0{}", t.album_artist, t.album))
}

fn sort_key(sort: &str, name: &str) -> String {
    (if sort.is_empty() { name } else { sort }).to_lowercase()
}

impl Catalog {
    pub fn build(tracks: &[Track]) -> Self {
        let mut albums: Vec<Album> = Vec::new();
        let mut by_id: HashMap<u64, usize> = HashMap::new();
        for (i, t) in tracks.iter().enumerate() {
            let id = album_id(t);
            let pos = *by_id.entry(id).or_insert_with(|| {
                albums.push(Album {
                    id,
                    sort: sort_key(&t.album_sort, &t.album),
                    tracks: Vec::new(),
                });
                albums.len() - 1
            });
            albums[pos].tracks.push(i);
        }
        for a in &mut albums {
            a.tracks.sort_by_key(|&i| {
                let t = &tracks[i];
                (t.disc_number.unwrap_or(1), t.track_number.unwrap_or(u32::MAX), i)
            });
        }
        albums.sort_by(|a, b| a.sort.cmp(&b.sort).then(a.id.cmp(&b.id)));

        let mut artists: Vec<Artist> = Vec::new();
        let mut artist_by_id: HashMap<u64, usize> = HashMap::new();
        for (pos, album) in albums.iter().enumerate() {
            for &i in &album.tracks {
                let t = &tracks[i];
                let own = t.album_artists.iter().chain([&t.album_artist]).map(|n| (n, true));
                let guest = t.artists.iter().chain([&t.artist]).map(|n| (n, false));
                for (name, is_own) in own.chain(guest).filter(|(n, _)| !n.is_empty()) {
                    let id = artist_id(name);
                    let slot = *artist_by_id.entry(id).or_insert_with(|| {
                        let sort = if *name == t.album_artist {
                            &t.album_artist_sort
                        } else if *name == t.artist {
                            &t.artist_sort
                        } else {
                            name
                        };
                        artists.push(Artist {
                            id,
                            name: name.clone(),
                            sort: sort_key(sort, name),
                            albums: Vec::new(),
                            appears_on: Vec::new(),
                        });
                        artists.len() - 1
                    });
                    // Albums are visited in order, so checking the last entry avoids duplicates.
                    let list = if is_own {
                        &mut artists[slot].albums
                    } else {
                        &mut artists[slot].appears_on
                    };
                    if list.last() != Some(&pos) {
                        list.push(pos);
                    }
                }
            }
        }
        artists.sort_by(|a, b| a.sort.cmp(&b.sort).then(a.id.cmp(&b.id)));

        Self {
            album_by_id: albums.iter().enumerate().map(|(i, a)| (a.id, i)).collect(),
            artist_by_id: artists.iter().enumerate().map(|(i, a)| (a.id, i)).collect(),
            albums,
            artists,
        }
    }

    pub fn album(&self, id: u64) -> Option<&Album> {
        self.album_by_id.get(&id).map(|&i| &self.albums[i])
    }

    pub fn artist(&self, id: u64) -> Option<&Artist> {
        self.artist_by_id.get(&id).map(|&i| &self.artists[i])
    }
}
