# Discord: commands over HTTP, a gateway only to be online

The Kotlin backend kept a connection to Discord open all the time (JDA's gateway) to hear slash commands. The Rust backend
doesn't hear them there: Discord POSTs each slash command to the planner, signed with the application's key, and the planner
posts its messages with Discord's REST API. It still opens a gateway connection, but only so the bot shows as **online**
(`presence.rs`); nothing arrives or is handled over it. See decision 1 of [`docs/rust-rewrite.md`](../../../docs/rust-rewrite.md).

| File | What it does |
|---|---|
| `client.rs` | `DiscordClient`: the planner's messages, queued and posted in the background to each channel that follows them. `NoDiscord` when Discord is off. |
| `interactions.rs` | `POST /v2/discord/interactions`: checks the signature, answers PINGs, turns `/planner register` and `/planner remove` into calls of `DiscordCommands`. |
| `planner.rs` | The planner's side: `DiscordCommands` and `DiscordListeners` on the store of the `discord` collection (`store::discord_listeners`), as `DiscordBotHandler` and `DiscordBotClient` used `DiscordEventListenerDataSource`. |
| `commands.rs` | Registers `/planner` with Discord. |
| `rest.rs` | Calls to Discord's API with the bot token, waiting as its rate limit headers say. |
| `embed.rs` | The embeds and their colours, as JDA sent them. |
| `presence.rs` | `Presence`: the gateway connection that shows the bot as online, and does nothing else. |

The game modes are the model's `Gamemode`, and a channel is the store's `DiscordEventListener` (`Listener` is another name
for it).

## Settings

| Key | Environment variable | What |
|---|---|---|
| `discord.enabled` | `DISCORD_ENABLED` | Turns Discord on, as for the Kotlin backend |
| `discord.token` | `DISCORD_TOKEN` | The bot token, as for the Kotlin backend |
| `discord.public-key` | `DISCORD_PUBLICKEY` | New: the application's public key, on the *General Information* page of the application in the developer portal |
| `discord.presence` | `DISCORD_PRESENCE` | New, `true` by default: shows the bot as online with a gateway connection (see below). `false` leaves it offline |

## How it is put together

`bnplanner::build` (`src/lib.rs`) does it when `discord.enabled` is true:

- loads the `discord` collection into a `DiscordListenerStore`, shared by the sender and the commands;
- starts a `RestDiscordClient` with the bot token on that store and gives it to `Services`, so every message the planner sends
  (changes, syncs, logins, created users, role changes, the weekly summary) is posted;
- merges the interactions endpoint into the router, outside the login, CORS and headers layers, since Discord signs its
  calls instead. `discord.public-key` has to be valid then, or the backend doesn't start;
- when `discord.presence` is true, starts `Presence` in the background, which connects to the gateway (below).

When it is false the services get `NoDiscord`, where the Kotlin backend had a `discordClient` that was `null`, and there is no
endpoint (the path answers like any unknown one). When stopping, `App::shutdown` posts what is still queued, after the
server stopped, after closing the gateway connection, so the bot goes offline at once.

Registering a channel again replaces its game mode and keeps it confidential when it was. Registering answers that it failed
when the channel's listener is no longer in the database, and removing when nothing was deleted, as in Kotlin.

Tests: `tests/discord_bot.rs` ports `DiscordBotTest` and `DiscordContextTest` with signed interactions against the router of
`build` and a fake Discord (`tests/fake_discord/`). The contract replay (`tests/contract.rs`) records the planner's messages
with `TestHooks::discord` and compares each step's with the messages the Kotlin backend sent (`tests/contract/discord.rs`).

## Being online

A bot shows as online while it holds a connection to Discord's gateway, so `presence.rs` keeps one, the way Discord's
gateway docs describe, and nothing more:

- It asks `GET /gateway/bot` for the address, connects with API v10 and JSON, and identifies with the bot token, **intents 0**
  (Discord sends it no events) and the presence *online, Watching the planner*.
- It sends heartbeats at the interval from Hello, the first after a random part of it. A heartbeat Discord doesn't acknowledge
  before the next is due means the connection is dead: it is closed and resumed.
- Reconnect (op 7), a dropped connection and a resumable Invalid Session (op 9) resume the session (its id, resume address and
  sequence number); otherwise, and after 4007 and 4009, it identifies again after 1 to 5 seconds. Failed attempts wait longer
  each time (1 s doubling to 2 minutes). Identifies keep 5 seconds apart and wait when `session_start_limit` is used up.
- A refused token (`GET /gateway/bot` answering 401, close code 4004) or the close codes for a wrong shard, API version or
  intents (4010–4014) stop it with an error in the log: the bot stays offline, the rest of the planner carries on.
- What Discord dispatches anyway is ignored. With an Interactions Endpoint URL set, Discord sends interactions only there
  ("you can only receive Interactions one of the two ways", its docs say), and an `INTERACTION_CREATE` arriving over the
  gateway would still not be handled, so no command is answered twice.

It never holds up the planner: `build` starts it without waiting, a gateway that can't be reached is tried again in the
background, and the interactions endpoint works whatever the gateway does. No caches: it keeps the session id, resume address
and sequence number, and a 16 KiB read buffer. Idle, it adds about 1.1 MB of private memory to the backend and 4.3 MB of working set,
mostly the TLS and websocket code it loads (the release build on Windows with the test bot, `discord.presence` on and off,
twice each).

The intents in the developer portal (*Bot → Privileged Gateway Intents*) all stay off. Tests: `tests/discord_presence.rs`,
against a fake gateway on a random port. `tests/discord_bot.rs` and other tests with a fake Discord leave it off
(`TestHooks::presence`).

## Setting it up

For each environment, with its own bot application (a Discord application has one Interactions Endpoint URL). For the beta,
which still runs the Kotlin backend, this is part of its one-time move in [`docs/rust-switch.md`](../../../docs/rust-switch.md):
the Kotlin bot has to stop when the Rust backend takes over, as Discord then sends the slash commands to the endpoint instead of
over the gateway, and both backends would post every change.

1. Copy the **public key** from the developer portal (*Applications → the planner's bot → General Information*) into
   `DiscordPublicKey` of `infra/planner.yml` (`DISCORD_PUBLICKEY` in Beanstalk's settings, `discord.public-key` locally).
2. Deploy the backend with `discord.enabled: true` (the template turns it on when it has a `DiscordToken`).
3. In the same place in the developer portal, set the **Interactions Endpoint URL** to the backend's address followed by
   `/v2/discord/interactions`, like `https://<backend address>/v2/discord/interactions`, and save. Discord checks it
   straight away with a PING and a call with a wrong signature, so the backend has to be running with the public key
   already. nginx and CloudFront have to pass the POST through as it is, with the `X-Signature-Ed25519` and
   `X-Signature-Timestamp` headers, without caching it.
4. Register the commands once, from a computer with the bot token:

   ```sh
   DISCORD_TOKEN=... cargo run --bin register-discord-commands
   ```

   This registers `/planner` for the whole application, so every server gets it, also servers added later, and removes
   the copies JDA registered in each server; else each server would show `/planner` twice. Running it again does no harm.
   It's only needed again when the commands change.
5. Try `/planner register` and `/planner remove` in the test server.

## What works differently than in the Kotlin backend

- **Online with a connection of its own.** JDA's gateway connection did everything; now it is only for being online, shown
  as *Watching the planner*, and a `discord.presence: false` leaves the bot offline without changing anything else.
- **Commands are registered once for the application** instead of by JDA in every server each time it connected. They are
  only offered in servers (JDA's guild commands couldn't be used elsewhere either).
- **Quick commands are answered right away.** Kotlin always deferred first ("is thinking…") and then sent the reply. Now the
  planner defers only when the command takes more than 2 seconds; the reply is the same.
- **Every interaction gets an answer**, as Discord asks of an endpoint: a command outside a server or an unknown command
  gets a reply only the user sees, where JDA ignored them.
- **A deleted channel is noticed when posting to it**: Discord answers "Unknown Channel" (10003) and the channel stops
  following. JDA's cache knew it without posting. A channel the bot can't reach (removed from the server, no permission,
  50001) is kept with a warning, as before.
- **The server's name is no longer in the log** of a command: Discord sends only its id with an interaction.
- **Messages are posted one at a time** from a queue of at most 1000, in the order they were sent. A message that doesn't fit
  in the queue, or that Discord refuses, is logged and dropped. JDA queued them without a limit.
