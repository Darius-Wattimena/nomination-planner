//! The ranked feed of `/v2/planner/ranked`, the Kotlin `RankedService`.
//!
//! The statistics are added up by the website, so switching between modes and periods doesn't need the backend. Every ranked
//! beatmap of osu!'s history is tens of thousands, so all of them are put together once and kept as gzipped JSON with an
//! `ETag`, until a ranked beatmap changes. Only the gzipped JSON and the names are kept, not the beatmaps a second time.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use super::feed_tokens::FeedTokens;
use crate::model::{Beatmap, BeatmapStatus, Id, RankedBeatmap, RankedMode, RankedUpdate};
use crate::osu::{Clock, SystemClock};
use crate::store::{BeatmapStore, UserStore};

/// Raised when what is sent of each beatmap changes, so someone with the same beatmaps in an earlier format gets them again.
/// The same as the Kotlin backend's, as both describe the beatmaps the same way.
const FORMAT: u32 = 2;

/// While ranked beatmaps keep changing, like during an import, everything is put together again at most this often
pub const REBUILD_EVERY: Duration = Duration::from_secs(30);

pub struct RankedService {
    beatmaps: Arc<BeatmapStore>,
    users: Arc<UserStore>,
    tokens: Arc<FeedTokens>,
    rebuild_every: Duration,
    clock: Arc<dyn Clock>,
    /// Held while one is put together, so it's done once
    snapshot: Mutex<Option<Arc<Snapshot>>>,
}

/// Every ranked beatmap at one moment, as gzipped JSON
pub struct Snapshot {
    beatmap_version: u64,
    gzipped: Arc<[u8]>,
    etag: String,
    ids: HashSet<Id>,
    names: BTreeMap<Id, Box<str>>,
    /// Describes the ranked beatmaps, the same after a restart as long as none of them changed
    content: String,
    built_at: i64,
}

impl Snapshot {
    /// The JSON of the whole feed, gzipped
    pub fn gzipped(&self) -> &Arc<[u8]> {
        &self.gzipped
    }

    /// Quoted, as in the header
    pub fn etag(&self) -> &str {
        &self.etag
    }

    /// The JSON as it is, for a browser that doesn't take gzip
    pub fn json(&self) -> Vec<u8> {
        let mut json = Vec::new();
        GzDecoder::new(&self.gzipped[..])
            .read_to_end(&mut json)
            .expect("gzipped in memory by this backend");
        json
    }
}

/// What `/v2/planner/ranked` answers
pub enum RankedAnswer {
    /// Everything, kept as it is
    Full(Arc<Snapshot>),
    /// What changed, or only the names
    Update(RankedUpdate),
}

impl RankedAnswer {
    /// As JSON, for the tests
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            RankedAnswer::Full(snapshot) => {
                serde_json::from_slice(&snapshot.json()).expect("JSON written by this backend")
            }
            RankedAnswer::Update(update) => {
                serde_json::to_value(update).expect("an update can be written")
            }
        }
    }
}

