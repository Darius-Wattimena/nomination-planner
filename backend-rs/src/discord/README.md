# Discord without a gateway

The Kotlin backend keeps a connection to Discord open all the time (JDA's gateway) to hear slash commands. The Rust backend
doesn't: Discord POSTs each slash command to the planner, signed with the application's key, and the planner posts its
messages with Discord's REST API. See decision 1 of [`docs/rust-rewrite.md`](../../../docs/rust-rewrite.md).

| File | What it does |
|---|---|
| `client.rs` | `DiscordClient`: the planner's messages, queued and posted in the background to each channel that follows them. `NoDiscord` when Discord is off. |
| `interactions.rs` | `POST /v2/discord/interactions`: checks the signature, answers PINGs, turns `/planner register` and `/planner remove` into calls of `DiscordCommands`. |
| `commands.rs` | Registers `/planner` with Discord. |
| `rest.rs` | Calls to Discord's API with the bot token, waiting as its rate limit headers say. |
| `embed.rs` | The embeds and their colours, as JDA sent them. |

## Settings

| Key | Environment variable | What |
|---|---|---|
| `discord.enabled` | `DISCORD_ENABLED` | Turns Discord on, as for the Kotlin backend |
| `discord.token` | `DISCORD_TOKEN` | The bot token, as for the Kotlin backend |
| `discord.public-key` | `DISCORD_PUBLICKEY` | New: the application's public key, on the *General Information* page of the application in the developer portal |

## Putting it together

The planner's side doesn't exist yet in Rust. When it does:

```rust
let api = DiscordApi::new(&config.discord.token);
// Posts the planner's messages; `listeners` reads the `discord` collection
let client = RestDiscordClient::start(api.clone(), listeners);
// The endpoint, merged into the planner's router
let public_key = interactions::parse_public_key(&config.discord.public_key)?;
let router = router.merge(interactions::router(Interactions::new(commands, public_key, api)));
// When stopping, after the server: posts what is still queued
client.shutdown().await;
```

The services take a `&dyn DiscordClient`, which is `NoDiscord` when `discord.enabled` is false, where the Kotlin backend had
a `discordClient` that was `null`. `listeners` implements `DiscordListeners` and `commands` implements `DiscordCommands`, both
on the store of the `discord` collection (`DiscordEventListenerDataSource` in Kotlin). Registering a channel again keeps it
confidential when it was.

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
