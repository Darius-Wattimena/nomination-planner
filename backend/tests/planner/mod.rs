//! The services of phase 5 on a database of their own and a fake osu!, like `Planner` of the Kotlin tests. Each test file
//! that uses it starts with `mod common; mod fake_osu; mod planner;`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use bnplanner::discord::{self, DiscordClient, Embed};
use bnplanner::model::{Beatmap, Gamemode, Id, Role, User, UserGamemode};
use bnplanner::osu::{FakeClock, OsuClient};
use bnplanner::service::Services;
use jiff::Timestamp;

use crate::common::TestDb;
use crate::fake_osu::FakeOsu;

/// A message to Discord
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub description: String,
    pub color: discord::EmbedColor,
    pub confidential: bool,
    pub gamemodes: Vec<discord::Gamemode>,
    pub thumbnail: Option<String>,
    /// The text of the footer: who did it
    pub footer: Option<String>,
    pub title: Option<String>,
}

impl Sent {
    pub fn new(
        description: &str,
        color: discord::EmbedColor,
        gamemodes: &[discord::Gamemode],
        thumbnail: &str,
        footer: &str,
        title: &str,
    ) -> Self {
        Sent {
            description: description.to_owned(),
            color,
            confidential: true,
            gamemodes: gamemodes.to_vec(),
            thumbnail: (!thumbnail.is_empty()).then(|| thumbnail.to_owned()),
            footer: Some(footer.to_owned()),
            title: (!title.is_empty()).then(|| title.to_owned()),
        }
    }
}

/// Remembers every message instead of sending it
#[derive(Default)]
pub struct RecordingDiscord {
    sent: Mutex<Vec<(Embed, bool, Vec<discord::Gamemode>)>>,
}

impl RecordingDiscord {
    pub fn sent(&self) -> Vec<Sent> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|(embed, confidential, gamemodes)| Sent {
                description: embed.description.clone(),
                color: color_of(embed.color),
                confidential: *confidential,
                gamemodes: gamemodes.clone(),
                thumbnail: embed.thumbnail.as_ref().map(|it| it.url.clone()),
                footer: embed.footer.as_ref().map(|it| it.text.clone()),
                title: embed.title.clone(),
            })
            .collect()
    }

    pub fn single(&self) -> Sent {
        let sent = self.sent();
        assert_eq!(1, sent.len(), "Expected one message but got {sent:?}");
        sent.into_iter().next().unwrap()
    }

    pub fn clear(&self) {
        self.sent.lock().unwrap().clear();
    }
}

fn color_of(value: u32) -> discord::EmbedColor {
    use discord::EmbedColor::*;
    [Green, Blue, Orange, Red, Aqua, Purple, Gold, Grey]
        .into_iter()
        .find(|it| it.value() == value)
        .unwrap_or_else(|| panic!("a colour the services use, not {value}"))
}

impl RecordingDiscord {
    /// The embeds as sent
    pub fn embeds(&self) -> Vec<Embed> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|it| it.0.clone())
            .collect()
    }
}

/// The gamemode emojis of the recorded messages: `<:mode_osu:1>`, `<:mode_taiko:2>`, `<:mode_catch:3>`, `<:mode_mania:4>`
pub fn icons() -> discord::ModeIcons {
    discord::ModeIcons::with_ids(["1", "2", "3", "4"])
}

impl DiscordClient for RecordingDiscord {
    fn send_embed(&self, embed: Embed, confidential: bool, gamemodes: &[discord::Gamemode]) {
        self.sent
            .lock()
            .unwrap()
            .push((embed, confidential, gamemodes.to_vec()));
    }

    fn icons(&self) -> discord::ModeIcons {
        icons()
    }
}

/// Every service on an empty database (or the seed) and a fake osu!, with a clock that only moves when something sleeps
pub struct Planner {
    pub services: Services,
    pub osu: FakeOsu,
    pub clock: Arc<FakeClock>,
    pub discord: Arc<RecordingDiscord>,
    pub test: TestDb,
}

impl Planner {
    pub async fn new() -> Self {
        Self::on(TestDb::new().await).await
    }

    pub async fn with_seed() -> Self {
        Self::on(TestDb::with_seed().await).await
    }

    pub async fn on(test: TestDb) -> Self {
        let osu = FakeOsu::start().await;
        let clock = Arc::new(FakeClock::new(
            Timestamp::now().round(jiff::Unit::Millisecond).unwrap(),
        ));
        let discord = Arc::new(RecordingDiscord::default());
        let client = Arc::new(OsuClient::with_clock(osu.settings(), clock.clone()));
        let services = Services::with_osu(&test.db, client, discord.clone(), clock.clone())
            .await
            .expect("the services start");
        Planner {
            services,
            osu,
            clock,
            discord,
            test,
        }
    }

    pub async fn user(&self, id: &str, username: &str, gamemodes: &[UserGamemode]) -> User {
        let user = User::new(id, username, gamemodes.to_vec());
        self.services.users.save_user(user.clone()).await.unwrap();
        user
    }

