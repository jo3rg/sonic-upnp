//! Live stream tracking and per-client listening sessions.
//!
//! A DLNA server only sees HTTP requests, never the renderer's play/pause state. Playback is
//! therefore inferred from two signals: wall time since the client requested the track, and how
//! much of the file was really delivered. A track counts as listened only when both agree, so a
//! listener who stops early, or a renderer that merely preloads the next track, is not scrobbled.

use crate::model::Track;
use crate::transcode::OutputFormat;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, ReadBuf};

/// A session must look like real listening for this long before "started" is reported.
const SETTLE_MS: i64 = 3_000;
/// Last.fm and ListenBrainz both ask clients not to submit tracks of 30 s or less.
const MIN_SCROBBLE_DURATION_MS: i64 = 30_000;
const MAX_SCROBBLE_THRESHOLD_MS: i64 = 240_000;
const IDLE_AFTER_CLOSE_MS: i64 = 120_000;
const IDLE_AFTER_END_MS: i64 = 30_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackInfo {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_number: Option<u32>,
    pub duration_ms: u64,
}

impl From<&Track> for TrackInfo {
    fn from(t: &Track) -> Self {
        Self {
            id: t.id,
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            album_artist: t.album_artist.clone(),
            track_number: t.track_number,
            duration_ms: t.duration_ms,
        }
    }
}