impl RankedService {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        users: Arc<UserStore>,
        tokens: Arc<FeedTokens>,
    ) -> Self {
        Self::with_rebuild(
            beatmaps,
            users,
            tokens,
            REBUILD_EVERY,
            Arc::new(SystemClock),
        )
    }

    /// With how often everything may be put together again while ranked beatmaps keep changing, `Duration::ZERO` for every
    /// time one changed, like the replay of `contract/` needs
    pub fn with_rebuild(
        beatmaps: Arc<BeatmapStore>,
        users: Arc<UserStore>,
        tokens: Arc<FeedTokens>,
        rebuild_every: Duration,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            beatmaps,
            users,
            tokens,
            rebuild_every,
            clock,
            snapshot: Mutex::new(None),
        }
    }

    /// Everything when `since` is missing or of another run, otherwise what changed since. After a restart in which no
    /// ranked beatmap changed, only the names, as they may have.
    pub fn find(&self, since: Option<&str>) -> RankedAnswer {
        let Some(versions) = self.tokens.parse(since) else {
            let current = self.find_snapshot();
            if FeedTokens::content_of(since) == Some(current.content.as_str())
                && self.is_current(&current)
            {
                return RankedAnswer::Update(RankedUpdate {
                    token: self.tokens.create(Some(&current.content)),
                    is_complete: false,
                    names: current.names.clone(),
                    beatmaps: Vec::new(),
                    removed: Vec::new(),
                });
            }
            return RankedAnswer::Full(current);
        };

        let current = self.find_snapshot();
        let token = self.tokens.create(
            self.is_current(&current)
                .then_some(current.content.as_str()),
        );
        // Read once, a beatmap can change or be deleted in between
        let changed: Vec<(Id, Option<Arc<Beatmap>>)> = self
            .beatmaps
            .changes()
            .find_since(versions.beatmaps, false)
            .into_iter()
            .map(|id| {
                let beatmap = self.beatmaps.find_by_id(&id).filter(|it| is_ranked(it));
                (id, beatmap)
            })
            .collect();
        let beatmaps: Vec<&Arc<Beatmap>> =
            changed.iter().filter_map(|(_, it)| it.as_ref()).collect();
        let mut mentioned: HashSet<Id> = beatmaps
            .iter()
            .flat_map(|beatmap| {
                beatmap
                    .gamemodes
                    .iter()
                    .flat_map(|mode| mode.nominators.iter().map(|it| it.nominator_id.clone()))
                    .chain(std::iter::once(beatmap.mapper_id.clone()))
            })
            .collect();
        mentioned.extend(self.users.changes().find_since(versions.users, false));

        RankedAnswer::Update(RankedUpdate {
            token,
            is_complete: false,
            names: self.find_names(mentioned),
            beatmaps: beatmaps.iter().map(|it| to_ranked_beatmap(it)).collect(),
            removed: changed
                .iter()
                .filter(|(_, it)| it.is_none())
                .map(|(id, _)| id.clone())
                .collect(),
        })
    }

    /// Whether no ranked beatmap changed since it was put together
    fn is_current(&self, snapshot: &Snapshot) -> bool {
        !self
            .beatmaps
            .changes()
            .find_since(snapshot.beatmap_version, false)
            .iter()
            .any(|id| {
                snapshot.ids.contains(id)
                    || self
                        .beatmaps
                        .find_by_id(id)
                        .is_some_and(|it| is_ranked(&it))
            })
    }

    /// The one kept, unless a ranked beatmap changed and it is old enough to put together again
    pub fn find_snapshot(&self) -> Arc<Snapshot> {
        let mut kept = self.snapshot.lock();
        if let Some(current) = &*kept {
            let age = self.clock.now_millis() - current.built_at;
            let young = u128::try_from(age).unwrap_or(0) < self.rebuild_every.as_millis();
            // Someone receiving one that isn't current anymore gets what changed since with their next update
            if young || self.is_current(current) {
                return current.clone();
            }
        }
        let snapshot = Arc::new(self.build());
        *kept = Some(snapshot.clone());
        snapshot
    }

    fn build(&self) -> Snapshot {
        let beatmap_version = self.beatmaps.changes().version();
        let token = self.tokens.create(None);
        let beatmaps: Vec<RankedBeatmap> = self
            .beatmaps
            .find_all(is_ranked)
            .iter()
            .map(|it| to_ranked_beatmap(it))
            .collect();
        let content = describe(&beatmaps);
        let names = self.find_names(
            beatmaps
                .iter()
                .flat_map(|beatmap| {
                    beatmap
                        .modes
                        .iter()
                        .flat_map(|mode| mode.by.iter().cloned())
                        .chain(std::iter::once(beatmap.mapper.clone()))
                })
                .collect(),
        );
        let ids = beatmaps.iter().map(|it| it.id.clone()).collect();
        let update = RankedUpdate {
            token: format!("{token}/{content}"),
            is_complete: true,
            names,
            beatmaps,
            removed: Vec::new(),
        };

        let json = serde_json::to_vec(&update).expect("an update can be written");
        let etag = format!("\"{}\"", hex(&Sha256::digest(&json)[..12]));
        let mut encoder =
            GzEncoder::new(Vec::with_capacity(json.len() / 4), Compression::default());
        encoder.write_all(&json).expect("gzips in memory");
        let gzipped: Arc<[u8]> = encoder.finish().expect("gzips in memory").into();
        tracing::debug!(
            "Put together {} ranked beatmaps: {} bytes, {} gzipped",
            update.beatmaps.len(),
            json.len(),
            gzipped.len()
        );

        Snapshot {
            beatmap_version,
            gzipped,
            etag,
            ids,
            names: update.names,
            content,
            built_at: self.clock.now_millis(),
        }
    }

    fn find_names(&self, ids: HashSet<Id>) -> BTreeMap<Id, Box<str>> {
        ids.into_iter()
            .filter_map(|id| self.users.find_user(&id))
            .map(|user| (user.osu_id.clone(), user.username.clone()))
            .collect()
    }
}

fn is_ranked(beatmap: &Beatmap) -> bool {
    beatmap.status == BeatmapStatus::Ranked
}

fn to_ranked_beatmap(beatmap: &Beatmap) -> RankedBeatmap {
    RankedBeatmap {
        id: beatmap.osu_id.clone(),
        title: beatmap.title.clone(),
        mapper: beatmap.mapper_id.clone(),
        ranked: beatmap.date_ranked.map(|it| it.seconds()),
        modes: beatmap
            .gamemodes
            .iter()
            .map(|mode| RankedMode {
                mode: mode.gamemode,
                by: mode
                    .nominators
                    .iter()
                    .map(|it| it.nominator_id.clone())
                    .filter(|id| !id.is_missing())
                    .collect(),
            })
            .collect(),
        added: Some(beatmap.date_added.seconds()),
    }
}

/// A fingerprint of the ranked beatmaps, described exactly as the Kotlin backend does, so a token of either tells the other
/// whether someone is up to date
fn describe(beatmaps: &[RankedBeatmap]) -> String {
    let mut digest = Sha256::new();
    digest.update(format!("format {FORMAT}|"));
    let mut sorted: Vec<&RankedBeatmap> = beatmaps.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut line = String::new();
    for beatmap in sorted {
        line.clear();
        let ranked = beatmap
            .ranked
            .map_or_else(|| "null".to_string(), |it| it.to_string());
        let added = beatmap
            .added
            .map_or_else(|| "null".to_string(), |it| it.to_string());
        let modes = beatmap
            .modes
            .iter()
            .map(|mode| {
                let by: Vec<String> = mode.by.iter().map(Id::to_string).collect();
                format!("{}:{}", mode.mode.as_str(), by.join(","))
            })
            .collect::<Vec<_>>()
            .join(";");
        let _ = writeln!(
            line,
            "{}|{}|{}|{ranked}|{added}|{modes}",
            beatmap.id, beatmap.title, beatmap.mapper
        );
        digest.update(line.as_bytes());
    }
    hex(&digest.finalize()[..12])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}
