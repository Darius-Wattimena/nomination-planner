//! Puts right who nominated which gamemode of a ranked beatmap with several gamemodes, from what osu! kept of its
//! nominations. The planner before the Rust backend sometimes put a nominator of one gamemode in the open spot of another,
//! which made them a former nominator of a gamemode they never nominated in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::beatmap_sync::Nominators;
use super::{gamemode, planner_id};
use crate::model::{Beatmap, BeatmapGamemode, BeatmapNominator, Gamemode, Id};
use crate::osu::model::{BeatmapsetEvent, BeatmapsetEventType};

/// Who osu! says nominated each gamemode since the last reset or disqualification, oldest first. `None` when osu! didn't
/// tell the gamemodes of one of them, like on the beatmaps from before osu! kept those, or there is no nomination since.
pub fn nominated_since_reset(events: &[BeatmapsetEvent]) -> Option<Nominators> {
    let mut sorted: Vec<&BeatmapsetEvent> = events.iter().collect();
    sorted.sort_by_key(|it| (it.created_at, it.id));
    let since = sorted
        .iter()
        .rposition(|it| {
            matches!(
                it.kind(),
                Some(BeatmapsetEventType::NominationReset | BeatmapsetEventType::Disqualify)
            )
        })
        .map_or(0, |it| it + 1);

    let mut nominators: Nominators = Vec::new();
    for event in &sorted[since..] {
        if event.kind() != Some(BeatmapsetEventType::Nominate) {
            continue;
        }
        let user_id = planner_id(event.user_id?);
        let modes = event.comment.as_ref()?.modes.as_ref()?;
        if modes.is_empty() {
            return None;
        }
        for mode in modes.iter().filter_map(|it| gamemode(it)) {
            match nominators.iter_mut().find(|(it, _)| *it == mode) {
                Some((_, users)) if users.contains(&user_id) => {}
                Some((_, users)) => users.push(user_id.clone()),
                None => nominators.push((mode, vec![user_id.clone()])),
            }
        }
    }
    (!nominators.is_empty()).then_some(nominators)
}

/// What a correction changes of one beatmap
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    pub gamemodes: Vec<BeatmapGamemode>,
    /// Who the planner had on a gamemode that osu! says they didn't nominate
    pub removed: Vec<(Id, Gamemode)>,
    /// Who osu! says nominated a gamemode the planner didn't have them on
    pub added: Vec<Id>,
}

fn known(nominators: &[BeatmapNominator]) -> Vec<Id> {
    nominators
        .iter()
        .map(|it| it.nominator_id.clone())
        .filter(|it| !it.is_missing())
        .collect()
}

/// The gamemodes with the nominators osu! says nominated them, `None` when they agree already. A gamemode osu! has no
/// nominations of stays as it is.
pub fn correct(gamemodes: &[BeatmapGamemode], osu: &Nominators) -> Option<Correction> {
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let corrected: Vec<BeatmapGamemode> = gamemodes
        .iter()
        .map(|current| {
            let Some((_, users)) = osu.iter().find(|(it, _)| *it == current.gamemode) else {
                return current.clone();
            };
            // A gamemode has two spots, the newest two are the ones that count
            let newest = &users[users.len().saturating_sub(2)..];
            let planned = known(&current.nominators);
            let same = planned.len() == newest.len()
                && newest.iter().all(|it| planned.contains(it))
                && current
                    .nominators
                    .iter()
                    .all(|it| it.nominator_id.is_missing() || it.has_nominated);
            if same {
                return current.clone();
            }
            let wanted: HashSet<&Id> = newest.iter().collect();
            removed.extend(
                planned
                    .iter()
                    .filter(|it| !wanted.contains(it))
                    .map(|it| (it.clone(), current.gamemode)),
            );
            added.extend(newest.iter().filter(|it| !planned.contains(it)).cloned());
            let mut nominators: Vec<BeatmapNominator> = newest
                .iter()
                .map(|it| BeatmapNominator::new(it.clone(), true))
                .collect();
            while nominators.len() < 2 {
                nominators.push(BeatmapNominator::MISSING);
            }
            BeatmapGamemode::new(current.gamemode, nominators)
        })
        .collect();
    (corrected != gamemodes).then_some(Correction {
        gamemodes: corrected,
        removed,
        added,
    })
}

