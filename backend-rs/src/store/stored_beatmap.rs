//! How beatmaps are stored in `beatmaps2`, the Kotlin backend's `StoredBeatmap`. Everything that has its default value is left
//! out, like an empty note or a missing nominator at the end.
//!
//! The old collection `beatmaps` and its format aren't ported: production migrated to `beatmaps2` and `beatmaps.keep-old` is
//! off, so the Kotlin backend never reads or writes it again (`migrations` says `oldIsOutdated`).

use mongodb::bson::{Bson, Document, doc};

use super::{Result, StoreError, document as field};
use crate::model::{Beatmap, BeatmapGamemode, BeatmapNominator, BeatmapStatus, Gamemode};

/// Every gamemode has at least this many nominators, the open spots filled by the missing user
const NOMINATORS: usize = 2;

/// The same beatmap, in a way that doesn't change when it is stored and read again: every gamemode with at least two
/// nominators. Times are milliseconds already. Only allocates when a gamemode has too few.
pub fn normalize(mut beatmap: Beatmap) -> Beatmap {
    if beatmap
        .gamemodes
        .iter()
        .any(|gamemode| gamemode.nominators.len() < NOMINATORS)
    {
        let mut gamemodes = std::mem::take(&mut beatmap.gamemodes).into_vec();
        for gamemode in &mut gamemodes {
            gamemode.nominators =
                fill_nominators(std::mem::take(&mut gamemode.nominators).into_vec());
        }
        beatmap.gamemodes = gamemodes.into_boxed_slice();
    }
    beatmap
}

/// At least two nominators, adding missing ones at the end
pub fn fill_nominators(mut nominators: Vec<BeatmapNominator>) -> Box<[BeatmapNominator]> {
    while nominators.len() < NOMINATORS {
        nominators.push(BeatmapNominator::MISSING);
    }
    nominators.into_boxed_slice()
}

pub fn to_document(beatmap: &Beatmap) -> Document {
    let mut document = doc! {
        "_id": beatmap.osu_id.to_stored(),
        "artist": &*beatmap.artist,
        "title": &*beatmap.title,
        "mapper": beatmap.mapper_id.to_stored(),
        "mapperName": &*beatmap.mapper,
        "status": beatmap.status.priority(),
        "modes": beatmap.gamemodes.iter().map(gamemode_document).collect::<Vec<_>>(),
        "added": beatmap.date_added.to_bson(),
        "updated": beatmap.date_updated.to_bson(),
    };
    if !beatmap.note.is_empty() {
        document.insert("note", &*beatmap.note);
    }
    if let Some(ranked) = beatmap.date_ranked {
        document.insert("ranked", ranked.to_bson());
    }
    if let Some(main) = &beatmap.main_gamemodes {
        document.insert("main", field::names(main.iter()));
    }
    document
}

fn gamemode_document(gamemode: &BeatmapGamemode) -> Bson {
    // The missing nominators at the end are filled in again when read
    let kept = gamemode
        .nominators
        .iter()
        .rposition(|nominator| *nominator != BeatmapNominator::MISSING)
        .map_or(0, |last| last + 1);
    let by: Vec<Document> = gamemode.nominators[..kept]
        .iter()
        .map(|nominator| {
            let mut document = doc! { "user": nominator.nominator_id.to_stored() };
            if nominator.has_nominated {
                document.insert("done", true);
            }
            document
        })
        .collect();
    let mut document = doc! { "mode": gamemode.gamemode.as_str(), "by": by };
    if gamemode.guessed {
        document.insert("guessed", true);
    }
    Bson::Document(document)
}

/// Reads what [`to_document`] wrote, or the Kotlin backend. Fields it doesn't know, like the `ready` of old versions, are
/// ignored.
pub fn from_document(document: &Document) -> Result<Beatmap> {
    let status = field::int(document, "status", 0)?;
    Ok(Beatmap {
        osu_id: field::id(document, "_id")?,
        artist: field::string(document, "artist")?.into(),
        title: field::string(document, "title")?.into(),
        note: field::optional_string(document, "note")?
            .unwrap_or_default()
            .into(),
        mapper: field::string(document, "mapperName")?.into(),
        mapper_id: field::id(document, "mapper")?,
        status: BeatmapStatus::from_priority(status).ok_or_else(|| {
            StoreError::Document(format!(
                "Unknown status {status} of beatmap {:?}",
                document.get("_id")
            ))
        })?,
        gamemodes: field::documents(document, "modes")?
            .map(|mode| gamemode_from_document(mode?))
            .collect::<Result<_>>()?,
        date_added: field::time(document, "added")?,
        date_updated: field::time(document, "updated")?,
        date_ranked: field::optional_time(document, "ranked")?,
        main_gamemodes: field::optional_parsed_list::<Gamemode>(document, "main")?
            .map(Vec::into_boxed_slice),
    })
}

fn gamemode_from_document(document: &Document) -> Result<BeatmapGamemode> {
    let nominators = field::documents(document, "by")?
        .map(|by| {
            let by = by?;
            Ok(BeatmapNominator::new(
                field::id(by, "user")?,
                field::boolean(by, "done", false)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(BeatmapGamemode {
        gamemode: field::named(document, "mode")?,
        nominators: fill_nominators(nominators),
        guessed: field::boolean(document, "guessed", false)?,
    })
}
