//! What happened in a gamemode last week and what needs attention, posted to the public Discord channels of that gamemode.
//! The Kotlin backend's `WeeklySummaryService`.

use std::sync::Arc;

use super::text::{beatmap_title, beatmap_url, escape_markdown, relative_time};
use super::{Result, Services, UserService, discord_gamemodes};
use crate::discord::{DiscordClient, Embed, EmbedColor, EmbedFooter};
use crate::model::{Beatmap, BeatmapStatus, Gamemode, Id, Time};
use crate::osu::Clock;
use crate::store::{BeatmapEventStore, BeatmapStore};

const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;
/// The same as the website calls gone quiet, in days
pub const QUIET_DAYS: i64 = 21;
/// Left out, the same as the website leaves out beatmaps nobody changed for this long, in days
pub const OLD_DAYS: i64 = 90;
pub const WEEK_DAYS: i64 = 7;
pub const MAX_QUIET_SHOWN: usize = 10;
pub const MAX_WAITING_SHOWN: usize = 5;

/// How the summary writes when something happened
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Times {
    /// As a Discord timestamp, which Discord shows in the reader's words, like "3 days ago"
    Discord,
    /// In whole days, like "3 days ago", for the preview on the website
    Text,
}

pub struct WeeklySummaryService {
    beatmaps: Arc<BeatmapStore>,
    events: Arc<BeatmapEventStore>,
    users: Arc<UserService>,
    /// [`crate::discord::NoDiscord`] posts nothing, as Kotlin's `discordClient` being `null`
    discord: Arc<dyn DiscordClient>,
    clock: Arc<dyn Clock>,
}