/// The gamemodes someone nominated, of the beatmaps from before osu! kept it: what the NAT confirmed, or every gamemode
/// of the beatmaps with one gamemode they nominated. Two or three is a hybrid nominator.
pub struct KnownModes {
    confirmed: HashMap<Id, Vec<Gamemode>>,
    single: HashMap<Id, Vec<(Gamemode, usize)>>,
}

impl KnownModes {
    pub fn new(ranked: &[Arc<Beatmap>], confirmed: &[(Id, Vec<Gamemode>)]) -> Self {
        let mut single: HashMap<Id, Vec<(Gamemode, usize)>> = HashMap::new();
        for beatmap in ranked {
            let [mode] = &*beatmap.gamemodes else {
                continue;
            };
            if mode.guessed {
                continue;
            }
            for user in known(&mode.nominators) {
                let counts = single.entry(user).or_default();
                match counts.iter_mut().find(|(it, _)| *it == mode.gamemode) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((mode.gamemode, 1)),
                }
            }
        }
        for counts in single.values_mut() {
            counts.sort_by_key(|(mode, _)| Gamemode::ALL.iter().position(|it| it == mode));
        }
        KnownModes {
            confirmed: confirmed.iter().cloned().collect(),
            single,
        }
    }

    /// The gamemodes someone nominated, `None` when that isn't known
    pub fn modes_of(&self, user: &Id) -> Option<Vec<Gamemode>> {
        if let Some(modes) = self.confirmed.get(user) {
            return Some(modes.clone());
        }
        let counts = self.single_counts(user);
        (!counts.is_empty()).then(|| counts.iter().map(|(mode, _)| *mode).collect())
    }

    pub fn is_confirmed(&self, user: &Id) -> bool {
        self.confirmed.contains_key(user)
    }

    /// How many beatmaps with one gamemode someone nominated of each gamemode
    pub fn single_counts(&self, user: &Id) -> &[(Gamemode, usize)] {
        self.single.get(user).map_or(&[], Vec::as_slice)
    }
}

