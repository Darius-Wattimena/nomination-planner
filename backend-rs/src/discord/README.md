# Discord without a gateway

The Kotlin backend keeps a connection to Discord open all the time (JDA's gateway) to hear slash commands. The Rust backend
doesn't: Discord POSTs each slash command to the planner, signed with the application's key, and the planner posts its
messages with Discord's REST API. See decision 1 of [`docs/rust-rewrite.md`](../../../docs/rust-rewrite.md).

| File | What it does |
|---|---|
| `client.rs` | `DiscordClient`: the planner's messages, queued and posted in the background to each channel that follows them. `NoDiscord` when Discord is off. |
| `interactions.rs` | `POST /v2/discord/interactions`: checks the signature, answers PINGs, turns `/planner register` and `/planner remove` into calls of `DiscordCommands`. |
| `planner.rs` | The planner's side: `DiscordCommands` and `DiscordListeners` on the store of the `discord` collection (`store::discord_listeners`), as `DiscordBotHandler` and `DiscordBotClient` used `DiscordEventListenerDataSource`. |
| `commands.rs` | Registers `/planner` with Discord. |
| `rest.rs` | Calls to Discord's API with the bot token, waiting as its rate limit headers say. |
| `embed.rs` | The embeds and their colours, as JDA sent them. |

The game modes are the model's `Gamemode`, and a channel is the store's `DiscordEventListener` (`Listener` is another name
for it).

## Settings

| Key | Environment variable | What |
|---|---|---|
| `discord.enabled` | `DISCORD_ENABLED` | Turns Discord on, as for the Kotlin backend |
| `discord.token` | `DISCORD_TOKEN` | The bot token, as for the Kotlin backend |
| `discord.public-key` | `DISCORD_PUBLICKEY` | New: the application's public key, on the *General Information* page of the application in the developer portal |

## How it is put together

`bnplanner::build` (`src/lib.rs`) does it when `discord.enabled` is true:

- loads the `discord` collection into a `DiscordListenerStore`, shared by the sender and the commands;
- starts a `RestDiscordClient` with the bot token on that store and gives it to `Services`, so every message the planner sends
  (changes, syncs, logins, created users, role changes, the weekly summary) is posted;
- merges the interactions endpoint into the router, outside the login, CORS and headers layers, since Discord signs its
  calls instead. `discord.public-key` has to be valid then, or the backend doesn't start.

When it is false the services get `NoDiscord`, where the Kotlin backend had a `discordClient` that was `null`, and there is no
endpoint (the path answers like any unknown one). When stopping, `App::shutdown` posts what is still queued, after the
server stopped.

Registering a channel again replaces its game mode and keeps it confidential when it was. Registering answers that it failed
when the channel's listener is no longer in the database, and removing when nothing was deleted, as in Kotlin.

Tests: `tests/discord_bot.rs` ports `DiscordBotTest` and `DiscordContextTest` with signed interactions against the router of
`build` and a fake Discord (`tests/fake_discord/`). The contract replay (`tests/contract.rs`) records the planner's messages
with `TestHooks::discord` and compares each step's with the messages the Kotlin backend sent (`tests/contract/discord.rs`).

## Switching from the Kotlin backend

The Kotlin backend's bot has to stop at the same moment the Rust backend takes over:

- Once the interactions endpoint is set, Discord sends the slash commands there and no longer over the gateway, so the Kotlin
  backend stops hearing them.
- Both backends post every change to the channels. Running both with Discord on posts each message twice.

In this order:

1. Copy the **public key** from the developer portal (*Applications → the planner's bot → General Information*) into
   `discord.public-key`, next to the token in the secrets (or `DISCORD_PUBLICKEY` in Beanstalk's settings).
2. Deploy the Rust backend with `discord.enabled: true`, and stop the Kotlin backend (or turn its Discord off).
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

### Going back to the Kotlin backend

Clear the Interactions Endpoint URL in the developer portal, so the commands go over the gateway again, and start the
Kotlin backend: JDA registers `/planner` in each server again. The global `/planner` registered in step 4 then shows next
to it; remove it with `PUT https://discord.com/api/v10/applications/<application id>/commands` with the body `[]` and the
header `Authorization: Bot <token>`.

## What works differently than in the Kotlin backend

- **The bot shows as offline** in the member list. Being online is a gateway connection, which is what this does without.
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
