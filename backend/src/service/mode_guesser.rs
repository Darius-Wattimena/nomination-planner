//! Works out which gamemode someone nominated on an old ranked beatmap with several gamemodes, from what else they nominated
//! around that time. The Kotlin backend's `ModeGuesser`.
//!
//! The rules of each era don't have to be known: each nominator lands in the gamemode they usually nominated, so two per
//! gamemode, one per gamemode, or all of them in the main gamemode follow from how they nominated elsewhere.

use std::collections::{HashMap, HashSet};

use crate::model::{
    Beatmap, BeatmapGamemode, BeatmapNominator, BeatmapStatus, Gamemode, Id, RoleChange,
    RoleChangeKind,
};
use crate::store::HistoryGuess;

/// How much each kind of clue counts
const ROLE: f64 = 2.0;
const CERTAIN: f64 = 1.0;
/// On a beatmap with several gamemodes, only some of the nominators nominated the main one
const MAIN_OF_HYBRID: f64 = 0.25;
const NEXT_YEAR: f64 = 0.5;
const ANY_YEAR: f64 = 0.1;

/// Per person, per year, per gamemode, how much points to them nominating that gamemode
#[derive(Debug, Default)]
pub struct Votes {
    votes: HashMap<Id, HashMap<i32, HashMap<Gamemode, f64>>>,
}

impl Votes {
    pub fn add(&mut self, user_id: &Id, year: i32, gamemode: Gamemode, weight: f64) {
        *self
            .votes
            .entry(user_id.clone())
            .or_default()
            .entry(year)
            .or_default()
            .entry(gamemode)
            .or_default() += weight;
    }

    pub fn score(&self, user_id: &Id, year: i32, gamemode: Gamemode) -> f64 {
        let Some(years) = self.votes.get(user_id) else {
            return 0.0;
        };
        let at = |year: i32| {
            years
                .get(&year)
                .and_then(|it| it.get(&gamemode))
                .copied()
                .unwrap_or(0.0)
        };
        at(year)
            + NEXT_YEAR * (at(year - 1) + at(year + 1))
            + ANY_YEAR
                * years
                    .values()
                    .map(|it| it.get(&gamemode).copied().unwrap_or(0.0))
                    .sum::<f64>()
    }
}

/// The votes of everything known. Of the ranked `beatmaps`, those with a guess only count for their main gamemode.
pub fn find_votes<'a>(
    beatmaps: impl IntoIterator<Item = &'a Beatmap>,
    guesses: &[HistoryGuess],
    roles: &[RoleChange],
) -> Votes {
    let mut votes = Votes::default();
    let guessed: HashSet<&Id> = guesses.iter().map(|it| &it.beatmap_id).collect();

    for beatmap in beatmaps {
        if beatmap.status != BeatmapStatus::Ranked || guessed.contains(&beatmap.osu_id) {
            continue;
        }
        let year = beatmap
            .date_ranked
            .unwrap_or(beatmap.date_updated)
            .date()
            .year();
        for mode in beatmap.gamemodes.iter().filter(|it| !it.guessed) {
            for nominator in mode
                .nominators
                .iter()
                .filter(|it| !it.nominator_id.is_missing())
            {
                votes.add(&nominator.nominator_id, year, mode.gamemode, CERTAIN);
            }
        }
    }

    for guess in guesses {
        for (user_id, modes) in &guess.certain {
            for mode in modes {
                votes.add(user_id, guess.year, *mode, CERTAIN);
            }
        }
        for user_id in &guess.unknown {
            votes.add(user_id, guess.year, guess.main, MAIN_OF_HYBRID);
        }
    }

    for change in roles.iter().filter(|it| it.kind == RoleChangeKind::Added) {
        for mode in &change.gamemodes {
            votes.add(&change.user_id, change.at.year(), *mode, ROLE);
        }
    }

    votes
}

/// The gamemodes of the beatmap with who most likely nominated them, all of them marked as guessed
pub fn assign(guess: &HistoryGuess, votes: &Votes) -> Vec<BeatmapGamemode> {
    // The main gamemode first, so it wins a tie and takes whoever has no clues at all
    let mut candidates = vec![guess.main];
    candidates.extend(guess.modes.iter().filter(|it| **it != guess.main));

    let mut placed: Vec<(&Id, Gamemode)> = Vec::new();
    for user_id in &guess.unknown {
        // The first of the best, like Kotlin's maxBy
        let mut best = candidates[0];
        let mut best_score = votes.score(user_id, guess.year, best);
        for candidate in &candidates[1..] {
            let score = votes.score(user_id, guess.year, *candidate);
            if score > best_score {
                best = *candidate;
                best_score = score;
            }
        }
        placed.push((user_id, best));
    }

    let mut by_mode: HashMap<Gamemode, Vec<&Id>> = HashMap::new();
    for (user_id, modes) in &guess.certain {
        for mode in modes {
            by_mode.entry(*mode).or_default().push(user_id);
        }
    }
    for (user_id, mode) in placed {
        by_mode.entry(mode).or_default().push(user_id);
    }

    Gamemode::ALL
        .iter()
        .filter_map(|mode| {
            let users = by_mode.get(mode)?;
            let mut nominators: Vec<BeatmapNominator> = Vec::new();
            for user_id in users {
                if !nominators.iter().any(|it| it.nominator_id == **user_id) {
                    nominators.push(BeatmapNominator::new((*user_id).clone(), true));
                }
            }
            // Like the planner stores them, with a missing nominator in the second place of a gamemode one nominated
            while nominators.len() < 2 {
                nominators.push(BeatmapNominator::MISSING);
            }
            Some(BeatmapGamemode {
                guessed: true,
                ..BeatmapGamemode::new(*mode, nominators)
            })
        })
        .collect()
}
