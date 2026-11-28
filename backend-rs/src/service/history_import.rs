//! Imports every ranked beatmap of osu! with its nominators, the Kotlin backend's `HistoryImportService`.
//!
//! Meant to run once on a developer's own machine, whose export is imported on the servers afterwards (see
//! [`super::transfer`]). First it reads every nomination, reset and disqualification osu! kept since 2008, a month and one
//! event type at a time, which tell who nominated most ranked beatmaps. Only when those don't add up is osu! asked about a
//! beatmap set on its own. It continues where it stopped after a restart, and keeps to `osu.history-import.per-minute` calls
//! to osu!. Afterwards it works out who nominated which gamemode of the old beatmaps with several gamemodes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::{OwnedRwLockWriteGuard, RwLock};
use tokio::task::JoinHandle;

use super::beatmap_sync::{find_main_gamemodes, time};
use super::mode_guesser::{self, Votes};
use super::{
    Result, RoleHistoryService, ServiceError, Services, UserService, from_osu_gamemode, gamemode,
    osu_id, planner_id,
};
use crate::config;
use crate::model::{
    Beatmap, BeatmapEvent, BeatmapEventType, BeatmapGamemode, BeatmapNominator, BeatmapStatus,
    Date, Gamemode, Id, Role, Time, User, named_enum,
};
use crate::osu::model::{
    BeatmapSet, BeatmapsetEvent, BeatmapsetEventType, BeatmapsetEvents, CurrentNomination,
};
use crate::osu::{
    Clock, EVENTS_PER_PAGE, Failure, OsuClient, OsuError, OsuService, OsuWait, USERS_PER_CALL,
};
use crate::store::{
    BeatmapEventStore, BeatmapStore, HistoryGuess, HistoryImportStore, NominationEvent,
    NominationKind, Progress, UserStore,
};

/// A month of nominations is about 30 pages, more means osu! doesn't keep to the days asked for
const MAX_PAGES_PER_MONTH: u32 = 500;
const ATTEMPTS: u32 = 3;
const NOMINATION_TYPES: [BeatmapsetEventType; 3] = [
    BeatmapsetEventType::Nominate,
    BeatmapsetEventType::NominationReset,
    BeatmapsetEventType::Disqualify,
];

named_enum! {
    pub enum Phase {
        Roles = "Roles",
        Nominations = "Nominations",
        Beatmaps = "Beatmaps",
        Modes = "Modes",
    }
}

