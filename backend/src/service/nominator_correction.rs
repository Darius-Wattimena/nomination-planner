//! Puts right who nominated which gamemode of a ranked beatmap with several gamemodes, from what osu! kept of its
//! nominations. The planner before the Rust backend sometimes put a nominator of one gamemode in the open spot of another,
//! which made them a former nominator of a gamemode they never nominated in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::beatmap_sync::Nominators;
use super::{gamemode, planner_id};
use crate::model::{
    Beatmap, BeatmapGamemode, BeatmapNominator, Date, Gamemode, Id, NominationGroup, RoleChange,
    RoleChangeKind,
};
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

/// What tells the one gamemode someone nominated at a time, of the beatmaps from before osu! kept it: what the NAT
/// confirmed, the gamemodes of the groups they were in, or the gamemode of every beatmap with one gamemode they nominated
/// that year
pub struct KnownModes {
    confirmed: HashMap<(Id, i32), Gamemode>,
    roles: HashMap<Id, Vec<RoleChange>>,
    single: HashMap<(Id, i32), Vec<(Gamemode, usize)>>,
}

impl KnownModes {
    pub fn new(
        ranked: &[Arc<Beatmap>],
        changes: &[RoleChange],
        confirmed: &[(Id, i32, Gamemode)],
    ) -> Self {
        let mut roles: HashMap<Id, Vec<RoleChange>> = HashMap::new();
        for change in changes {
            roles
                .entry(change.user_id.clone())
                .or_default()
                .push(change.clone());
        }
        for list in roles.values_mut() {
            list.sort_by_key(|it| it.at);
        }
        let mut single: HashMap<(Id, i32), Vec<(Gamemode, usize)>> = HashMap::new();
        for beatmap in ranked {
            let ([mode], Some(at)) = (&*beatmap.gamemodes, beatmap.date_ranked) else {
                continue;
            };
            if mode.guessed {
                continue;
            }
            for user in known(&mode.nominators) {
                let counts = single.entry((user, at.date().year())).or_default();
                match counts.iter_mut().find(|(it, _)| *it == mode.gamemode) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((mode.gamemode, 1)),
                }
            }
        }
        KnownModes {
            confirmed: confirmed
                .iter()
                .map(|(user, year, mode)| ((user.clone(), *year), *mode))
                .collect(),
            roles,
            single,
        }
    }

    /// The gamemodes of the groups someone was in on a day, when every group they were in tells it
    fn of_groups(&self, user: &Id, day: Date) -> Option<Gamemode> {
        let mut held: Vec<(NominationGroup, &[Gamemode])> = Vec::new();
        for change in self.roles.get(user)?.iter().take_while(|it| it.at <= day) {
            held.retain(|(group, _)| *group != change.group);
            if change.kind == RoleChangeKind::Added {
                held.push((change.group, &change.gamemodes));
            }
        }
        if held.is_empty() || held.iter().any(|(_, modes)| modes.is_empty()) {
            return None;
        }
        let mut modes = held.iter().flat_map(|(_, modes)| modes.iter());
        let first = *modes.next()?;
        modes.all(|it| *it == first).then_some(first)
    }

    /// The one gamemode someone nominated when a beatmap was ranked, `None` when that isn't known
    pub fn mode_of(&self, user: &Id, ranked: Date) -> Option<Gamemode> {
        let year = ranked.year();
        if let Some(mode) = self.confirmed.get(&(user.clone(), year)) {
            return Some(*mode);
        }
        self.of_groups(user, ranked)
            .or_else(|| match self.single_counts(user, year) {
                [(mode, _)] => Some(*mode),
                _ => None,
            })
    }

    /// How many beatmaps with one gamemode someone nominated of each gamemode in a year
    pub fn single_counts(&self, user: &Id, year: i32) -> &[(Gamemode, usize)] {
        self.single
            .get(&(user.clone(), year))
            .map_or(&[], Vec::as_slice)
    }
}

/// Puts each nominator the NAT confirmed only nominated one gamemode on that gamemode of an unsure beatmap. Once every one of
/// its nominators is confirmed, it is no longer unsure. `None` when nothing changes, or when it doesn't add up: a gamemode the
/// beatmap doesn't have, or more than two nominators on one, which is left for the NAT.
pub fn apply_confirmed(
    gamemodes: &[BeatmapGamemode],
    confirmed: &HashMap<Id, Gamemode>,
) -> Option<Correction> {
    let mut nominators: Vec<Id> = Vec::new();
    for id in gamemodes.iter().flat_map(|it| known(&it.nominators)) {
        if !nominators.contains(&id) {
            nominators.push(id);
        }
    }
    let ruled: Vec<(&Id, Gamemode)> = nominators
        .iter()
        .filter_map(|it| confirmed.get(it).map(|mode| (it, *mode)))
        .collect();
    if ruled.is_empty()
        || ruled
            .iter()
            .any(|(_, mode)| !gamemodes.iter().any(|it| it.gamemode == *mode))
    {
        return None;
    }
    let sure = ruled.len() == nominators.len();

    let mut removed = Vec::new();
    let mut corrected = Vec::new();
    for current in gamemodes {
        let before = known(&current.nominators);
        let mut after: Vec<Id> = before
            .iter()
            .filter(|it| {
                confirmed
                    .get(*it)
                    .is_none_or(|mode| *mode == current.gamemode)
            })
            .cloned()
            .collect();
        for (user, mode) in &ruled {
            if *mode == current.gamemode && !after.contains(user) {
                after.push((*user).clone());
            }
        }
        if after.len() > 2 {
            return None;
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

    #[test]
    fn puts_confirmed_nominators_on_their_gamemode_and_is_sure_once_all_are() {
        // Like beatmap 715596: -Mo- only nominated osu, Benita only catch
        let gamemodes = vec![
            guessed(Gamemode::Osu, "1", "2"),
            guessed(Gamemode::Fruits, "", ""),
        ];
        let only_mo = HashMap::from([(Id::from("1"), Gamemode::Osu)]);
        let partly = apply_confirmed(&gamemodes, &only_mo);
        assert_eq!(
            None, partly,
            "already on osu, and Benita isn't confirmed yet"
        );

        let both = HashMap::from([
            (Id::from("1"), Gamemode::Osu),
            (Id::from("2"), Gamemode::Fruits),
        ]);
        let correction = apply_confirmed(&gamemodes, &both).unwrap();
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
    fn stays_unsure_while_a_nominator_is_not_confirmed() {
        let gamemodes = vec![
            guessed(Gamemode::Fruits, "1", "2"),
            guessed(Gamemode::Osu, "", ""),
            guessed(Gamemode::Taiko, "", ""),
        ];
        let kuron = HashMap::from([(Id::from("1"), Gamemode::Taiko)]);
        let correction = apply_confirmed(&gamemodes, &kuron).unwrap();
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
    fn leaves_what_does_not_add_up_for_the_nat() {
        let gamemodes = vec![
            guessed(Gamemode::Osu, "1", "2"),
            guessed(Gamemode::Taiko, "3", ""),
        ];
        let no_such_mode = HashMap::from([(Id::from("1"), Gamemode::Mania)]);
        assert_eq!(None, apply_confirmed(&gamemodes, &no_such_mode));
        let three_on_osu = HashMap::from([(Id::from("3"), Gamemode::Osu)]);
        assert_eq!(None, apply_confirmed(&gamemodes, &three_on_osu));
    }
}