    pub async fn save(&self, beatmap: Beatmap) -> Beatmap {
        self.services
            .beatmaps
            .insert_one(beatmap.clone())
            .await
            .unwrap();
        beatmap
    }

    pub fn stored(&self, id: &str) -> Beatmap {
        (*self
            .services
            .beatmaps
            .find_by_id(&Id::from(id))
            .unwrap_or_else(|| panic!("beatmap {id} is on the planner")))
        .clone()
    }

    pub fn find_user(&self, id: &str) -> Option<User> {
        self.services
            .users
            .find_user(&Id::from(id))
            .map(|it| (*it).clone())
    }

    /// The users, by id
    pub fn users(&self) -> Vec<User> {
        let mut users: Vec<User> = self
            .services
            .users
            .all_users()
            .iter()
            .map(|it| (**it).clone())
            .collect();
        users.sort_by(|a, b| a.osu_id.cmp(&b.osu_id));
        users
    }

    /// The beatmaps, by id
    pub fn beatmaps(&self) -> Vec<Beatmap> {
        let mut beatmaps: Vec<Beatmap> = self
            .services
            .beatmaps
            .list()
            .iter()
            .map(|it| (**it).clone())
            .collect();
        beatmaps.sort_by(|a, b| a.osu_id.cmp(&b.osu_id));
        beatmaps
    }

    /// The planner's own token
    pub fn token(&self) {
        self.osu.token("own", 86400);
    }

    /// The request lines of the api, the users and beatmap sets, without the token
    pub fn get_calls(&self) -> Vec<String> {
        self.osu
            .calls()
            .into_iter()
            .filter(|it| it.starts_with("GET"))
            .collect()
    }

    pub fn now(&self) -> bnplanner::model::Time {
        bnplanner::model::Time::from_millis(
            bnplanner::osu::Clock::now(&*self.clock).as_millisecond(),
        )
    }
}

pub fn nominator(gamemode: Gamemode) -> UserGamemode {
    UserGamemode::new(gamemode, Role::Nominator)
}

pub fn former(gamemode: Gamemode) -> UserGamemode {
    UserGamemode::new(gamemode, Role::Former)
}

pub fn id(text: &str) -> Id {
    Id::from(text)
}

pub fn ids(texts: &[&str]) -> Vec<Id> {
    texts.iter().map(|it| Id::from(*it)).collect()
}

/// A beatmap set of osu!, like `FakeOsu.beatmap` of the Kotlin tests with all of its settings
pub struct OsuBeatmap {
    pub id: u32,
    pub artist: String,
    pub title: String,
    pub creator: String,
    pub user_id: u32,
    pub ranked: i32,
    pub ranked_date: Option<String>,
    pub nominations: String,
    pub summary: String,
    pub last_updated: String,
    /// The gamemode of each difficulty, by the host
    pub difficulties: Vec<&'static str>,
}

impl OsuBeatmap {
    pub fn new(id: u32) -> Self {
        OsuBeatmap {
            id,
            artist: format!("Artist {id}"),
            title: format!("Title {id}"),
            creator: "Mapper".to_owned(),
            user_id: 10,
            ranked: 0,
            ranked_date: None,
            nominations: "[]".to_owned(),
            summary: "null".to_owned(),
            last_updated: "2024-05-06T07:08:09Z".to_owned(),
            difficulties: vec!["osu"],
        }
    }

    pub fn respond(&self, osu: &FakeOsu) {
        osu.respond(
            &format!("GET /api/v2/beatmapsets/{}", self.id),
            200,
            self.body(),
        );
    }

    /// What osu! answers about it
    pub fn body(&self) -> String {
        let ranked_date = self
            .ranked_date
            .as_ref()
            .map_or_else(|| "null".to_owned(), |it| format!("\"{it}\""));
        let difficulties: Vec<String> = self
            .difficulties
            .iter()
            .map(|mode| {
                format!(
                    r#"{{"total_length":100,"user_id":{},"mode":"{mode}","version":"Hard","bpm":180.5}}"#,
                    self.user_id
                )
            })
            .collect();
        format!(
            r#"{{"id":{},"artist":{},"title":{},"creator":{},"user_id":{},"ranked":{},"ranked_date":{ranked_date},
"last_updated":"{}","play_count":5,"current_nominations":{},"nominations_summary":{},"beatmaps":[{}]}}"#,
            self.id,
            serde_json::to_string(&self.artist).unwrap(),
            serde_json::to_string(&self.title).unwrap(),
            serde_json::to_string(&self.creator).unwrap(),
            self.user_id,
            self.ranked,
            self.last_updated,
            self.nominations,
            self.summary,
            difficulties.join(",")
        )
    }
}

/// A current nomination of a beatmap set
pub fn nomination(user: u32, modes: &[&str]) -> String {
    let modes: Vec<String> = modes.iter().map(|it| format!("\"{it}\"")).collect();
    format!(
        r#"{{"beatmapset_id":1,"rulesets":[{}],"reset":false,"user_id":{user}}}"#,
        modes.join(",")
    )
}

pub fn nominations(nominations: &[String]) -> String {
    format!("[{}]", nominations.join(","))
}