/// How it goes, as the website shows it
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryStatus {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<Phase>,
    /// Ranked beatmap sets of osu! seen so far, of all runs
    pub seen: i32,
    pub imported: i32,
    /// The last day of which every nomination was read
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nominations_reached: Option<Date>,
    /// Beatmap sets osu! was asked about on their own, as their nominations didn't add up
    pub asked_about: i32,
    /// Beatmap sets of which the nominations were compared with what osu! tells of the beatmap set itself
    pub checked: i32,
    /// Those where the two didn't agree
    pub disagreed: i32,
    /// The ranked date of the last beatmap set seen, which shows how far it got
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reached: Option<Time>,
    /// Every ranked beatmap of osu! was seen
    pub done: bool,
    /// Beatmaps of which the gamemodes of the nominators were worked out
    pub guessed: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

/// What the Kotlin backend has as settings and test hooks
#[derive(Clone, Debug)]
pub struct HistorySettings {
    /// Calls to osu! a minute, slower than the rest of the planner as it asks osu! many times
    pub per_minute: u32,
    /// Pages of one search of osu!, which stops after 10,000 results
    pub pages_per_search: i32,
    /// The first day of which the nominations are read, before the first ranked beatmap
    pub nominations_since: Date,
    /// One in so many beatmap sets told by their nominations is also asked about on its own, to see whether those agree
    pub check_every: u32,
}

impl HistorySettings {
    pub fn from_config(osu: &config::Osu) -> Self {
        HistorySettings {
            per_minute: osu.history_import.per_minute,
            ..Self::default()
        }
    }
}

impl Default for HistorySettings {
    fn default() -> Self {
        HistorySettings {
            per_minute: 60,
            pages_per_search: 150,
            nominations_since: Date::from_ymd(2007, 10, 1).expect("a date"),
            check_every: 100,
        }
    }
}

/// A ranked beatmap set with who nominated it, before the nominators are looked up
struct Prepared {
    beatmap_set: BeatmapSet,
    nominations: Vec<CurrentNomination>,
    asked_about: bool,
    checked: bool,
    disagreed: bool,
}

impl Prepared {
    fn new(beatmap_set: BeatmapSet, nominations: Vec<CurrentNomination>) -> Self {
        Prepared {
            beatmap_set,
            nominations,
            asked_about: false,
            checked: false,
            disagreed: false,
        }
    }
}

pub struct HistoryImportService {
    osu: Arc<OsuClient>,
    osu_service: Arc<OsuService>,
    user_service: Arc<UserService>,
    users: Arc<UserStore>,
    beatmaps: Arc<BeatmapStore>,
    events: Arc<BeatmapEventStore>,
    progress: HistoryImportStore,
    role_history: Arc<RoleHistoryService>,
    settings: HistorySettings,
    /// Keeps the calls to osu! apart, and tells what day it is
    clock: Arc<dyn Clock>,
    interval_millis: i64,
    last_call: Mutex<i64>,
    status: Mutex<HistoryStatus>,
    stopping: AtomicBool,
    /// The nominators osu! was asked about since the start of the backend
    looked_up: Mutex<HashSet<Id>>,
    /// Beatmap sets told by their nominations since the start of the backend
    told: AtomicU32,
    running: Mutex<Option<JoinHandle<()>>>,
    /// Work waits while it is held, see [`HistoryImportService::hold`]
    gate: Arc<RwLock<()>>,
}

/// The day as osu! takes it
fn civil(date: Date) -> jiff::civil::Date {
    let (year, month, day) = date.ymd();
    jiff::civil::date(
        i16::try_from(year).expect("a year osu! knows"),
        i8::try_from(month).expect("a month"),
        i8::try_from(day).expect("a day"),
    )
}

fn last_day_of_month(date: Date) -> Date {
    let (year, month, _) = date.ymd();
    let next = if month == 12 {
        Date::from_ymd(year + 1, 1, 1)
    } else {
        Date::from_ymd(year, month + 1, 1)
    };
    next.expect("a date").plus_days(-1)
}

/// Whether asking again may help: osu! couldn't be reached, didn't answer in time, or failed on its side
fn worth_retrying(error: &OsuError) -> bool {
    match error.cause() {
        Some(Failure::Transport(_) | Failure::GaveUp { .. }) => true,
        Some(Failure::Status { status, .. }) => *status >= 500 || *status == 429,
        Some(Failure::Unexpected(_)) | None => false,
    }
}

fn to_nomination_event(event: &BeatmapsetEvent) -> Option<NominationEvent> {
    let kind = match event.kind()? {
        BeatmapsetEventType::Nominate => NominationKind::Nominate,
        BeatmapsetEventType::NominationReset | BeatmapsetEventType::Disqualify => {
            NominationKind::Reset
        }
        _ => return None,
    };
    // Of a deleted beatmap set
    let beatmapset_id = planner_id(event.beatmapset.as_ref()?.id);

    Some(NominationEvent {
        id: i64::try_from(event.id).ok()?,
        beatmapset_id,
        kind,
        at: time(event.created_at),
        user_id: event.user_id.map(planner_id),
        modes: event.comment.as_ref().and_then(|it| it.modes.clone()),
    })
}

fn ids_of(nominations: &[CurrentNomination]) -> HashSet<u32> {
    nominations.iter().map(|it| it.user_id).collect()
}

fn nominators_of(gamemodes: &[BeatmapGamemode]) -> HashSet<&Id> {
    gamemodes
        .iter()
        .flat_map(|it| it.nominators.iter())
        .map(|it| &it.nominator_id)
        .filter(|it| !it.is_missing())
        .collect()
}

fn is_ranked(beatmap: &Beatmap) -> bool {
    beatmap.status == BeatmapStatus::Ranked
}

impl HistoryImportService {
    /// Starts with how far it got before
    pub async fn new(
        services: &Services,
        progress: HistoryImportStore,
        settings: HistorySettings,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let found = progress.find_progress().await?;
        let status = HistoryStatus {
            running: false,
            seen: found.seen,
            imported: found.imported,
            nominations_reached: found.nominations_from.map(|it| it.plus_days(-1)),
            asked_about: found.asked_about,
            checked: found.checked,
            disagreed: found.disagreed,
            done: found.done,
            ..HistoryStatus::default()
        };
        Ok(HistoryImportService {
            osu: services.osu_client.clone(),
            osu_service: services.osu_service.clone(),
            user_service: services.user_service.clone(),
            users: services.users.clone(),
            beatmaps: services.beatmaps.clone(),
            events: services.events.clone(),
            progress,
            role_history: services.role_history.clone(),
            interval_millis: 60_000 / i64::from(settings.per_minute.max(1)),
            settings,
            clock,
            last_call: Mutex::new(0),
            status: Mutex::new(status),
            stopping: AtomicBool::new(false),
            looked_up: Mutex::new(HashSet::new()),
            told: AtomicU32::new(0),
            running: Mutex::new(None),
            gate: Arc::new(RwLock::new(())),
        })
    }

    pub fn find_status(&self) -> HistoryStatus {
        self.status.lock().clone()
    }

    /// Starts or continues importing every ranked beatmap of osu!. False when something is already running.
    pub fn start(self: &Arc<Self>) -> bool {
        self.begin(false)
    }

    /// Works out the gamemodes again, like after correcting some by hand. False when something is already running.
    pub fn start_modes(self: &Arc<Self>) -> bool {
        self.begin(true)
    }

    fn begin(self: &Arc<Self>, modes_only: bool) -> bool {
        let mut status = self.status.lock();
        if status.running {
            return false;
        }
        self.stopping.store(false, Ordering::SeqCst);
        status.running = true;
        status.failed = None;

        let service = self.clone();
        *self.running.lock() = Some(tokio::spawn(async move {
            let _open = service.gate.read().await;
            let result = if modes_only {
                service.guess_modes().await
            } else {
                service.import_all().await
            };
            service.update(|status| {
                status.running = false;
                status.phase = None;
                if let Err(error) = &result {
                    tracing::error!(
                        "The import of the ranked history stopped, it continues there when started again: {error}"
                    );
                    status.failed = Some(format!("Stopped: {error}"));
                }
            });
        }));
        true
    }

    /// Stops after the call to osu! it is busy with, it continues there when started again
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    /// Waits until it is done, for tests
    pub async fn finish(&self) {
        let running = self.running.lock().take();
        if let Some(running) = running {
            let _ = running.await;
        }
    }

    /// Work waits until the guard is dropped, so a test sees it while it runs
    pub async fn hold(&self) -> OwnedRwLockWriteGuard<()> {
        self.gate.clone().write_owned().await
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    fn update(&self, change: impl FnOnce(&mut HistoryStatus)) {
        change(&mut self.status.lock());
    }

    fn today(&self) -> Date {
        Time::from_millis(self.clock.now_millis()).date()
    }

    async fn token(&self) -> Result<String> {
        self.osu_service
            .find_client_token()
            .await
            .ok_or(ServiceError::NoToken)
    }

    /// Keeps the calls to osu! apart, slower than the rest of the planner as it asks osu! many times
    async fn pace(&self) {
        let wait = *self.last_call.lock() + self.interval_millis - self.clock.now_millis();
        if wait > 0 {
            self.clock
                .sleep(Duration::from_millis(wait.unsigned_abs()))
                .await;
        }
        *self.last_call.lock() = self.clock.now_millis();
    }

    async fn import_all(&self) -> Result<()> {
        self.update(|status| status.phase = Some(Phase::Roles));
        self.pace().await;
        self.role_history.import_history().await?;
        let mut changes = self.role_history.find_all().await?;
        changes.sort_by_key(|it| it.at);
        // The name of the latest change
        let names: HashMap<Id, Box<str>> = changes
            .into_iter()
            .map(|it| (it.user_id, it.username))
            .collect();

        self.read_nominations().await?;
        if self.stopping() {
            return Ok(());
        }

        self.update(|status| status.phase = Some(Phase::Beatmaps));
        let mut current = self.progress.find_progress().await?;

        while !current.done && !self.stopping() {
            self.pace().await;
            let token = self.token().await?;
            let page = self
                .osu
                .search_ranked_beatmapsets(
                    &token,
                    current.since.map(civil),
                    current.cursor.as_deref(),
                )
                .await?;

            let mut prepared = Vec::new();
            for found in &page.beatmapsets {
                if self.stopping() {
                    // The page is read again, what was imported of it is skipped
                    return Ok(());
                }
                if let Some(it) = self.prepare(found).await? {
                    prepared.push(it);
                }
                self.update(|status| status.reached = found.ranked_date.map(time));
            }

            let mut nominators: Vec<Id> = Vec::new();
            for nomination in prepared.iter().flat_map(|it| &it.nominations) {
                let user_id = planner_id(nomination.user_id);
                if !nominators.contains(&user_id) {
                    nominators.push(user_id);
                }
            }
            self.look_up_nominators(nominators, &names).await?;
            let mut imported = current.imported;
            for it in &prepared {
                if self.insert(it).await? {
                    imported += 1;
                }
            }

            let last_day = page
                .beatmapsets
                .last()
                .and_then(|it| it.ranked_date)
                .map(|it| time(it).date());
            // A new search from the last day reached, before osu! stops at 10,000 results. Who was seen of that day is
            // skipped.
            let restart = current.pages + 1 >= self.settings.pages_per_search
                && page.cursor_string.is_some()
                && last_day.is_some()
                && last_day != current.since;
            let count = |check: fn(&Prepared) -> bool| {
                i32::try_from(prepared.iter().filter(|it| check(it)).count()).unwrap_or(i32::MAX)
            };
            current = Progress {
                since: if restart { last_day } else { current.since },
                cursor: if restart {
                    None
                } else {
                    page.cursor_string.clone()
                },
                pages: if restart { 0 } else { current.pages + 1 },
                done: page.cursor_string.is_none() || page.beatmapsets.is_empty(),
                seen: current.seen + i32::try_from(page.beatmapsets.len()).unwrap_or(i32::MAX),
                imported,
                asked_about: current.asked_about + count(|it| it.asked_about),
                checked: current.checked + count(|it| it.checked),
                disagreed: current.disagreed + count(|it| it.disagreed),
                ..current
            };
            self.progress.save_progress(&current).await?;
            self.update(|status| {
                status.seen = current.seen;
                status.imported = current.imported;
                status.asked_about = current.asked_about;
                status.checked = current.checked;
                status.disagreed = current.disagreed;
                status.done = current.done;
            });
        }

        if current.done && !self.stopping() {
            self.guess_modes().await?;
        }
        Ok(())
    }

    /// Reads every nomination, reset and disqualification of osu!, a month at a time, until today
    async fn read_nominations(&self) -> Result<()> {
        let mut current = self.progress.find_progress().await?;
        if current.nominations_done || current.done {
            return Ok(());
        }

        self.update(|status| status.phase = Some(Phase::Nominations));
        let mut from = current
            .nominations_from
            .unwrap_or(self.settings.nominations_since);
        let end = self.today();

        while from <= end {
            let until = last_day_of_month(from).min(end);
            for kind in NOMINATION_TYPES {
                let mut page = 1;
                loop {
                    if self.stopping() {
                        // The month is read again
                        return Ok(());
                    }
                    if page > MAX_PAGES_PER_MONTH {
                        return Err(ServiceError::unavailable(format!(
                            "osu! gave more than {MAX_PAGES_PER_MONTH} pages of {} from {from}",
                            kind.osu_name()
                        )));
                    }
                    let found = self
                        .find_nomination_history(from, until, kind, page)
                        .await?
                        .events;
                    let events: Vec<NominationEvent> =
                        found.iter().filter_map(to_nomination_event).collect();
                    self.progress.save_nominations(&events).await?;
                    page += 1;
                    if found.len() < EVENTS_PER_PAGE as usize {
                        break;
                    }
                }
            }

            from = until.plus_days(1);
            current.nominations_from = Some(from);
            self.progress.save_progress(&current).await?;
            self.update(|status| status.nominations_reached = Some(until));
        }

        self.progress
            .save_progress(&Progress {
                nominations_done: true,
                ..current
            })
            .await?;
        Ok(())
    }

    /// Asks osu! again after a call that failed on the way or on the side of osu!, like one that took too long, as a run
    /// takes an hour or more. An answer it can't read stays the same, so that stops it at once.
    async fn find_nomination_history(
        &self,
        from: Date,
        until: Date,
        kind: BeatmapsetEventType,
        page: u32,
    ) -> Result<BeatmapsetEvents> {
        let mut attempt = 1;
        loop {
            self.pace().await;
            let token = self.token().await?;
            match self
                .osu
                .find_nomination_history(&token, civil(from), civil(until), kind, page)
                .await
            {
                Ok(found) => return Ok(found),
                Err(error) if attempt < ATTEMPTS && !self.stopping() && worth_retrying(&error) => {
                    tracing::warn!("Asking osu! again after: {error}");
                    attempt += 1;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Who nominated a ranked beatmap set at last: who nominated it after its last reset or disqualification. `None` when
    /// that doesn't add up: as many as osu! says it has now, or 2 or 3 on the old ones of which osu! doesn't say it.
    async fn find_from_nominations(
        &self,
        found: &BeatmapSet,
    ) -> Result<Option<Vec<CurrentNomination>>> {
        let mut events = self
            .progress
            .find_nominations(&planner_id(found.id))
            .await?;
        events.sort_by(|a, b| a.at.cmp(&b.at).then(a.id.cmp(&b.id)));
        let after_reset = match events
            .iter()
            .rposition(|it| it.kind == NominationKind::Reset)
        {
            Some(reset) => &events[reset + 1..],
            None => &events[..],
        };

        // By who nominated, in the order first seen, with the gamemodes of their last nomination
        let mut by_user: Vec<(&Id, &Option<Vec<String>>)> = Vec::new();
        for event in after_reset
            .iter()
            .filter(|it| it.kind == NominationKind::Nominate)
        {
            let Some(user_id) = &event.user_id else {
                continue;
            };
            match by_user.iter_mut().find(|(it, _)| *it == user_id) {
                Some(known) => known.1 = &event.modes,
                None => by_user.push((user_id, &event.modes)),
            }
        }
        let nominations: Vec<CurrentNomination> = by_user
            .into_iter()
            .filter_map(|(user_id, modes)| {
                Some(CurrentNomination {
                    rulesets: modes.clone(),
                    reset: false,
                    user_id: osu_id(user_id)?,
                })
            })
            .collect();

        let expected = found
            .nominations_summary
            .as_ref()
            .and_then(|it| it.current)
            .unwrap_or(0);
        let adds_up = if expected > 0 {
            nominations.len() == expected as usize
        } else {
            (2..=3).contains(&nominations.len())
        };
        Ok(adds_up.then_some(nominations))
    }

    /// `None` when it isn't imported
    async fn prepare(&self, found: &BeatmapSet) -> Result<Option<Prepared>> {
        // Loved and anything else not ranked is left out, and what the planner has already stays as it is
        if !matches!(found.ranked, 1 | 2)
            || self.beatmaps.find_by_id(&planner_id(found.id)).is_some()
        {
            return Ok(None);
        }

        let from_nominations = self.find_from_nominations(found).await?;
        if let Some(nominations) = &from_nominations {
            let told = self.told.fetch_add(1, Ordering::SeqCst) + 1;
            if !told.is_multiple_of(self.settings.check_every.max(1)) {
                return Ok(Some(Prepared::new(found.clone(), nominations.clone())));
            }
        }

        self.pace().await;
        let token = self.token().await?;
        let beatmap_set = self
            .osu
            .find_beatmap_with_id(&token, found.id, OsuWait::Background)
            .await?;
        let Some(from_nominations) = from_nominations else {
            // From before osu! kept who nominated, which says nothing about the nominators
            return Ok(beatmap_set
                .filter(|it| !it.current_nominations.is_empty())
                .map(|it| {
                    let nominations = it.current_nominations.clone();
                    Prepared {
                        asked_about: true,
                        ..Prepared::new(it, nominations)
                    }
                }));
        };
        let Some(beatmap_set) = beatmap_set else {
            return Ok(Some(Prepared::new(found.clone(), from_nominations)));
        };

        let they_tell = ids_of(&from_nominations);
        let osu = ids_of(&beatmap_set.current_nominations);
        let disagreed = they_tell != osu;
        if disagreed {
            tracing::warn!(
                "Beatmap set {}: its nominations tell of {they_tell:?}, osu! of {osu:?}",
                found.id
            );
        }
        // What osu! tells of the beatmap set itself is what counts
        let nominations = beatmap_set.current_nominations.clone();
        Ok(Some(Prepared {
            checked: true,
            disagreed,
            ..Prepared::new(beatmap_set, nominations)
        }))
    }

    /// True when it was added
    async fn insert(&self, prepared: &Prepared) -> Result<bool> {
        let beatmap_set = &prepared.beatmap_set;

        // Nobody waits for it, so the name osu! gives is enough for the mapper
        self.users
            .save_all_missing(
                vec![User::new(
                    planner_id(beatmap_set.user_id),
                    &beatmap_set.creator,
                    Vec::new(),
                )],
                true,
            )
            .await?;

        let mut modes: Vec<Gamemode> = Vec::new();
        for difficulty in &beatmap_set.beatmaps {
            let mode = from_osu_gamemode(difficulty.mode);
            if !modes.contains(&mode) {
                modes.push(mode);
            }
        }
        let main_gamemodes = find_main_gamemodes(beatmap_set);
        let main = main_gamemodes
            .as_ref()
            .and_then(|it| it.first().copied())
            .or_else(|| modes.first().copied())
            .unwrap_or(Gamemode::Osu);

        // Like a map in Kotlin: in the order first put, the last value
        let mut certain: Vec<(Id, Vec<Gamemode>)> = Vec::new();
        let mut put = |user_id: Id, told: Vec<Gamemode>| match certain
            .iter_mut()
            .find(|(it, _)| *it == user_id)
        {
            Some(known) => known.1 = told,
            None => certain.push((user_id, told)),
        };
        let mut unknown: Vec<Id> = Vec::new();
        for nomination in &prepared.nominations {
            let user_id = planner_id(nomination.user_id);
            let told: Vec<Gamemode> = nomination
                .rulesets
                .iter()
                .flatten()
                .filter_map(|it| gamemode(it))
                .collect();
            if !told.is_empty() {
                put(user_id, told);
            } else if modes.len() <= 1 {
                put(user_id, vec![main]);
            } else {
                unknown.push(user_id);
            }
        }

        let ranked_at = time(beatmap_set.ranked_date.unwrap_or(beatmap_set.last_updated));
        let guess = HistoryGuess {
            beatmap_id: planner_id(beatmap_set.id),
            modes,
            main,
            certain,
            unknown,
            year: ranked_at.date().year(),
        };
        // Until the gamemodes are worked out, whoever is unknown nominated the main gamemode
        let mut gamemodes: Vec<BeatmapGamemode> = if guess.unknown.is_empty() {
            let mut by_mode: Vec<(Gamemode, Vec<Id>)> = Vec::new();
            for (user_id, told) in &guess.certain {
                for mode in told {
                    match by_mode.iter_mut().find(|(it, _)| it == mode) {
                        Some((_, ids)) => {
                            if !ids.contains(user_id) {
                                ids.push(user_id.clone());
                            }
                        }
                        None => by_mode.push((*mode, vec![user_id.clone()])),
                    }
                }
            }
            by_mode
                .into_iter()
                .map(|(mode, ids)| {
                    BeatmapGamemode::new(
                        mode,
                        ids.into_iter()
                            .map(|it| BeatmapNominator::new(it, true))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect()
        } else {
            mode_guesser::assign(&guess, &Votes::default())
        };
        gamemodes.sort_by_key(|it| it.gamemode);
        let added_modes: Vec<Gamemode> = gamemodes.iter().map(|it| it.gamemode).collect();

        let beatmap = Beatmap {
            osu_id: guess.beatmap_id.clone(),
            artist: beatmap_set.artist.as_str().into(),
            title: beatmap_set.title.as_str().into(),
            note: "".into(),
            mapper: beatmap_set.creator.as_str().into(),
            mapper_id: planner_id(beatmap_set.user_id),
            status: BeatmapStatus::Ranked,
            gamemodes: gamemodes.into(),
            date_added: ranked_at,
            date_updated: time(beatmap_set.last_updated),
            date_ranked: Some(ranked_at),
            main_gamemodes: main_gamemodes.map(Into::into),
        };

        if self.beatmaps.insert_if_missing(beatmap).await?.is_some() {
            return Ok(false);
        }
        if !guess.unknown.is_empty() {
            self.progress.save_guess(&guess).await?;
        }
        self.events
            .insert(&BeatmapEvent {
                gamemodes: added_modes,
                status: Some(BeatmapStatus::Ranked),
                ..BeatmapEvent::new(guess.beatmap_id, BeatmapEventType::Added, Time::now())
            })
            .await?;
        Ok(true)
    }

    /// Nominators the planner doesn't know well are asked of osu!, 50 at once. Restricted ones get the name the staff log
    /// knows them by.
    async fn look_up_nominators(
        &self,
        user_ids: Vec<Id>,
        names: &HashMap<Id, Box<str>>,
    ) -> Result<()> {
        // Someone in a group or marked as former is known well enough. Anybody else may only have been seen as a mapper so far,
        // with the name of the search and no roles, or be restricted. Each of those is asked about once, not for every beatmap.
        let unknown: Vec<Id> = {
            let mut looked_up = self.looked_up.lock();
            user_ids
                .into_iter()
                .filter(|user_id| {
                    let well_known = self.users.find_user(user_id).is_some_and(|known| {
                        known.restricted != Some(true)
                            && known
                                .gamemodes
                                .iter()
                                .any(|it| it.role.can_nominate() || it.role == Role::Former)
                    });
                    !well_known && looked_up.insert(user_id.clone())
                })
                .collect()
        };

        for batch in unknown.chunks(USERS_PER_CALL) {
            self.pace().await;
            let token = self.token().await?;
            let found = self
                .user_service
                .force_find_users_by_ids(&token, batch)
                .await?;
            if found.is_empty() {
                // osu! gave no clear answer, they are asked about again with a later beatmap
                let mut looked_up = self.looked_up.lock();
                for user_id in batch {
                    looked_up.remove(user_id);
                }
            }
            for user in found.iter().filter(|it| it.restricted == Some(true)) {
                if let Some(name) = names.get(&user.osu_id)
                    && user.username != *name
                {
                    self.users
                        .save_user(User {
                            username: name.clone(),
                            ..(**user).clone()
                        })
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// Works out who nominated which gamemode of every ranked beatmap osu! didn't tell it of
    async fn guess_modes(&self) -> Result<()> {
        self.update(|status| status.phase = Some(Phase::Modes));
        let guesses = self.progress.find_guesses().await?;
        let ranked = self.beatmaps.find_all(is_ranked);
        let votes = mode_guesser::find_votes(
            ranked.iter().map(|it| &**it),
            &guesses,
            &self.role_history.find_all().await?,
        );
        let mut changed = 0;

        for guess in &guesses {
            let gamemodes = mode_guesser::assign(guess, &votes);
            let result = self
                .beatmaps
                .modify(&guess.beatmap_id, |current| {
                    // Corrected by hand once a gamemode is no longer marked as guessed, or its nominators changed, which stays
                    // as it is
                    let untouched = current.gamemodes.iter().all(|it| it.guessed)
                        && nominators_of(&current.gamemodes) == nominators_of(&gamemodes);
                    (untouched && *current.gamemodes != *gamemodes).then(|| Beatmap {
                        gamemodes: gamemodes.clone().into(),
                        ..current.clone()
                    })
                })
                .await?;
            if result.is_some() {
                changed += 1;
            }
        }

        tracing::info!(
            "Worked out the gamemodes of the nominators of {} ranked beatmaps, {changed} changed",
            guesses.len()
        );
        let ranked = self.beatmaps.find_all(is_ranked);
        self.user_service
            .mark_former_nominators(ranked.iter().map(|it| &**it))
            .await?;
        let guessed = i32::try_from(guesses.len()).unwrap_or(i32::MAX);
        self.update(|status| status.guessed = guessed);
        Ok(())
    }
}