/// Puts each nominator of an unsure beatmap on every gamemode of it they nominate. Once that is known of every one of its
/// nominators, it is no longer unsure. `None` when nothing changes. Old beatmaps had three nominations or more, so a
/// gamemode can have more than two. A nominator who nominates none of its gamemodes counts as unknown.
pub fn apply_modes(
    gamemodes: &[BeatmapGamemode],
    modes: &HashMap<Id, Vec<Gamemode>>,
) -> Option<Correction> {
    let mut nominators: Vec<Id> = Vec::new();
    for id in gamemodes.iter().flat_map(|it| known(&it.nominators)) {
        if !nominators.contains(&id) {
            nominators.push(id);
        }
    }
    let possible: HashMap<&Id, Vec<Gamemode>> = nominators
        .iter()
        .filter_map(|user| {
            let theirs = modes.get(user)?;
            let here: Vec<Gamemode> = gamemodes
                .iter()
                .map(|it| it.gamemode)
                .filter(|it| theirs.contains(it))
                .collect();
            (!here.is_empty()).then_some((user, here))
        })
        .collect();
    if possible.is_empty() {
        return None;
    }
    let sure = possible.len() == nominators.len();

    let mut removed = Vec::new();
    let mut corrected = Vec::new();
    for current in gamemodes {
        let before = known(&current.nominators);
        let mut after: Vec<Id> = before
            .iter()
            .filter(|it| {
                possible
                    .get(it)
                    .is_none_or(|here| here.contains(&current.gamemode))
            })
            .cloned()
            .collect();
        for user in &nominators {
            if possible
                .get(user)
                .is_some_and(|here| here.contains(&current.gamemode))
                && !after.contains(user)
            {
                after.push(user.clone());
            }
        }
        removed.extend(
            before
                .iter()
                .filter(|it| !after.contains(it))
                .map(|it| (it.clone(), current.gamemode)),
        );
        let mut spots: Vec<BeatmapNominator> = after
            .into_iter()
            .map(|it| BeatmapNominator::new(it, true))
            .collect();
        while spots.len() < 2 {
            spots.push(BeatmapNominator::MISSING);
        }
        corrected.push(BeatmapGamemode {
            guessed: !sure,
            ..BeatmapGamemode::new(current.gamemode, spots)
        });
    }
    (corrected != gamemodes).then_some(Correction {
        gamemodes: corrected,
        removed,
        added: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(
        id: u64,
        kind: &str,
        user: Option<u32>,
        at: &str,
        modes: Option<&str>,
    ) -> BeatmapsetEvent {
        let comment = modes.map_or_else(|| "null".to_owned(), |it| format!(r#"{{"modes":{it}}}"#));
        let user = user.map_or_else(|| "null".to_owned(), |it| it.to_string());
        serde_json::from_str(&format!(
            r#"{{"id":{id},"type":"{kind}","created_at":"{at}","user_id":{user},"comment":{comment},"beatmapset":{{"id":1}}}}"#
        ))
        .unwrap()
    }

    fn mode(gamemode: Gamemode, first: &str, second: &str) -> BeatmapGamemode {
        let spot = |id: &str| {
            if id.is_empty() {
                BeatmapNominator::MISSING
            } else {
                BeatmapNominator::new(Id::from(id), true)
            }
        };
        BeatmapGamemode::new(gamemode, vec![spot(first), spot(second)])
    }

    #[test]
    fn reads_the_nominations_since_the_last_reset() {
        let events = vec![
            event(
                5,
                "nominate",
                Some(3),
                "2026-01-03T00:00:00Z",
                Some(r#"["mania"]"#),
            ),
            event(4, "nomination_reset", Some(9), "2026-01-02T00:00:00Z", None),
            event(
                3,
                "nominate",
                Some(2),
                "2026-01-01T12:00:00Z",
                Some(r#"["fruits"]"#),
            ),
            event(
                6,
                "nominate",
                Some(1),
                "2026-01-04T00:00:00Z",
                Some(r#"["fruits"]"#),
            ),
            event(
                7,
                "nominate",
                Some(1),
                "2026-01-05T00:00:00Z",
                Some(r#"["fruits"]"#),
            ),
        ];

        assert_eq!(
            Some(vec![
                (Gamemode::Mania, vec![Id::from("3")]),
                (Gamemode::Fruits, vec![Id::from("1")])
            ]),
            nominated_since_reset(&events)
        );
    }

    #[test]
    fn tells_nothing_when_osu_did_not_keep_the_gamemodes_of_a_nomination() {
        let events = vec![
            event(1, "nominate", Some(1), "2020-01-01T00:00:00Z", None),
            event(
                2,
                "nominate",
                Some(2),
                "2020-01-02T00:00:00Z",
                Some(r#"["osu"]"#),
            ),
        ];
        assert_eq!(None, nominated_since_reset(&events));
        let reset_last = vec![event(
            1,
            "disqualify",
            Some(1),
            "2020-01-01T00:00:00Z",
            None,
        )];
        assert_eq!(None, nominated_since_reset(&reset_last));
    }

    #[test]
    fn takes_a_nominator_of_one_gamemode_out_of_the_open_spot_of_another() {
        // Like beatmap 563322: osu! needed only one nomination for the second gamemode
        let gamemodes = vec![
            mode(Gamemode::Fruits, "4778689", "32159666"),
            mode(Gamemode::Osu, "2716981", "32159666"),
        ];
        let osu = vec![
            (
                Gamemode::Fruits,
                vec![Id::from("4778689"), Id::from("32159666")],
            ),
            (Gamemode::Osu, vec![Id::from("2716981")]),
        ];

        let correction = correct(&gamemodes, &osu).unwrap();

        assert_eq!(
            vec![
                mode(Gamemode::Fruits, "4778689", "32159666"),
                mode(Gamemode::Osu, "2716981", "")
            ],
            correction.gamemodes
        );
        assert_eq!(
            vec![(Id::from("32159666"), Gamemode::Osu)],
            correction.removed
        );
        assert!(correction.added.is_empty());
    }

    #[test]
    fn leaves_what_agrees_and_gamemodes_osu_has_nothing_of() {
        let gamemodes = vec![
            mode(Gamemode::Osu, "1", "2"),
            mode(Gamemode::Taiko, "5", ""),
        ];
        let osu = vec![(Gamemode::Osu, vec![Id::from("2"), Id::from("1")])];
        assert_eq!(None, correct(&gamemodes, &osu));
    }

    #[test]
    fn puts_in_who_osu_says_nominated_instead() {
        let gamemodes = vec![
            mode(Gamemode::Osu, "1", "2"),
            mode(Gamemode::Mania, "1", ""),
        ];
        let osu = vec![
            (Gamemode::Osu, vec![Id::from("1"), Id::from("2")]),
            (Gamemode::Mania, vec![Id::from("7")]),
        ];

        let correction = correct(&gamemodes, &osu).unwrap();

        assert_eq!(
            vec![
                mode(Gamemode::Osu, "1", "2"),
                mode(Gamemode::Mania, "7", "")
            ],
            correction.gamemodes
        );
        assert_eq!(vec![(Id::from("1"), Gamemode::Mania)], correction.removed);
        assert_eq!(vec![Id::from("7")], correction.added);
    }

    fn guessed(gamemode: Gamemode, first: &str, second: &str) -> BeatmapGamemode {
        BeatmapGamemode {
            guessed: true,
            ..mode(gamemode, first, second)
        }
    }

    fn modes(entries: &[(&str, &[Gamemode])]) -> HashMap<Id, Vec<Gamemode>> {
        entries
            .iter()
            .map(|(id, modes)| (Id::from(*id), modes.to_vec()))
            .collect()
    }

    #[test]
    fn puts_nominators_on_their_gamemodes_and_is_sure_once_all_are_known() {
        // Like beatmap 715596: -Mo- only nominated osu, Benita only catch
        let gamemodes = vec![
            guessed(Gamemode::Osu, "1", "2"),
            guessed(Gamemode::Fruits, "", ""),
        ];
        let only_mo = modes(&[("1", &[Gamemode::Osu])]);
        assert_eq!(
            None,
            apply_modes(&gamemodes, &only_mo),
            "already on osu, and Benita isn't known yet"
        );

        let both = modes(&[("1", &[Gamemode::Osu]), ("2", &[Gamemode::Fruits])]);
        let correction = apply_modes(&gamemodes, &both).unwrap();
        assert_eq!(
            vec![
                mode(Gamemode::Osu, "1", ""),
                mode(Gamemode::Fruits, "2", "")
            ],
            correction.gamemodes
        );
        assert_eq!(vec![(Id::from("2"), Gamemode::Osu)], correction.removed);
    }

    #[test]
    fn puts_a_hybrid_nominator_on_every_gamemode_they_nominate() {
        let gamemodes = vec![
            guessed(Gamemode::Osu, "1", "2"),
            guessed(Gamemode::Taiko, "", ""),
            guessed(Gamemode::Mania, "", ""),
        ];
        let known = modes(&[
            ("1", &[Gamemode::Osu, Gamemode::Taiko]),
            ("2", &[Gamemode::Mania, Gamemode::Fruits]),
        ]);
        let correction = apply_modes(&gamemodes, &known).unwrap();
        assert_eq!(
            vec![
                mode(Gamemode::Osu, "1", ""),
                mode(Gamemode::Taiko, "1", ""),
                mode(Gamemode::Mania, "2", "")
            ],
            correction.gamemodes
        );
    }

    #[test]
    fn stays_unsure_while_a_nominator_is_not_known() {
        let gamemodes = vec![
            guessed(Gamemode::Fruits, "1", "2"),
            guessed(Gamemode::Osu, "", ""),
            guessed(Gamemode::Taiko, "", ""),
        ];
        let kuron = modes(&[("1", &[Gamemode::Taiko]), ("2", &[Gamemode::Mania])]);
        let correction = apply_modes(&gamemodes, &kuron).unwrap();
        assert_eq!(
            vec![
                guessed(Gamemode::Fruits, "2", ""),
                guessed(Gamemode::Osu, "", ""),
                guessed(Gamemode::Taiko, "1", "")
            ],
            correction.gamemodes
        );
    }

    #[test]
    fn puts_three_on_a_gamemode_like_old_beatmaps_had() {
        // Like beatmap 20949 of 2011, nominated three times
        let gamemodes = vec![
            guessed(Gamemode::Osu, "1", "2"),
            guessed(Gamemode::Taiko, "3", ""),
        ];
        let all_osu = modes(&[
            ("1", &[Gamemode::Osu]),
            ("2", &[Gamemode::Osu]),
            ("3", &[Gamemode::Osu]),
        ]);
        let correction = apply_modes(&gamemodes, &all_osu).unwrap();
        assert_eq!(
            vec![
                BeatmapGamemode::new(
                    Gamemode::Osu,
                    vec![
                        BeatmapNominator::new(Id::from("1"), true),
                        BeatmapNominator::new(Id::from("2"), true),
                        BeatmapNominator::new(Id::from("3"), true),
                    ]
                ),
                mode(Gamemode::Taiko, "", ""),
            ],
            correction.gamemodes
        );
    }
}
