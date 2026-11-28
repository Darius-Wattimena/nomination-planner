# Rewriting the backend in Rust

The Kotlin backend (Spring Boot on Beanstalk's Tomcat, about 7,000 lines in 89 files, 437 tests) is rewritten in Rust, to make
the server as light as it can be: little memory, no garbage collector, a single small binary that starts at once.

The website, the MongoDB data and the API stay the same. There is only a beta today and no production yet, and the Kotlin backend
is years old, so there is no period with both: the Rust backend is the planner's only backend, the beta moves to it once, and
production runs it from the start. The Kotlin backend is removed (phase 10); its last commit is the local tag
`kotlin-backend-final` (`git checkout kotlin-backend-final` to look at it).

## Goals

- **Same API.** Every endpoint answers with the same JSON, so the website doesn't change. Checked by recorded answers of the Kotlin
  backend (see [Checking it behaves the same](#checking-it-behaves-the-same)).
- **Same data.** It reads and writes the MongoDB documents as they are, so moving the beta needs no migration.
- **Light.** Under 100 MB of memory with all of osu!'s ranked history (about 65,000 beatmaps) in memory, measured, not estimated.
  The Kotlin backend takes about 500 MB today.
- **Nothing lost.** Every behaviour the Kotlin tests describe has a Rust test.
- **Quiet when idle.** It doesn't write or wake anyone for work that changed nothing (tier 1 of the efficiency roadmap, built in
  from the start instead of fixed afterwards).

Not goals: new features, a new API shape, or changing the website. Those come after the switch.

## The stack

| Need | Choice | Why |
|---|---|---|
| Async runtime | `tokio` | The standard, everything below builds on it |
| HTTP server | `axum` with `tower-http` (CORS, compression, request logging) | Small, fast, well maintained, plain functions as handlers |
| MongoDB | the official `mongodb` driver with `serde` | Async, maintained by MongoDB, maps documents to structs |
| HTTP client (osu!, Discord) | `reqwest` with `rustls` | No OpenSSL needed on Windows or Linux |
| osu! login | `oauth2` | The authorization code flow with state checking |
| Sessions | `tower-sessions`, kept in memory and written to MongoDB only when they change | Avoids the read and write on every request the Kotlin backend does |
| JSON | `serde` / `serde_json` | Field names and leaving out empty fields match Jackson's |
| Times | `jiff` or `chrono` | Written as Jackson writes them, see [Details that must match](#details-that-must-match) |
| Discord | interactions over HTTP with `ed25519-dalek` for the signature, messages with `reqwest`, `tokio-tungstenite` for a presence-only gateway connection | Commands don't depend on a connection, see [Decisions](#decisions) |
| Logging | `tracing` with `tracing-subscriber` | Plain lines for CloudWatch, no colour codes |
| Configuration | the same keys as `application.yml`, from a file, environment variables and `/etc/bnplanner/secrets.yml` | Beanstalk settings and secrets stay where they are |
| Scheduling | `tokio` intervals, and `cron` for the weekly summary | No framework needed for five jobs |
| Tests | `tokio` tests on the local MongoDB, a throwaway database per test, a fake osu! server on a random port | Same approach as the Kotlin tests |

Exact crate versions are picked when the project starts, the latest stable of each.

### How the data is kept in memory

The planner keeps every beatmap and user in memory, as the Kotlin backend does. That is what makes it fast, and it's most of its
memory. In Rust it can be much smaller:

- osu! ids as numbers (`u32`) instead of strings, turned back into strings in the JSON.
- Times as one number each instead of an object.
- Small fixed-size structs instead of many small objects, and no copies of the same id per beatmap.
- The ranked feed and the planner feed kept as gzipped JSON, sent as they are with an `ETag`.

## The layout

The Rust backend was built next to the Kotlin one in `backend-rs/`, so both could run and be compared during the rewrite. With
the Kotlin backend removed it is `backend/`; the phases below still say `backend-rs/` where they were written then.

```
backend/
  Cargo.toml
  src/
    main.rs          starts everything
    config.rs        the settings: defaults, a file, secrets, environment
    model/           beatmaps, users, roles, events, osu! and Discord types
    store/           MongoDB documents, the in-memory caches, the change log
    osu/             the osu! client, rate limit, jobs queue
    discord/         sending messages, slash commands
    auth/            osu! login, sessions, CSRF, roles
    service/         the planner's rules: beatmaps, users, sync, feeds, imports
    routes/          one file per controller of today
    tasks/           background sync, following events and groups, weekly summary
  tests/             one file per Kotlin test class, with the same test names
```

## Phases

Each phase ends with its tests green and is merged on its own. The beta kept running the Kotlin backend throughout.

### 0. Groundwork

- [x] `backend-rs/` with the layout above, configuration, logging, the MongoDB connection and `/actuator/health`.
      Configuration is read without a config crate, as neither matches keys the way Spring does (`osu.clientId`,
      `login.website-url`, the secrets as JSON with dotted keys).
- [x] CI: `cargo fmt --check`, `cargo clippy`, `cargo test` against a MongoDB service, and a release build for arm64 (Graviton) on
      GitHub's arm runners.
- [x] Record the Kotlin backend's answers: a script that fills a test database with known beatmaps, users and events, calls every
      endpoint as each role, and saves the answers as files. These become the reference the Rust backend is checked against.
      Done in `contract/`: 316 steps, checked by every Kotlin test run while it existed, so it couldn't drift from them. They
      stay as the reference the replay checks.

### 1. Data

- [x] Models, and reading and writing the MongoDB documents exactly as `StoredBeatmap` and the other datasources do.
- [x] The in-memory caches of beatmaps and users, the change log, the sorted views and the indexes.
- [x] Port the datasource tests. 65,000 beatmaps take 24.4 MB in the cache, 376 bytes each.

### 2. Reading

- [x] `/v2/session` (also when not logged in), the planner feed and its long-poll, the ranked feed, former nominators. The
      ranked feed is kept gzipped and sent as it is with an `ETag` (and `304` for a browser that has it).
- [x] Beatmaps: one, its history, the table and its count. Pairings of a profile, from an index of who nominated what.
- [x] Recorded answers match: every reading step before the first change (015–095), 138 of 316 steps in all. The reads after
      a change wait for phase 4 and 5.
- [x] Logging in with the users in MongoDB, asking osu! about whoever logs in (a minimal `forceFindUserById`, replaced by
      phase 5's `UserService`).

### 3. Logging in

- [x] osu! login with OAuth2 and PKCE, the callback, logout.
- [x] Sessions, cached in memory, with the same lifetime and cookie settings (`SameSite=Lax`, secure behind https), no session
      before someone logs in.
- [x] CSRF with the `X-CSRF-Token` header as today, CORS for the website.
- [x] Roles: viewer, editor, admin and developer, worked out from osu! groups like `RoleUtil`.
- [x] The osu! tokens of logged-in users, stored like `OsuLoginStore`, so their actions use their own token.

### 4. Changing things

- [x] Adding, deleting and syncing a beatmap, its status, nominators and note, interests on a profile.
- [x] The history of each beatmap (events), and the Discord messages these send.

### 5. osu!

- [x] The osu! client with its rate limit, waiting and backing off, and a reusable fake osu! server for tests.
- [x] The jobs queue.
- [x] Syncing users and beatmaps, importing missing ones, following beatmap events and groups, the role history. A sync
      where osu! reports nothing new writes, marks and sends nothing.
- [ ] Background sync at a lower rate, since following events already catches most changes (left as Kotlin's 6 a minute;
      decide after measuring in production).

### 6. Discord

- [x] Sending messages over Discord's REST API, receiving slash commands as HTTP interactions with the signature checked, and
      registering the commands (`cargo run --bin register-discord-commands`).
- [x] The commands' work in the planner (`src/discord/planner.rs`, on the store of the `discord` collection), the real client
      wired into `build` when `discord.enabled`, and the messages compared with Kotlin's in the contract replay.
- [x] The weekly summary, its schedule and preview, and the admin sync endpoints.

### 7. Developer tools

- [x] Export and import of ranked beatmaps, read in batches, in the same format as Kotlin's both ways.
- [x] The ranked history import: nominations, beatmaps, working out modes, the staff log.

### 8. Trying it before it runs for real

Rewritten when the user decided there is no switch period: with no production yet, there is no production data to run side by
side on, and no Kotlin production to compare with.

- [x] The replay of `contract/` answers all 316 steps like Kotlin, the intended differences in
      `backend/tests/contract/intended.md`.
- [ ] A rehearsal on a throwaway Beanstalk environment with a copy of the beta's database, everything that writes or posts
      turned off, before moving the beta (`docs/rust-switch.md`).
- [ ] Measure memory, CPU and startup with the whole ranked history loaded, on the beta once it runs Rust.

### 9. The beta to Rust, production on Rust

Rewritten for the same decision: no switch and way back, but a one-time move of the beta and a production that starts on Rust.
The runbook is [`docs/rust-switch.md`](rust-switch.md).

- [x] Prepared without deploying: the bundle (`backend/bundle.sh`), `.platform/` for the Amazon Linux platform with a
      `Procfile`, the runbook.
- [x] `infra/planner.yml` runs only the Rust backend (Go platform, `PORT`, upper-case setting names), and the Release workflow
      is the one way to deploy, with the health wait and going back to the previous version.
- [ ] Move the beta once: `infra/planner.yml` replaces `bnplanner-beta` (Tomcat) with `bnplanner-beta-rs`, Discord's
      Interactions Endpoint URL, the global slash commands. Everyone logs in once more.
- [ ] Create production with the same template, on Rust from the start.
- [ ] Pick the instance size on what was measured, possibly a t4g.micro.

### 10. Cleaning up

- [x] The Kotlin backend, its CI workflow and run configurations, the `BackendLanguage` choice, the Deploy (Rust) workflow, the
      Tomcat check and the replay's Kotlin mode are removed; `backend-rs/` is renamed to `backend/`, the staff log moved into it.
      The last commit with Kotlin is the local tag `kotlin-backend-final`.

## Checking it behaves the same

The replay of `contract/` runs with `cargo test --test contract` and writes `backend/target/contract-report.md`. Steps that
pass are listed in `backend/tests/contract/passing.txt`, so one that passed can't quietly break later. Where the Rust backend answers
differently on purpose, the step and its answer are in `backend/tests/contract/intended.md`, the only place for such
differences.

Three things together:

1. **Ported tests.** Each Kotlin test class gets a Rust test file with the same test names, so it's easy to see what's covered.
2. **Recorded answers.** The Kotlin backend's answers to every endpoint, for each role, on a known database. The Rust backend must
   give the same JSON (times compared as times, not as text).
3. **A rehearsal on the beta's data.** Before the beta moves, the Rust backend runs on a copy of its database (phase 8). Side
   by side on production data was planned here, but there is no production yet.

## Details that must match

- **Leaving out empty fields.** Jackson is set to leave out `null` fields (`default-property-inclusion: non_null`), so a field
  like `guessed` is missing rather than `null`.
- **Times.** Jackson writes times as ISO text, without milliseconds when they are zero. The ranked feed uses seconds instead.
- **Field names.** Mostly camelCase, with exceptions: the ranked feed's one-letter names, and osu!'s snake_case.
- **Error answers.** The status codes and bodies of `DefaultExceptionHandler`, such as the `detail` of an import that failed.
- **Sorting.** The order of beatmaps in tables and feeds (status, then last updated, then id).
- **Tokens.** Feed tokens are opaque to the website, so their format may change, but a token of the Kotlin backend must lead to a
  full update rather than an error.

## Decisions

Made before the start:

1. **Discord: interactions over HTTP.** Discord calls the planner when someone uses a slash command, so there's no connection
   that's always open, as there is with a gateway. The planner's URL is set as the bot's interactions endpoint, and each call's
   signature from Discord is checked (Ed25519). Messages are sent with Discord's REST API.
   *Changed at the user's request, after the switch:* the bot has to show as online, which only a gateway connection does. So
   the backend also keeps a minimal one (`backend/src/discord/presence.rs`): intents 0, presence only, nothing received over it
   is handled. Slash commands stay on HTTP.
2. **Long-polling stays until the switch,** so the website stays exactly the same. Server-sent events come as a next step after.
3. **Deploying: a prebuilt arm64 binary on Beanstalk's Amazon Linux platform** with a `Procfile`, keeping nginx, the hooks in
   `.platform/`, certificates, secrets and CloudFront. Docker only if that platform gets in the way.
4. **Branch: `rust-backend`, from `master`.** Each piece of work happens in its own branch from `rust-backend` and is merged back
   into it once its tests pass.

Made at the end:

5. **No switch period.** There is only a beta and no production yet, so production runs Rust from the start, the beta moves once,
   and there is no going back to Kotlin: going back means the previous Rust version. The Kotlin backend is removed rather than kept
   deployable (tag `kotlin-backend-final`).

## Kotlin quirks found while recording

Recorded as the Kotlin backend behaves today. For each, the Rust backend either copies it or fixes it; fixes that change an
answer the website sees are decided one by one.

1. A missing or wrong CSRF token gets 401 with an empty body instead of 403, so the website thinks the user isn't logged in.
   *Fixed in Rust: 403 "You are not allowed to do this", the standard status and like every refusal of someone logged in, so
   the website reloads the session and retries with the new token. Listed in `backend/tests/contract/intended.md`.*
2. Every anonymous request to a protected endpoint creates a session in MongoDB and a `JSESSIONID`, so anyone can fill the
   `sessions` collection. *Fix in Rust: no session until someone logs in.*
3. Changing a nominator from nobody to nobody still moves `dateUpdated`, wakes every open planner and sends a Discord message.
   *Fix in Rust: a change that changes nothing does nothing.*
4. Syncing a beatmap osu! doesn't know answers 200 with the beatmap unchanged, while adding one answers 404.
5. The answer to adding a beatmap has its times at full precision; reading it back gives milliseconds.
6. The full ranked feed can be up to 30 seconds old right after a ranked beatmap changes.
7. A restricted osu! user can log in, with viewer rights.

Phases 8 and 9 were planned as running side by side on production data and a switch with a way back; they were rewritten once
every other phase was done, for the decision above.

## Risks

- **Behaviour drifting** in years of small rules around nominations, statuses and syncing. Covered by the three checks above.
- **Security of the login.** Spring Security does a lot without being asked: state checking, CSRF, cookie flags, session fixation.
  Each gets its own test, and the login gets a review before the switch.
- **Discord commands** working slightly differently. Each command is compared by hand before the switch.
- **Time.** About 6–12 weeks of focused work. Every phase is useful on its own, and stopping halfway leaves the Kotlin backend as it is.

## Progress

The rebuild is complete: every recorded step of `contract/` is answered the same way by the Rust backend (316 of 316, the
intended differences listed in `backend/tests/contract/intended.md`), with 588 Rust tests. The Kotlin backend is removed and
the Rust one is `backend/`. What's left happens in AWS: the rehearsal, moving the beta, and creating production
([`docs/rust-switch.md`](rust-switch.md)).

| Phase | State |
|---|---|
| 0. Groundwork | done |
| 1. Data | done |
| 2. Reading | done |
| 3. Logging in | done |
| 4. Changing things | done |
| 5. osu! | done |
| 6. Discord | done, not yet tried against the real Discord |
| 7. Developer tools | done |
| 8. Trying it before it runs for real | replay done, rehearsal and measuring not started |
| 9. The beta to Rust, production on Rust | template and workflows done, nothing applied in AWS yet |
| 10. Cleaning up | done |