/// How the served audio relates to the source file, as decided by the streaming pipeline.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StreamFormat {
    pub source: OutputFormat,
    pub output: OutputFormat,
    /// `direct`, `dop` or `transcode`
    pub processing: &'static str,
    pub gain_db: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct StreamRequest {
    pub client_ip: String,
    pub user_agent: String,
    pub track: TrackInfo,
    pub format: StreamFormat,
    /// Size of the whole representation; unknown for live transcodes.
    pub total_bytes: Option<u64>,
    /// Bytes this particular response will carry; unknown for live transcodes.
    pub response_bytes: Option<u64>,
    pub range_start: u64,
    /// The app reports plays itself, so delivery must not be turned into events as well.
    pub self_reporting: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackEvent {
    Started {
        client_ip: String,
        user_agent: String,
        track: TrackInfo,
        started_at: i64,
    },
    Listened {
        client_ip: String,
        user_agent: String,
        track: TrackInfo,
        started_at: i64,
    },
}

#[derive(Debug, Default)]
struct StreamCounter {
    bytes: AtomicU64,
    eof: AtomicBool,
}

#[derive(Debug)]
struct OpenStream {
    id: u64,
    counter: Arc<StreamCounter>,
}

#[derive(Debug)]
struct Session {
    user_agent: String,
    track: TrackInfo,
    format: StreamFormat,
    total_bytes: Option<u64>,
    started_ms: i64,
    closed_ms: i64,
    closed_bytes: u64,
    fully_sent: bool,
    open: Vec<OpenStream>,
    announced: bool,
    listened: bool,
    self_reporting: bool,
}

impl Session {
    fn new(req: &StreamRequest, now: i64) -> Self {
        Self {
            user_agent: req.user_agent.clone(),
            track: req.track.clone(),
            format: req.format.clone(),
            total_bytes: req.total_bytes,
            started_ms: now,
            closed_ms: now,
            closed_bytes: 0,
            fully_sent: false,
            open: Vec::new(),
            announced: false,
            listened: false,
            self_reporting: req.self_reporting,
        }
    }

    fn duration_ms(&self) -> i64 {
        self.track.duration_ms.min(i64::MAX as u64) as i64
    }

    fn bytes(&self) -> u64 {
        self.open
            .iter()
            .map(|s| s.counter.bytes.load(Ordering::Relaxed))
            .fold(self.closed_bytes, u64::saturating_add)
    }

    fn is_fully_sent(&self) -> bool {
        self.fully_sent || self.total_bytes.is_some_and(|t| t > 0 && self.bytes() >= t)
    }

    /// Upper bound on how much the client can have heard so far.
    fn listened_ms(&self, now: i64) -> i64 {
        let elapsed = (now - self.started_ms).max(0);
        let duration = self.duration_ms();
        let deliverable = if self.is_fully_sent() {
            duration
        } else if let Some(total) = self.total_bytes.filter(|t| *t > 0) {
            (self.bytes() as u128 * duration as u128 / total as u128) as i64
        } else if self.open.is_empty() {
            self.closed_ms - self.started_ms
        } else {
            elapsed
        };
        elapsed.min(deliverable)
    }

    fn threshold_ms(&self) -> Option<i64> {
        let duration = self.duration_ms();
        (duration > MIN_SCROBBLE_DURATION_MS)
            .then(|| (duration / 2).min(MAX_SCROBBLE_THRESHOLD_MS))
    }

    fn settle(&mut self, client_ip: &str, now: i64, out: &mut Vec<PlaybackEvent>) {
        if self.self_reporting {
            return;
        }
        let heard = self.listened_ms(now);
        if !self.announced && heard >= SETTLE_MS {
            self.announced = true;
            out.push(PlaybackEvent::Started {
                client_ip: client_ip.to_string(),
                user_agent: self.user_agent.clone(),
                track: self.track.clone(),
                started_at: self.started_ms / 1000,
            });
        }
        if !self.listened && self.threshold_ms().is_some_and(|t| heard >= t) {
            self.listened = true;
            out.push(PlaybackEvent::Listened {
                client_ip: client_ip.to_string(),
                user_agent: self.user_agent.clone(),
                track: self.track.clone(),
                started_at: self.started_ms / 1000,
            });
        }
    }

    fn expired(&self, now: i64) -> bool {
        if !self.open.is_empty() {
            return false;
        }
        if self.is_fully_sent() {
            now > (self.started_ms + self.duration_ms()).max(self.closed_ms) + IDLE_AFTER_END_MS
        } else {
            now > self.closed_ms + IDLE_AFTER_CLOSE_MS
        }
    }

    fn view(&self, client_ip: &str, now: i64, preloading: bool) -> SessionView {
        SessionView {
            client_ip: client_ip.to_string(),
            user_agent: self.user_agent.clone(),
            track: self.track.clone(),
            format: self.format.clone(),
            state: if preloading {
                "preloading"
            } else if !self.open.is_empty() {
                "streaming"
            } else if self.is_fully_sent() {
                "sent"
            } else {
                "closed"
            },
            connections: self.open.len(),
            started_at: self.started_ms / 1000,
            elapsed_ms: (now - self.started_ms).max(0) as u64,
            bytes_sent: self.bytes(),
            total_bytes: self.total_bytes,
            listened: self.listened,
            self_reporting: self.self_reporting,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub client_ip: String,
    pub user_agent: String,
    pub track: TrackInfo,
    pub format: StreamFormat,
    /// `streaming`, `sent` (whole file delivered), `closed` (client disconnected early) or
    /// `preloading` (requested while the previous track is still being sent)
    pub state: &'static str,
    pub connections: usize,
    pub started_at: i64,
    pub elapsed_ms: u64,
    pub bytes_sent: u64,
    pub total_bytes: Option<u64>,
    pub listened: bool,
    pub self_reporting: bool,
}

#[derive(Debug)]
struct ClientSessions {
    current: Session,
    pending: Option<Session>,
}

impl ClientSessions {
    fn promote_pending(&mut self, ip: &str, now: i64, out: &mut Vec<PlaybackEvent>) {
        if let Some(mut next) = self.pending.take() {
            self.current.settle(ip, now, out);
            next.started_ms = now;
            self.current = next;
        }
    }
}

/// A phone can run a Subsonic app and a UPnP player at once, so the two never share a session.
type ClientKey = (String, bool);

#[derive(Debug, Default)]
struct Inner {
    clients: HashMap<ClientKey, ClientSessions>,
    outbox: Vec<PlaybackEvent>,
    next_id: u64,
}

#[derive(Debug, Default)]
pub struct PlaybackTracker {
    inner: Mutex<Inner>,
}

impl PlaybackTracker {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Register a response body; the returned guard counts bytes and ends the stream on drop.
    pub fn open(self: &Arc<Self>, req: StreamRequest) -> StreamGuard {
        self.open_at(req, Utc::now().timestamp_millis())
    }

    fn open_at(self: &Arc<Self>, req: StreamRequest, now: i64) -> StreamGuard {
        let counter = Arc::new(StreamCounter::default());
        let mut guard = self.lock();
        let inner = &mut *guard;
        inner.next_id += 1;
        let id = inner.next_id;
        let ip = req.client_ip.as_str();

        let key: ClientKey = (req.client_ip.clone(), req.self_reporting);
        if !inner.clients.contains_key(&key) {
            inner.clients.insert(
                key.clone(),
                ClientSessions {
                    current: Session::new(&req, now),
                    pending: None,
                },
            );
        }
        let client = inner.clients.get_mut(&key).expect("client inserted above");
        let session = if client.current.track.id == req.track.id {
            // Repeat-one: the same track from the top once the previous pass has run its length.
            let cur = &client.current;
            let replay = req.range_start == 0
                && cur.duration_ms() > 0
                && now - cur.started_ms + 10_000 >= cur.duration_ms();
            if replay {
                client.current.settle(ip, now, &mut inner.outbox);
                client.current = Session::new(&req, now);
            }
            &mut client.current
        } else if client.pending.as_ref().is_some_and(|p| p.track.id == req.track.id) {
            client.pending.as_mut().expect("checked above")
        } else if client.current.open.is_empty() {
            client.current.settle(ip, now, &mut inner.outbox);
            client.pending = None;
            client.current = Session::new(&req, now);
            &mut client.current
        } else {
            client.pending.insert(Session::new(&req, now))
        };
        session.format = req.format;
        session.total_bytes = req.total_bytes;
        session.open.push(OpenStream {
            id,
            counter: counter.clone(),
        });

        StreamGuard {
            tracker: self.clone(),
            client: key,
            id,
            response_bytes: req.response_bytes,
            counter,
        }
    }

    fn close_at(
        &self,
        key: &ClientKey,
        id: u64,
        counter: &StreamCounter,
        response_bytes: Option<u64>,
        now: i64,
    ) {
        let mut guard = self.lock();
        let inner = &mut *guard;
        let Some(client) = inner.clients.get_mut(key) else {
            return;
        };
        let ip = key.0.as_str();
        let bytes = counter.bytes.load(Ordering::Relaxed);
        let finished = match response_bytes {
            Some(expected) => bytes >= expected,
            None => bytes > 0 && counter.eof.load(Ordering::Relaxed),
        };
        let close = |s: &mut Session| {
            let Some(pos) = s.open.iter().position(|o| o.id == id) else {
                return false;
            };
            s.open.swap_remove(pos);
            s.closed_bytes = s.closed_bytes.saturating_add(bytes);
            s.closed_ms = now;
            s.fully_sent |= finished && s.total_bytes.is_none();
            true
        };
        if close(&mut client.current) {
            // The client dropped this track while already fetching another one: it was skipped.
            if !finished && client.current.open.is_empty() && !client.current.is_fully_sent() {
                client.promote_pending(ip, now, &mut inner.outbox);
            }
        } else if let Some(p) = client.pending.as_mut() {
            close(p);
        }
    }

    /// Advance all sessions and return what happened since the last call.
    pub fn tick(&self) -> Vec<PlaybackEvent> {
        self.tick_at(Utc::now().timestamp_millis())
    }

    fn tick_at(&self, now: i64) -> Vec<PlaybackEvent> {
        let mut guard = self.lock();
        let inner = &mut *guard;
        for ((ip, _), client) in inner.clients.iter_mut() {
            client.current.settle(ip, now, &mut inner.outbox);
            let ended = now >= client.current.started_ms + client.current.duration_ms();
            if client.pending.is_some() && ended {
                client.promote_pending(ip, now, &mut inner.outbox);
            }
        }
        inner
            .clients
            .retain(|_, c| c.pending.is_some() || !c.current.expired(now));
        std::mem::take(&mut inner.outbox)
    }

    pub fn sessions(&self) -> Vec<SessionView> {
        let now = Utc::now().timestamp_millis();
        let inner = self.lock();
        let mut out = Vec::new();
        for ((ip, _), c) in &inner.clients {
            out.push(c.current.view(ip, now, false));
            if let Some(p) = &c.pending {
                out.push(p.view(ip, now, true));
            }
        }
        out.sort_by(|a, b| {
            (a.client_ip.as_str(), a.state == "preloading")
                .cmp(&(b.client_ip.as_str(), b.state == "preloading"))
        });
        out
    }
}

/// Keeps a stream registered for as long as its response body is alive.
#[derive(Debug)]
pub struct StreamGuard {
    tracker: Arc<PlaybackTracker>,
    client: ClientKey,
    id: u64,
    response_bytes: Option<u64>,
    counter: Arc<StreamCounter>,
}

impl StreamGuard {
    pub fn wrap<R: AsyncRead + Unpin>(self, inner: R) -> TrackedReader<R> {
        TrackedReader { inner, guard: self }
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.tracker.close_at(
            &self.client,
            self.id,
            &self.counter,
            self.response_bytes,
            Utc::now().timestamp_millis(),
        );
    }
}

/// Pass-through reader that counts bytes handed to the HTTP layer.
#[derive(Debug)]
pub struct TrackedReader<R> {
    inner: R,
    guard: StreamGuard,
}

impl<R: AsyncRead + Unpin> AsyncRead for TrackedReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let wanted = buf.remaining() > 0;
        let res = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let n = (buf.filled().len() - before) as u64;
            if n > 0 {
                self.guard.counter.bytes.fetch_add(n, Ordering::Relaxed);
            } else if wanted {
                self.guard.counter.eof.store(true, Ordering::Relaxed);
            }
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;

    fn req(id: u64, minutes: i64, total: Option<u64>) -> StreamRequest {
        let fmt = OutputFormat {
            codec: "FLAC".into(),
            bits: Some(16),
            sample_rate: 44_100,
            channels: 2,
        };
        StreamRequest {
            client_ip: "10.0.0.5".into(),
            user_agent: "WiiM".into(),
            track: TrackInfo {
                id,
                title: format!("T{id}"),
                artist: "A".into(),
                album: "L".into(),
                album_artist: "A".into(),
                track_number: None,
                duration_ms: (minutes * MIN) as u64,
            },
            format: StreamFormat {
                source: fmt.clone(),
                output: fmt,
                processing: "direct",
                gain_db: None,
            },
            total_bytes: total,
            response_bytes: total,
            range_start: 0,
            self_reporting: false,
        }
    }

    fn send(g: &StreamGuard, n: u64) {
        g.counter.bytes.fetch_add(n, Ordering::Relaxed);
    }

    /// End a stream at a chosen time instead of the wall clock used by `Drop`.
    fn close(t: &PlaybackTracker, g: StreamGuard, now: i64) {
        t.close_at(&g.client, g.id, &g.counter, g.response_bytes, now);
    }

    fn listened(ev: &[PlaybackEvent]) -> Vec<u64> {
        ev.iter()
            .filter_map(|e| match e {
                PlaybackEvent::Listened { track, .. } => Some(track.id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn full_play_reports_started_then_listened_once() {
        let t = Arc::new(PlaybackTracker::default());
        let g = t.open_at(req(1, 4, Some(1000)), 0);
        send(&g, 1000);
        close(&t, g, 5_000); // renderer buffered the whole file up front
        assert!(matches!(t.tick_at(5_000)[..], [PlaybackEvent::Started { .. }]));
        assert!(t.tick_at(2 * MIN - 1).is_empty());
        assert_eq!(listened(&t.tick_at(2 * MIN)), [1]);
        assert!(t.tick_at(3 * MIN).is_empty());
    }

    #[test]
    fn threshold_is_capped_at_four_minutes_and_short_tracks_never_count() {
        let t = Arc::new(PlaybackTracker::default());
        let g = t.open_at(req(1, 60, Some(1000)), 0);
        send(&g, 1000);
        assert_eq!(listened(&t.tick_at(4 * MIN)), [1]);
        let mut short = req(2, 1, Some(10));
        short.track.duration_ms = 30_000;
        short.client_ip = "10.0.0.6".into();
        let g2 = t.open_at(short, 0);
        send(&g2, 10);
        assert!(listened(&t.tick_at(30_000)).is_empty());
        drop((g, g2));
    }

    #[test]
    fn stopping_early_does_not_count_even_after_time_passes() {
        let t = Arc::new(PlaybackTracker::default());
        let g = t.open_at(req(1, 4, Some(1000)), 0);
        send(&g, 200);
        close(&t, g, 20_000);
        for m in 1..6 {
            assert!(listened(&t.tick_at(m * MIN)).is_empty());
        }
        assert!(t.lock().clients.is_empty(), "idle session must expire");
    }

    #[test]
    fn skip_while_streaming_switches_to_the_new_track() {
        let t = Arc::new(PlaybackTracker::default());
        let a = t.open_at(req(1, 4, Some(1000)), 0);
        send(&a, 300);
        let b = t.open_at(req(2, 4, Some(1000)), 20_000);
        close(&t, a, 20_100);
        send(&b, 1000);
        assert!(listened(&t.tick_at(2 * MIN + 20_000)).is_empty());
        assert_eq!(listened(&t.tick_at(2 * MIN + 20_100)), [2]);
        close(&t, b, 3 * MIN);
    }

    #[test]
    fn gapless_preload_keeps_current_track_and_starts_next_when_it_ends() {
        let t = Arc::new(PlaybackTracker::default());
        let a = t.open_at(req(1, 4, Some(1000)), 0);
        send(&a, 900);
        let b = t.open_at(req(2, 4, Some(1000)), MIN); // aggressive preload
        send(&b, 1000);
        assert_eq!(t.sessions()[1].state, "preloading");
        send(&a, 100);
        close(&t, a, MIN + 500);
        assert_eq!(listened(&t.tick_at(2 * MIN)), [1]);
        assert!(listened(&t.tick_at(4 * MIN)).is_empty());
        assert!(listened(&t.tick_at(6 * MIN - 1)).is_empty());
        assert_eq!(listened(&t.tick_at(6 * MIN)), [2]);
        close(&t, b, 6 * MIN);
    }

    #[test]
    fn ranged_reconnects_are_one_listen_and_repeat_one_is_two() {
        let t = Arc::new(PlaybackTracker::default());
        let a = t.open_at(req(1, 4, Some(1000)), 0);
        send(&a, 500);
        close(&t, a, MIN);
        let mut again = req(1, 4, Some(1000));
        again.range_start = 500;
        again.response_bytes = Some(500);
        let a2 = t.open_at(again, MIN + 1000);
        send(&a2, 500);
        close(&t, a2, 2 * MIN);
        assert_eq!(listened(&t.tick_at(2 * MIN)), [1]);
        let a3 = t.open_at(req(1, 4, Some(1000)), 4 * MIN);
        send(&a3, 1000);
        assert_eq!(listened(&t.tick_at(6 * MIN)), [1]);
        close(&t, a3, 6 * MIN);
    }

    #[test]
    fn self_reporting_apps_are_listed_but_never_counted_from_delivery() {
        let t = Arc::new(PlaybackTracker::default());
        let mut app = req(1, 4, Some(1000));
        app.self_reporting = true;
        let a = t.open_at(app, 0);
        let upnp = t.open_at(req(2, 4, Some(1000)), 0); // same device, other protocol
        send(&a, 1000);
        send(&upnp, 1000);
        assert_eq!(t.sessions().len(), 2);
        assert_eq!(listened(&t.tick_at(2 * MIN)), [2]);
        drop((a, upnp));
    }

    #[test]
    fn transcodes_without_length_rely_on_connection_time() {
        let t = Arc::new(PlaybackTracker::default());
        let a = t.open_at(req(1, 4, None), 0);
        send(&a, 1);
        close(&t, a, MIN); // aborted, no EOF
        assert!(listened(&t.tick_at(3 * MIN - 1)).is_empty());
        let mut r = req(2, 4, None);
        r.client_ip = "10.0.0.7".into();
        let b = t.open_at(r, 0);
        send(&b, 1);
        b.counter.eof.store(true, Ordering::Relaxed);
        close(&t, b, 5_000);
        assert_eq!(listened(&t.tick_at(2 * MIN)), [2]);
    }
}