impl WeeklySummaryService {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        events: Arc<BeatmapEventStore>,
        users: Arc<UserService>,
        discord: Arc<dyn DiscordClient>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        WeeklySummaryService {
            beatmaps,
            events,
            users,
            discord,
            clock,
        }
    }

    /// With the stores, Discord and clock the other services use
    pub fn from_services(services: &Services) -> Self {
        Self::new(
            services.beatmaps.clone(),
            services.events.clone(),
            services.user_service.clone(),
            services.discord.clone(),
            services.clock.clone(),
        )
    }

    fn now(&self) -> Time {
        Time::from_millis(self.clock.now_millis())
    }

    /// For each gamemode, in the order of [`Gamemode::ALL`]
    pub async fn summarize(&self, now: Time, times: Times) -> Result<Vec<(Gamemode, String)>> {
        let mut summaries = Vec::with_capacity(Gamemode::ALL.len());
        for gamemode in Gamemode::ALL.iter().copied() {
            summaries.push((gamemode, self.summarize_mode(gamemode, now, times).await?));
        }
        Ok(summaries)
    }

    /// Everything that would be posted right now, with the gamemode it goes to, the times written out
    pub async fn preview(&self) -> Result<String> {
        self.preview_at(self.now()).await
    }

    pub async fn preview_at(&self, now: Time) -> Result<String> {
        Ok(self
            .summarize(now, Times::Text)
            .await?
            .into_iter()
            .map(|(gamemode, text)| format!("# {}\n{text}", gamemode.osu_name()))
            .collect::<Vec<_>>()
            .join("\n\n"))
    }

    /// Posts the summary of each gamemode to the public channels of that gamemode
    pub async fn post(&self) -> Result<()> {
        self.post_at(self.now()).await
    }

    pub async fn post_at(&self, now: Time) -> Result<()> {
        for (gamemode, text) in self.summarize(now, Times::Discord).await? {
            self.discord.send_embed(
                Embed::new(EmbedColor::Blue)
                    .title(&format!("{} weekly summary", gamemode.osu_name()))
                    .lines([text])
                    .footer(EmbedFooter::planner()),
                false,
                &discord_gamemodes([gamemode]),
            );
        }
        Ok(())
    }

    async fn summarize_mode(&self, gamemode: Gamemode, now: Time, times: Times) -> Result<String> {
        let ago = |time: Time| match times {
            Times::Discord => relative_time(time),
            Times::Text => days_ago(time, now),
        };
        let age = |beatmap: &Beatmap| now.millis() - beatmap.date_updated.millis();
        // Qualified ones only wait for osu!
        let open = self.beatmaps.find_all(|beatmap| {
            beatmap.is_in_progress()
                && beatmap.status != BeatmapStatus::Qualified
                && has_mode(beatmap, gamemode)
                && age(beatmap) < OLD_DAYS * DAY_MILLIS
        });
        let mut quiet: Vec<&Arc<Beatmap>> = open
            .iter()
            .filter(|beatmap| age(beatmap) >= QUIET_DAYS * DAY_MILLIS)
            .collect();
        quiet.sort_by_key(|beatmap| beatmap.date_updated);
        let mut waiting: Vec<&Arc<Beatmap>> = open
            .iter()
            .filter(|beatmap| waits_for_second_nominator(beatmap, gamemode))
            .collect();
        waiting.sort_by_key(|beatmap| beatmap.date_updated);
        let week_ago = now.plus_millis(-WEEK_DAYS * DAY_MILLIS);

        let qualified = self
            .count_reaching(BeatmapStatus::Qualified, gamemode, week_ago)
            .await?;
        let ranked = self
            .count_reaching(BeatmapStatus::Ranked, gamemode, week_ago)
            .await?;

        Ok([
            section(
                &format!("Gone quiet (no change for {QUIET_DAYS}+ days)"),
                &quiet,
                MAX_QUIET_SHOWN,
                "Nothing has gone quiet.",
                |beatmap| format!("{} · changed {}", link(beatmap), ago(beatmap.date_updated)),
            ),
            section(
                "Waiting for a second nominator",
                &waiting,
                MAX_WAITING_SHOWN,
                "Nobody is waiting for a second nominator.",
                |beatmap| {
                    format!(
                        "{} · {} since {}",
                        link(beatmap),
                        escape_markdown(&self.partner_name(beatmap, gamemode)),
                        ago(beatmap.date_updated)
                    )
                },
            ),
            format!("**Last 7 days:** {qualified} qualified · {ranked} ranked"),
        ]
        .join("\n\n"))
    }

    fn partner_name(&self, beatmap: &Beatmap, gamemode: Gamemode) -> String {
        nominator_ids(beatmap, gamemode)
            .filter(|id| !id.is_missing())
            .map(|id| {
                self.users
                    .find_user_by_id(id)
                    .map_or_else(|| "Unknown".to_owned(), |user| user.username.to_string())
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// How many beatmaps of this gamemode on the planner got this status since then
    async fn count_reaching(
        &self,
        status: BeatmapStatus,
        gamemode: Gamemode,
        since: Time,
    ) -> Result<usize> {
        let ids = self.events.find_beatmaps_reaching(status, since).await?;
        Ok(ids
            .iter()
            .filter(|id| {
                self.beatmaps
                    .find_by_id(id)
                    .is_some_and(|beatmap| has_mode(&beatmap, gamemode))
            })
            .count())
    }
}

fn section(
    title: &str,
    found: &[&Arc<Beatmap>],
    max: usize,
    none: &str,
    line: impl Fn(&Beatmap) -> String,
) -> String {
    if found.is_empty() {
        return format!("**{title}**\n{none}");
    }
    let lines: Vec<String> = found
        .iter()
        .take(max)
        .map(|beatmap| format!("- {}", line(beatmap)))
        .collect();
    let more = if found.len() > max {
        format!("\nand {} more", found.len() - max)
    } else {
        String::new()
    };
    format!("**{title}**\n{}{more}", lines.join("\n"))
}

fn has_mode(beatmap: &Beatmap, gamemode: Gamemode) -> bool {
    beatmap.gamemodes.iter().any(|it| it.gamemode == gamemode)
}

fn nominator_ids(beatmap: &Beatmap, gamemode: Gamemode) -> impl Iterator<Item = &Id> {
    beatmap
        .gamemodes
        .iter()
        .filter(move |it| it.gamemode == gamemode)
        .flat_map(|it| it.nominators.iter())
        .map(|nominator| &nominator.nominator_id)
}

/// One nominator and an open spot, in a gamemode that needs two
fn waits_for_second_nominator(beatmap: &Beatmap, gamemode: Gamemode) -> bool {
    let needs_two = beatmap.gamemodes.len() == 1
        || match beatmap.main_gamemodes.as_deref() {
            None | Some([]) => true,
            Some(main) => main.contains(&gamemode),
        };
    needs_two
        && nominator_ids(beatmap, gamemode)
            .filter(|id| id.is_missing())
            .count()
            == 1
}

/// Whole days since then, like `Duration.toDays`
fn days_ago(time: Time, now: Time) -> String {
    match (now.millis() - time.millis()) / DAY_MILLIS {
        0 => "today".to_owned(),
        1 => "1 day ago".to_owned(),
        days => format!("{days} days ago"),
    }
}

fn link(beatmap: &Beatmap) -> String {
    format!(
        "[{}]({})",
        escape_markdown(&beatmap_title(beatmap)),
        beatmap_url(beatmap)
    )
}
